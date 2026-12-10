use crate::{
    executions::{self, DelegationRole, ExecutionMode, Kind, Record, Status, LOG_LIMIT},
    files, shell,
    store::{clipped, err, now, AppResult, Store},
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

const TAIL_LIMIT: usize = 32768;
const EVENT_LIMIT: usize = 1024 * 1024;

pub fn process_identity(pid: u32) -> Option<String> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "lstart=", "-o", "stat="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields: Vec<_> = text.split_whitespace().collect();
    let state = fields.pop()?;
    let identity = fields.join(" ");
    (output.status.success() && !identity.is_empty() && !state.starts_with('Z')).then_some(identity)
}
pub fn process_matches(pid: Option<u32>, identity: Option<&str>) -> bool {
    pid.and_then(process_identity)
        .is_some_and(|current| identity.is_none_or(|expected| current == expected))
}

pub fn run(data_dir: &str, id: &str) -> AppResult<()> {
    if uuid::Uuid::parse_str(id).is_err() {
        return Err("无效的执行编号".into());
    }
    let store = Store::open(PathBuf::from(data_dir))?;
    let pid = std::process::id();
    executions::change(&store, id, |r| {
        if r.status != Status::Starting || r.worker_pid.is_some() {
            return Err("执行记录已被其他执行器接管或不再可启动".into());
        }
        r.worker_pid = Some(pid);
        r.worker_identity = process_identity(pid);
        r.heartbeat_at = now();
        Ok(())
    })?;
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(err)?
        .block_on(drive(store.clone(), id));
    if let Err(error) = &result {
        let _ = executions::change(&store, id, |r| {
            r.status = Status::Failed;
            r.ended_at = Some(now());
            r.heartbeat_at = now();
            r.error = Some(format!("本机执行器错误：{}", clipped(error, 6000)));
            Ok(())
        });
    }
    result
}
struct ProcessGuard(Option<u32>);
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        shell::terminate(self.0);
        force_group(self.0);
    }
}
pub fn force_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

async fn drive(store: Arc<Store>, id: &str) -> AppResult<()> {
    let record = executions::load(&store, id)?;
    if record.cancel_reason.is_some() {
        return cancel_before_spawn(&store, id);
    }
    let scope = store.scope(&record.scope_id)?;
    files::root(&store, &scope.id)?;
    if Path::new(&scope.path).canonicalize().map_err(err)? != Path::new(&scope.path) {
        return Err("授权目录路径已经改变，请重新授权".into());
    }
    let run_dir = store.dir.join("executions").join(id);
    let result_path = run_dir.join("result.txt");
    let codex = CodexInvocation {
        executable: &record.codex_path,
        home: record.codex_home.as_deref(),
        workspace: &scope.path,
        session: record.session_id.as_deref(),
        delegation: record.delegation,
    };
    // 准备 daemon 线程的时间也计入执行超时。
    let started = Instant::now();
    let mut remote = None;
    let mut fallback_reason = None;
    let (mut command, _temp) = match record.spec.kind {
        Kind::Shell => {
            // One snapshot of the share's directories builds the sandbox and is recorded, so a
            // later revocation of any of them stops this command.
            let roots = match record.share_id.as_deref() {
                Some(share) => {
                    let roots = crate::shares::command_roots(&store, Some(share))?;
                    let ids: Vec<String> = roots.iter().map(|s| s.id.clone()).collect();
                    executions::change(&store, id, |r| {
                        r.share_roots = ids;
                        Ok(())
                    })?;
                    Some(roots)
                }
                None => None,
            };
            let (cmd, temp) =
                shell::command(&store, &scope.id, &record.spec.command, roots.as_deref())?;
            (cmd, Some(temp))
        }
        Kind::Pi => (pi_command(&record, &scope.path)?, None),
        Kind::Codex => {
            if store.config().codex_remote {
                match codex.prepare_remote(&record.request_id).await {
                    Ok(thread) => remote = Some(thread),
                    Err(reason) => fallback_reason = Some(reason),
                }
            }
            (codex.exec(&result_path, remote.as_ref())?, None)
        }
    };
    let mut spawned_at = 0;
    let ChildOutcome {
        exit,
        exited_at,
        forced,
        out_state,
        err_state,
        capture_error,
    } = loop {
        if executions::load(&store, id)?.cancel_reason.is_some() {
            return cancel_before_spawn(&store, id);
        }
        if record.spec.kind == Kind::Codex {
            let (mode, label) = if remote.is_some() {
                (ExecutionMode::Remote, "remote")
            } else {
                (ExecutionMode::Local, "local")
            };
            if let Some(reason) = &fallback_reason {
                eprintln!("Codex remote fallback: {reason}");
            }
            executions::change(&store, id, |r| {
                r.execution_mode = Some(mode);
                r.fallback_reason = fallback_reason.take().map(|reason| clipped(&reason, 1000));
                Ok(())
            })?;
            eprintln!("Codex execution mode: {label}");
        }
        if started.elapsed().as_secs() >= record.timeout_seconds {
            // 准备 daemon 线程已用完时限，紧贴启动前检查，不再启动 CLI。
            timed_out_before_spawn(&store, id)?;
            store.audit("execution.end", &scope.name, false);
            return Ok(());
        }
        spawned_at = unix_seconds();
        let reason = match spawn_child(command, record.spec.kind) {
            Ok(child) => {
                let outcome =
                    run_child(&store, &record, &run_dir, child, remote.is_some(), started).await?;
                let Some(reason) = remote
                    .as_ref()
                    .and_then(|_| outcome.remote_startup_failure())
                else {
                    break outcome;
                };
                if started.elapsed().as_secs() >= record.timeout_seconds {
                    break ChildOutcome {
                        forced: Some(Status::TimedOut),
                        ..outcome
                    };
                }
                reason
            }
            Err(error) if remote.is_some() => format!("Codex 远程 CLI 启动失败：{error}"),
            Err(error) => return Err(err(error)),
        };
        fallback_reason = Some(reason);
        remote = None;
        command = codex.exec(&result_path, None)?;
    };
    let mut interrupt_error: Option<String> = None;
    #[cfg(unix)]
    if let Some(thread) = remote.as_ref().filter(|_| {
        // CLI 的退出码无法确认 daemon 中的回合已停止（如连接先断开），取消或超时后一律查询；
        // 已由 CLI 自行中断的回合不再是 inProgress，不会重复中断。
        matches!(forced, Some(Status::Cancelled | Status::TimedOut))
    }) {
        // 结束 CLI 只断开客户端，daemon 中的回合需另行中断；只中断本次 CLI 运行期间开始的回合。
        // CLI 自己发 turn/start，拿不到 turnId；按开始时间窗口确认归属，见 interrupt_running_turns。
        let socket = thread.address.trim_start_matches("unix://");
        if let Err(reason) = crate::codex_remote::interrupt_running_turns(
            Path::new(socket),
            &thread.session_id,
            spawned_at.saturating_sub(1),
            exited_at,
        )
        .await
        {
            eprintln!("Codex remote interrupt failed: {reason}");
            interrupt_error = Some(format!(
                "Codex daemon 中的回合可能仍在运行，中断失败：{}",
                clipped(&reason, 600)
            ));
        }
    }
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        exit.signal()
    };
    #[cfg(not(unix))]
    let signal = None;
    let final_text = read_final(result_path).await;
    let final_record = executions::change(&store, id, |r| {
        snapshot(r, &out_state, &err_state);
        r.status = forced.unwrap_or(
            if exit.success() && !r.turn_failed && capture_error.is_none() {
                Status::Succeeded
            } else {
                Status::Failed
            },
        );
        r.exit_code = exit.code();
        r.signal = signal;
        r.ended_at = Some(now());
        r.heartbeat_at = now();
        if let Some(text) = final_text {
            r.summary = text;
        } else if r.spec.kind == Kind::Shell {
            r.summary = clipped(&r.stdout_tail, 6000);
        }
        if let Some(error) = capture_error {
            r.error = Some(error);
        }
        if r.status == Status::Succeeded {
            r.error = None;
            if r.spec.kind == Kind::Codex && r.session_id.is_none() {
                r.status = Status::Failed;
                r.error=Some("Codex 进程已结束，但没有收到有效的会话 ID；请检查输出与 CLI 版本，勿直接创建新会话重试".into());
            } else if r.spec.kind == Kind::Pi && !r.turn_completed {
                r.status = Status::Failed;
                r.error = Some("Pi 进程已结束，但没有收到 agent_settled 事件；请读取 stdout/stderr，并确认 Pi 版本支持 --mode json".into());
            }
        } else if r.status == Status::TimedOut {
            r.error = Some(format!(
                "达到本机执行时限 {} 秒；已有文件改动保留",
                r.timeout_seconds
            ));
        } else if r.status == Status::Cancelled {
            r.error = r.cancel_reason.clone();
        } else if r.error.is_none() {
            // Pi reports setup problems such as a missing API key on stderr before any event.
            let reason = r.stderr_tail.lines().map(str::trim).find(|l| !l.is_empty());
            r.error = Some(match (r.spec.kind, reason) {
                (Kind::Pi, Some(line)) => {
                    format!("Pi 退出码 {:?}：{}", exit.code(), clipped(line, 600))
                }
                _ => format!("进程退出码 {:?}；请按需读取 stderr", exit.code()),
            });
        }
        if let Some(warning) = interrupt_error.take() {
            r.error = Some(match r.error.take() {
                Some(error) => format!("{error}；{warning}"),
                None => warning,
            });
        }
        Ok(())
    })?;
    store.audit(
        "execution.end",
        &executions::audit_target(&store, &final_record, &scope.name),
        final_record.status == Status::Succeeded,
    );
    Ok(())
}

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn timed_out_before_spawn(store: &Store, id: &str) -> AppResult<()> {
    executions::change(store, id, |r| {
        r.status = Status::TimedOut;
        r.ended_at = Some(now());
        r.error = Some(format!(
            "准备执行时已达到本机执行时限 {} 秒，未启动进程",
            r.timeout_seconds
        ));
        Ok(())
    })?;
    Ok(())
}

fn cancel_before_spawn(store: &Store, id: &str) -> AppResult<()> {
    executions::change(store, id, |r| {
        r.status = Status::Cancelled;
        r.ended_at = Some(now());
        r.error = r.cancel_reason.clone();
        Ok(())
    })?;
    Ok(())
}

struct ChildOutcome {
    exit: ExitStatus,
    /// CLI 退出（或被结束）时的 Unix 秒，作为补查 daemon 回合的窗口上界。
    exited_at: i64,
    forced: Option<Status>,
    out_state: Arc<Mutex<Capture>>,
    err_state: Arc<Mutex<Capture>>,
    capture_error: Option<String>,
}

impl ChildOutcome {
    fn remote_startup_failure(&self) -> Option<String> {
        // CLI 在请求 turn/start 前输出 thread.started。开始输出后可能已执行任务。
        if self.exit.success()
            || self.exit.code().is_none()
            || self.forced.is_some()
            || self.capture_error.is_some()
            || self.out_state.lock().unwrap().bytes != 0
        {
            return None;
        }
        let stderr = self.err_state.lock().unwrap();
        let stderr = String::from_utf8_lossy(&stderr.tail);
        // 保留 CLI 对正在运行的会话的保护，避免同时在本地续跑。
        if stderr.contains("remote thread already has an active turn") {
            return None;
        }
        Some(
            stderr
                .lines()
                .find(|line| line.starts_with("Error: ") || line.starts_with("error: "))
                .unwrap_or("Codex 远程 CLI 在会话启动前退出，请查看执行器日志")
                .to_owned(),
        )
    }
}

fn spawn_child(mut command: Command, kind: Kind) -> std::io::Result<Child> {
    command
        .stdin(if kind == Kind::Codex {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command.spawn()
}

async fn run_child(
    store: &Arc<Store>,
    record: &Record,
    run_dir: &Path,
    mut child: Child,
    remote: bool,
    started: Instant,
) -> AppResult<ChildOutcome> {
    let id = record.run_id.as_str();
    let pid = child.id();
    let _guard = ProcessGuard(pid);
    executions::change(store, id, |r| {
        r.status = Status::Running;
        if record.spec.kind.agent() {
            // 实现与审查都以完整权限运行；与 PID 同一事务登记，失败时守卫已能清理进程组。
            r.full_access = Some(true);
        }
        r.child_pid = pid;
        r.child_identity = pid.and_then(process_identity);
        r.heartbeat_at = now();
        Ok(())
    })?;
    let out_state = Arc::new(Mutex::new(Capture::default()));
    let agent = record.spec.kind.agent();
    let err_state = Arc::new(Mutex::new(Capture::default()));
    let mut out = tokio::spawn(capture(
        child.stdout.take().unwrap(),
        run_dir.join("stdout.log"),
        out_state.clone(),
        agent.then(|| (Arc::clone(store), id.to_owned())),
    ));
    let mut stderr = tokio::spawn(capture(
        child.stderr.take().unwrap(),
        run_dir.join("stderr.log"),
        err_state.clone(),
        None,
    ));
    let input = if let Some(mut stdin) = child.stdin.take() {
        let mut prompt = role_prompt(record.delegation).to_owned();
        if !prompt.is_empty() {
            prompt.push_str("\n\n");
        }
        prompt.push_str(&record.spec.prompt);
        if !record.spec.acceptance_criteria.is_empty() {
            prompt.push_str(&format!(
                "\n\n验收条件：\n{}",
                record.spec.acceptance_criteria
            ));
        }
        if record.delegation.is_none() {
            prompt.push_str("\n\n请在最终结果中说明改动、实际执行的验证和未完成项；未执行的验证请明确说明。截图、测试报告等证据请保存在本工作目录内，并返回相对路径，供远端按需读取。");
        }
        Some(tokio::spawn(async move {
            match stdin.write_all(prompt.as_bytes()).await {
                Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(err(error)),
                _ => Ok(()),
            }
        }))
    } else {
        None
    };
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    let mut last_heartbeat = Instant::now() - Duration::from_secs(3);
    let terminate_signal = termination();
    tokio::pin!(terminate_signal);
    let (exit, forced) = loop {
        tokio::select! {
            result=child.wait()=>break (result.map_err(err)?,None),
            _=interval.tick()=>{
                let current=executions::load(store,id)?;
                let reason=if current.cancel_reason.is_some() || store.scope(&record.scope_id).is_err() || !share_may_run(store,&current){Some(Status::Cancelled)}
                    else if started.elapsed().as_secs()>=record.timeout_seconds{Some(Status::TimedOut)}else{None};
                if let Some(reason)=reason {break (stop_child(&mut child,pid,remote).await?,Some(reason));}
                if last_heartbeat.elapsed()>=Duration::from_secs(2){
                    executions::change(store,id,|r|{r.heartbeat_at=now();snapshot(r,&out_state,&err_state);Ok(())})?;
                    last_heartbeat=Instant::now();
                }
            }
            _=&mut terminate_signal=>{
                executions::change(store,id,|r|{r.cancel_reason=Some("本机执行器收到停止信号".into());Ok(())})?;
                break (stop_child(&mut child,pid,remote).await?,Some(Status::Cancelled));
            }
        }
    };
    let exited_at = unix_seconds();
    shell::terminate(pid);
    tokio::time::sleep(Duration::from_millis(150)).await;
    force_group(pid);
    let out_result = tokio::time::timeout(Duration::from_secs(3), &mut out).await;
    let err_result = tokio::time::timeout(Duration::from_secs(3), &mut stderr).await;
    let mut capture_error = None;
    if let Some(mut input) = input {
        match tokio::time::timeout(Duration::from_secs(1), &mut input).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => capture_error = Some(error),
            other => {
                capture_error = Some(format!("输入写入未完成：{other:?}"));
                input.abort();
            }
        }
    }
    match out_result {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => capture_error = Some(e),
        other => {
            capture_error = Some(format!("stdout 捕获未完成：{other:?}"));
            out.abort();
        }
    }
    match err_result {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => capture_error = Some(e),
        other => {
            capture_error = Some(format!("stderr 捕获未完成：{other:?}"));
            stderr.abort();
        }
    }
    Ok(ChildOutcome {
        exit,
        exited_at,
        forced,
        out_state,
        err_state,
        capture_error,
    })
}

struct CodexInvocation<'a> {
    executable: &'a str,
    home: Option<&'a str>,
    workspace: &'a str,
    session: Option<&'a str>,
    delegation: Option<DelegationRole>,
}

struct RemoteThread {
    address: String,
    session_id: String,
}

impl CodexInvocation<'_> {
    fn command(&self) -> AppResult<Command> {
        let mut command = Command::new(self.executable);
        command.current_dir(self.workspace);
        if let Some(home) = self.home {
            command.env("CODEX_HOME", home);
        }
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let mut paths: Vec<_> = std::env::split_paths(&inherited).collect();
        if let Some(parent) = Path::new(self.executable)
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            paths.push(parent.to_path_buf());
        }
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(".local/bin"));
        }
        paths.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
            .map(PathBuf::from),
        );
        command.env("PATH", std::env::join_paths(paths).map_err(err)?);
        Ok(command)
    }

    fn exec(&self, result: &Path, remote: Option<&RemoteThread>) -> AppResult<Command> {
        let mut command = self.command()?;
        command.arg("exec");
        if let Some(thread) = remote {
            command.args(["--remote", &thread.address, "resume", &thread.session_id]);
        } else if let Some(session) = self.session {
            // 本地续跑按 UUID 选中会话时会恢复历史目录，显式传入授权目录。
            command
                .arg("--cd")
                .arg(self.workspace)
                .arg("resume")
                .arg(session);
        }
        command.args(["--json", "--skip-git-repo-check"]);
        if remote.is_none() {
            // 实现和审查都用 yolo，与 remote 一致。
            command.arg("--dangerously-bypass-approvals-and-sandbox");
            if self.delegation.is_some() {
                command.args([
                    "-c",
                    "shell_environment_policy.set.CODEX_DELEGATE_WORKER=\"1\"",
                ]);
                command.env("CODEX_DELEGATE_WORKER", "1");
            }
        }
        command.arg("--output-last-message").arg(result).arg("-");
        Ok(command)
    }

    #[cfg(unix)]
    async fn prepare_remote(&self, request_id: &str) -> AppResult<RemoteThread> {
        if self
            .session
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        {
            return Err("Codex 远程续跑需要 UUID 格式的会话 ID".into());
        }
        let socket = self.remote_socket().await?;
        let session_id = crate::codex_remote::prepare_thread(
            &socket,
            self.workspace,
            self.session,
            request_id,
            self.delegation,
        )
        .await?;
        Ok(RemoteThread {
            address: format!("unix://{}", socket.display()),
            session_id,
        })
    }

    #[cfg(unix)]
    async fn remote_socket(&self) -> AppResult<PathBuf> {
        use std::os::unix::fs::FileTypeExt;

        let mut version = self.command()?;
        version.args(["app-server", "daemon", "version"]);
        let metadata: Value = probe_codex(version)
            .await
            .and_then(|output| serde_json::from_slice(&output).ok())
            .ok_or("无法获取 Codex daemon 状态")?;
        if metadata["status"].as_str() != Some("running") {
            return Err("Codex daemon 未运行".into());
        }
        let socket = metadata["socketPath"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or("Codex daemon 未返回绝对 socket 路径")?;
        if !tokio::fs::metadata(socket)
            .await
            .is_ok_and(|metadata| metadata.file_type().is_socket())
        {
            return Err("Codex daemon socket 不可用".into());
        }

        let mut help = self.command()?;
        help.args(["exec", "resume", "--help"]);
        let output = probe_codex(help)
            .await
            .ok_or("无法检查 Codex exec resume 的参数")?;
        let help = String::from_utf8_lossy(&output);
        if [
            "--remote",
            "--json",
            "--skip-git-repo-check",
            "--output-last-message",
        ]
        .iter()
        .any(|flag| !help.split_ascii_whitespace().any(|word| word == *flag))
        {
            return Err("Codex exec resume 缺少远程执行所需的参数".into());
        }
        Ok(socket.to_owned())
    }

    #[cfg(not(unix))]
    async fn prepare_remote(&self, _request_id: &str) -> AppResult<RemoteThread> {
        Err("Codex daemon socket 需要 Unix".into())
    }
}

#[cfg(unix)]
async fn probe_codex(mut command: Command) -> Option<Vec<u8>> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .ok()?;
    let mut guard = ProcessGuard(child.id());
    let output = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    guard.0 = None;
    output.status.success().then_some(output.stdout)
}

async fn termination() {
    #[cfg(unix)]
    {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await;
}

async fn stop_child(child: &mut Child, pid: Option<u32>, remote: bool) -> AppResult<ExitStatus> {
    if remote {
        // SIGINT lets the CLI send turn/interrupt to the daemon.
        #[cfg(unix)]
        if let Some(pid) = pid {
            unsafe { libc::kill(-(pid as i32), libc::SIGINT) };
        }
    } else {
        shell::terminate(pid);
    }
    match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
        Ok(result) => result.map_err(err),
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            child.wait().await.map_err(err)
        }
    }
}
#[derive(Default)]
struct Capture {
    tail: Vec<u8>,
    bytes: u64,
}
fn snapshot(r: &mut Record, out: &Mutex<Capture>, stderr: &Mutex<Capture>) {
    let out = out.lock().unwrap();
    let stderr = stderr.lock().unwrap();
    r.stdout_tail = String::from_utf8_lossy(&out.tail).into_owned();
    r.stderr_tail = String::from_utf8_lossy(&stderr.tail).into_owned();
    r.stdout_bytes = out.bytes;
    r.stderr_bytes = stderr.bytes;
}
async fn capture(
    mut reader: impl AsyncRead + Unpin,
    path: PathBuf,
    state: Arc<Mutex<Capture>>,
    events: Option<(Arc<Store>, String)>,
) -> AppResult<()> {
    let mut file = tokio::fs::File::create(path).await.map_err(err)?;
    let mut saved = 0u64;
    let mut chunk = [0u8; 8192];
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let n = reader.read(&mut chunk).await.map_err(err)?;
        if n == 0 {
            break;
        }
        let keep = (LOG_LIMIT.saturating_sub(saved) as usize).min(n);
        if keep > 0 {
            file.write_all(&chunk[..keep]).await.map_err(err)?;
            saved += keep as u64;
        }
        {
            let mut state = state.lock().unwrap();
            state.bytes += n as u64;
            state.tail.extend_from_slice(&chunk[..n]);
            if state.tail.len() > TAIL_LIMIT {
                let excess = state.tail.len() - TAIL_LIMIT;
                state.tail.drain(..excess);
            }
        }
        if let Some((store, id)) = &events {
            for byte in &chunk[..n] {
                if *byte == b'\n' {
                    if !oversized {
                        event(store, id, &line)?;
                    }
                    line.clear();
                    oversized = false;
                } else if !oversized {
                    if line.len() < EVENT_LIMIT {
                        line.push(*byte);
                    } else {
                        line.clear();
                        oversized = true;
                    }
                }
            }
        }
    }
    if let Some((store, id)) = &events {
        if !line.is_empty() && !oversized {
            event(store, id, &line)?;
        }
    }
    file.sync_all().await.map_err(err)?;
    Ok(())
}
fn event(store: &Store, id: &str, line: &[u8]) -> AppResult<()> {
    let Ok(event) = serde_json::from_slice::<Value>(line) else {
        return Ok(());
    };
    match event["type"].as_str().unwrap_or_default() {
        "thread.started" => {
            if let Some(session) = event["thread_id"]
                .as_str()
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
            {
                executions::change(store, id, |r| {
                    r.session_id = Some(session.to_owned());
                    Ok(())
                })?;
            }
        }
        "turn.completed" => {
            executions::change(store, id, |r| {
                r.turn_completed = true;
                r.turn_failed = false;
                Ok(())
            })?;
        }
        "turn.failed" | "error" => {
            let message = event["error"]["message"]
                .as_str()
                .or_else(|| event["message"].as_str())
                .unwrap_or("Codex 报告执行错误");
            executions::change(store, id, |r| {
                r.error = Some(clipped(message, 6000));
                if event["type"] == "turn.failed" {
                    r.turn_failed = true;
                }
                Ok(())
            })?;
        }
        // Pi JSON mode: the session header, assistant messages and the settled marker.
        "session" => {
            if let Some(session) = event["id"].as_str() {
                executions::change(store, id, |r| {
                    if r.spec.kind == Kind::Pi && r.session_id.as_deref() != Some(session) {
                        r.session_id = Some(session.to_owned());
                    }
                    Ok(())
                })?;
            }
        }
        "message_end" if event["message"]["role"] == "assistant" => {
            let message = &event["message"];
            let text = pi_text(message);
            let stop = message["stopReason"].as_str().unwrap_or_default();
            executions::change(store, id, |r| {
                if !text.trim().is_empty() {
                    r.summary = clipped(text.trim(), 16000);
                }
                if matches!(stop, "error" | "aborted") {
                    r.turn_failed = true;
                    let detail = message["errorMessage"]
                        .as_str()
                        .unwrap_or("Pi 模型调用失败");
                    r.error = Some(clipped(detail, 6000));
                } else if !stop.is_empty() {
                    r.turn_failed = false;
                    r.error = None;
                }
                Ok(())
            })?;
        }
        "auto_retry_end" if event["success"] == false => {
            let detail = event["finalError"]
                .as_str()
                .unwrap_or("Pi 重试后仍失败")
                .to_owned();
            executions::change(store, id, |r| {
                r.turn_failed = true;
                r.error = Some(clipped(&detail, 6000));
                Ok(())
            })?;
        }
        "agent_settled" => {
            let aborted = event["aborted"] == true;
            executions::change(store, id, |r| {
                r.turn_completed = true;
                if aborted {
                    r.turn_failed = true;
                }
                Ok(())
            })?;
        }
        "item.completed" if event["item"]["type"] == "agent_message" => {
            if let Some(text) = event["item"]["text"].as_str() {
                executions::change(store, id, |r| {
                    r.summary = clipped(text, 16000);
                    Ok(())
                })?;
            }
        }
        _ => {}
    }
    Ok(())
}
/// The prompt Pi receives: the caller's request, its acceptance criteria and the reporting rules.
/// It always starts with plain text so Pi never reads it as a flag or an `@file` reference.
fn role_prompt(role: Option<DelegationRole>) -> &'static str {
    match role {
        Some(DelegationRole::Implement) => {
            include_str!("../../skills/codex-delegate/assets/implement.md")
        }
        Some(DelegationRole::Review) => {
            include_str!("../../skills/codex-delegate/assets/review.md")
        }
        None => "",
    }
}

pub fn pi_prompt(record: &Record) -> String {
    let mut prompt = String::new();
    let role = role_prompt(record.delegation);
    if !role.is_empty() {
        prompt.push_str(role.trim_end());
        prompt.push_str("\n\n");
    }
    prompt.push_str("任务：\n");
    prompt.push_str(&record.spec.prompt);
    if !record.spec.acceptance_criteria.is_empty() {
        prompt.push_str(&format!(
            "\n\n验收条件：\n{}",
            record.spec.acceptance_criteria
        ));
    }
    prompt.push_str("\n\n请在最终结果中说明改动、实际执行的验证和未完成项；未执行的验证请明确说明。截图、测试报告等证据请保存在本工作目录内，并返回相对路径，供远端按需读取。");
    prompt
}

/// Pi runs outside the command sandbox with the user's own HOME, so its models, keys, settings,
/// MCP servers and codemode from ~/.pi apply. CloudMCP chooses the session ID up front.
fn pi_command(record: &Record, workspace: &str) -> AppResult<Command> {
    let session = record.session_id.as_deref().ok_or("Pi 执行缺少会话 ID")?;
    let mut cmd = Command::new(&record.codex_path);
    cmd.args(["--mode", "json", "--session-id", session])
        .arg(pi_prompt(record))
        .current_dir(workspace);
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<_> = std::env::split_paths(&inherited).collect();
    if let Some(parent) = Path::new(&record.codex_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        paths.insert(0, parent.to_path_buf());
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/bin",
            ".pi/bin",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            ".cargo/bin",
        ] {
            paths.push(home.join(rel));
        }
    }
    paths.extend(
        [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ]
        .map(PathBuf::from),
    );
    cmd.env("PATH", std::env::join_paths(paths).map_err(err)?);
    Ok(cmd)
}

/// Text blocks of a Pi assistant message, joined in order.
fn pi_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

async fn read_final(path: PathBuf) -> Option<String> {
    let file = tokio::fs::File::open(path).await.ok()?;
    let mut bytes = Vec::new();
    let mut limited = file.take(65536);
    limited.read_to_end(&mut bytes).await.ok()?;
    Some(clipped(String::from_utf8_lossy(&bytes).trim(), 16000))
}

#[cfg(all(test, unix))]
mod codex_tests {
    use super::*;
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, net::UnixListener, process::ExitStatusExt},
    };

    const SESSION: &str = "af0bd4da-fc06-4c09-8840-c9af5249f5b8";
    const SOCKET: &str = "unix:///tmp/app-server socket";
    const RESULT: &str = "/tmp/run dir/result.txt";

    fn invocation() -> CodexInvocation<'static> {
        CodexInvocation {
            executable: "/usr/local/bin/codex",
            home: Some("/tmp/test codex home"),
            workspace: "/tmp/test workspace",
            session: None,
            delegation: None,
        }
    }

    #[test]
    fn codex_exec_arguments_keep_local_defaults_and_use_the_prepared_remote_session() {
        let codex = invocation();
        let result = Path::new(RESULT);
        let local = codex.exec(result, None).unwrap();
        assert_eq!(
            local.as_std().get_current_dir(),
            Some(Path::new(codex.workspace))
        );
        assert_eq!(
            local.as_std().get_args().collect::<Vec<_>>(),
            [
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--dangerously-bypass-approvals-and-sandbox",
                "--output-last-message",
                RESULT,
                "-",
            ]
        );
        let thread = RemoteThread {
            address: SOCKET.into(),
            session_id: SESSION.into(),
        };
        assert_eq!(
            codex
                .exec(result, Some(&thread))
                .unwrap()
                .as_std()
                .get_args()
                .collect::<Vec<_>>(),
            [
                "exec",
                "--remote",
                SOCKET,
                "resume",
                SESSION,
                "--json",
                "--skip-git-repo-check",
                "--output-last-message",
                RESULT,
                "-",
            ]
        );
    }

    #[test]
    fn codex_local_resume_runs_review_with_full_access_and_delegation_options() {
        let codex = CodexInvocation {
            session: Some(SESSION),
            delegation: Some(DelegationRole::Review),
            ..invocation()
        };
        let command = codex.exec(Path::new(RESULT), None).unwrap();
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [
                "exec",
                "--cd",
                codex.workspace,
                "resume",
                SESSION,
                "--json",
                "--skip-git-repo-check",
                "--dangerously-bypass-approvals-and-sandbox",
                "-c",
                "shell_environment_policy.set.CODEX_DELEGATE_WORKER=\"1\"",
                "--output-last-message",
                RESULT,
                "-",
            ]
        );
        assert!(command.as_std().get_envs().any(|(name, value)| {
            name == "CODEX_DELEGATE_WORKER" && value.is_some_and(|value| value == "1")
        }));

        let remote = RemoteThread {
            address: SOCKET.into(),
            session_id: SESSION.into(),
        };
        assert_eq!(
            codex
                .exec(Path::new(RESULT), Some(&remote))
                .unwrap()
                .as_std()
                .get_args()
                .collect::<Vec<_>>(),
            [
                "exec",
                "--remote",
                SOCKET,
                "resume",
                SESSION,
                "--json",
                "--skip-git-repo-check",
                "--output-last-message",
                RESULT,
                "-",
            ]
        );
    }

    #[tokio::test]
    async fn codex_probe_requires_a_running_daemon_and_matching_subcommand() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let executable = workspace.join("test codex");
        let version = workspace.join("daemon.json");
        let socket = workspace.join("app socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        fs::write(
            &executable,
            r#"#!/bin/sh
test "$CODEX_HOME" = "$PWD" || exit 1
case "$*" in
    "app-server daemon version")
        /bin/cat daemon.json
        ;;
    "exec --help")
        printf '%s\n' '--remote <ADDR>' '--json' '--skip-git-repo-check' '--output-last-message <FILE>'
        ;;
    "exec resume --help")
        if test -f resume-remote; then printf '%s\n' '--remote <ADDR>'; fi
        printf '%s\n' '--json' '--skip-git-repo-check' '--output-last-message <FILE>'
        ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let codex = CodexInvocation {
            executable: executable.to_str().unwrap(),
            home: workspace.to_str(),
            workspace: workspace.to_str().unwrap(),
            ..invocation()
        };
        let metadata = |status, socket: &Path| {
            serde_json::json!({ "status": status, "socketPath": socket }).to_string()
        };
        fs::write(&version, metadata("running", &socket)).unwrap();
        assert!(codex.remote_socket().await.is_err());
        fs::write(workspace.join("resume-remote"), "").unwrap();
        assert_eq!(codex.remote_socket().await.unwrap(), socket);

        fs::write(&version, metadata("stopped", &socket)).unwrap();
        assert!(codex.remote_socket().await.is_err());
        fs::write(
            &version,
            metadata("running", &workspace.join("missing socket")),
        )
        .unwrap();
        assert!(codex.remote_socket().await.is_err());
        fs::write(&version, "invalid JSON").unwrap();
        assert!(codex.remote_socket().await.is_err());
        fs::remove_file(&version).unwrap();
        assert!(codex.remote_socket().await.is_err());
    }

    #[test]
    fn codex_remote_startup_failure_can_retry_until_events_are_emitted() {
        let mut outcome = ChildOutcome {
            exit: ExitStatus::from_raw(1 << 8),
            exited_at: 0,
            forced: None,
            out_state: Arc::new(Mutex::new(Capture::default())),
            err_state: Arc::new(Mutex::new(Capture {
                tail: b"Error: --remote currently supports only a subset of flags\n".to_vec(),
                bytes: 0,
            })),
            capture_error: None,
        };
        assert!(outcome.remote_startup_failure().is_some());
        let connection_error =
            format!("Error: failed to connect to remote app server at `{SOCKET}`: socket closed\n");
        outcome.err_state.lock().unwrap().tail =
            b"Error: remote thread already has an active turn\n".to_vec();
        assert!(outcome.remote_startup_failure().is_none());
        outcome.err_state.lock().unwrap().tail = connection_error.into_bytes();
        assert!(outcome.remote_startup_failure().is_some());
        outcome.forced = Some(Status::Cancelled);
        assert!(outcome.remote_startup_failure().is_none());
        outcome.forced = None;
        outcome.out_state.lock().unwrap().bytes = 1;
        assert!(outcome.remote_startup_failure().is_none());
    }
}

/// A share's execution keeps running only while the share is active and may still execute in
/// every directory its sandbox was built with; otherwise it stops at the next check.
fn share_may_run(store: &Store, record: &executions::Record) -> bool {
    let Some(id) = record.share_id.as_deref() else {
        return true;
    };
    match crate::shares::command_roots(store, Some(id)) {
        Ok(roots) => {
            let now: Vec<&str> = roots.iter().map(|s| s.id.as_str()).collect();
            record.share_roots.iter().all(|r| now.contains(&r.as_str()))
                && now.contains(&record.scope_id.as_str())
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod pi_tests {
    use super::{event, pi_text};
    use crate::{executions, store::Store};
    use serde_json::json;

    #[test]
    fn pi_text_joins_text_blocks_only() {
        let message = json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"hidden"},
            {"type":"text","text":"第一段"},
            {"type":"toolCall","id":"x"},
            {"type":"text","text":"第二段"}]});
        assert_eq!(pi_text(&message), "第一段\n第二段");
        assert_eq!(pi_text(&json!({"content":"plain"})), "plain");
    }

    #[tokio::test]
    async fn pi_events_update_summary_and_completion() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("w");
        std::fs::create_dir(&workspace).unwrap();
        let store = Store::open(root.join("data")).unwrap();
        store.add_scope(&workspace, Some("w")).unwrap();
        let mut settings = store.config();
        settings.local_agent = "pi".into();
        settings.pi_enabled = true;
        settings.pi_path = "/nonexistent/pi".into();
        store.save_settings(settings).unwrap();
        let started = executions::pi(
            store.clone(),
            serde_json::from_value(
                json!({"workspace":"w","request_id":"r1","prompt":"改一下","wait_seconds":0}),
            )
            .unwrap(),
            None,
        )
        .await
        .unwrap();
        let run_id = started["run_id"].as_str().unwrap().to_owned();
        let session = started["session_id"].as_str().unwrap().to_owned();
        assert!(uuid::Uuid::parse_str(&session).is_ok());

        let line = |v: serde_json::Value| serde_json::to_vec(&v).unwrap();
        event(&store, &run_id, &line(json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"已完成"}],"stopReason":"stop"}}))).unwrap();
        event(
            &store,
            &run_id,
            &line(json!({"type":"agent_settled","aborted":false})),
        )
        .unwrap();
        let record = executions::load(&store, &run_id).unwrap();
        assert_eq!(record.summary, "已完成");
        assert!(record.turn_completed && !record.turn_failed);

        event(&store, &run_id, &line(json!({"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"401 invalid key"}}))).unwrap();
        let record = executions::load(&store, &run_id).unwrap();
        assert!(record.turn_failed);
        assert_eq!(record.error.as_deref(), Some("401 invalid key"));

        let resumed = executions::pi(
            store.clone(),
            serde_json::from_value(json!({"workspace":"w","request_id":"r2","prompt":"继续","session_id":"unknown-session","wait_seconds":0})).unwrap(),
            None,
        )
        .await;
        assert!(resumed.unwrap_err().contains("已登记"));
    }
}
