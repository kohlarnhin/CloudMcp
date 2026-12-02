use crate::{executions::DelegationRole, store::AppResult};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::net::UnixStream;
use tokio_tungstenite::{client_async, tungstenite::Message, WebSocketStream};

pub async fn prepare_thread(
    socket: &Path,
    workspace: &str,
    session: Option<&str>,
    request_id: &str,
    delegation: Option<DelegationRole>,
) -> AppResult<String> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut rpc = Connection::open(socket).await?;

        // 用户定：实现和审查都用 yolo（danger-full-access，不审批）；审查者若改了代码，调用方从 diff 能看出来。
        let _ = delegation;
        let (sandbox, sandbox_type) = ("danger-full-access", "dangerFullAccess");
        let mut params = json!({
            "cwd": workspace,
            "approvalPolicy": "never",
            "sandbox": sandbox,
            // 在断开准备连接后，给 CLI 留出接手内存中线程的时间。
            "config": {"thread_unload_delay_secs": 60},
        });
        if delegation.is_some() {
            params["config"]["shell_environment_policy.set.CODEX_DELEGATE_WORKER"] = json!("1");
        }
        let method = if let Some(session) = session {
            params["threadId"] = json!(session);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            params["ephemeral"] = json!(false);
            "thread/start"
        };
        let result = rpc.request(method, params).await?;
        let thread = result["thread"]["id"]
            .as_str()
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            .ok_or_else(|| format!("Codex {method} 未返回有效线程 ID"))?;
        if session.is_some_and(|session| session != thread) {
            return Err("Codex daemon 返回了不同的线程 ID".into());
        }
        // 已加载的线程可能忽略续跑覆盖项，核对实际配置后再交给 CLI。
        if result["cwd"].as_str() != Some(workspace)
            || result["approvalPolicy"] != "never"
            || result["sandbox"]["type"] != sandbox_type
        {
            return Err(format!(
                "Codex {method} 返回的工作目录或权限与请求不一致（需要 {sandbox}、approvalPolicy=never）"
            ));
        }
        if session.is_none() {
            // 0.172.0 要先保存线程名，再由 exec resume 读取会话文件。
            let brief: String = request_id.trim().chars().take(48).collect();
            rpc.request(
                "thread/name/set",
                json!({"threadId": thread, "name": format!("CloudMCP · {brief}")}),
            )
            .await?;
        }
        let _ = rpc.socket.close(None).await;
        Ok(thread.to_owned())
    })
    .await
    .map_err(|_| "Codex daemon 线程准备超时".to_owned())?
}

/// 结束 CLI 进程不会停止 daemon 中的回合；取消或超时后中断该线程仍在进行的回合。
///
/// `since` 为 CLI 启动时刻，`exited_at` 为 CLI 退出时刻（Unix 秒）。daemon 对同一线程的请求串行处理，
/// 先发 `thread/read` 等 CLI 断开前已提交的 `turn/start` 处理完，再列出回合；窗口上界取 CLI 退出
/// 与该读取返回两者中较晚的时刻，之后才开始的回合视为其他客户端的，不中断。
pub async fn interrupt_running_turns(
    socket: &Path,
    thread: &str,
    since: i64,
    exited_at: i64,
) -> AppResult<usize> {
    interrupt_running_turns_with_clock(socket, thread, since, exited_at, || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(i64::MAX)
    })
    .await
}

async fn interrupt_running_turns_with_clock(
    socket: &Path,
    thread: &str,
    since: i64,
    exited_at: i64,
    now: impl Fn() -> i64,
) -> AppResult<usize> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut rpc = Connection::open(socket).await?;
        rpc.request("thread/read", json!({"threadId": thread}))
            .await?;
        // turn/start 返回后回合可能稍晚才出现在列表里：上界多留 2 秒；查不到时在 thread/read
        // 返回后 1.5 秒内复查，列表查询慢时过了这段时间就不再复查。
        let started_within = since..=exited_at.max(now()) + 2;
        let recheck_until = tokio::time::Instant::now() + Duration::from_millis(1500);
        let mut running: Vec<String> = Vec::new();
        for attempt in 0..3 {
            if attempt > 0 {
                let remaining =
                    recheck_until.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                tokio::time::sleep(remaining.min(Duration::from_millis(700))).await;
            }
            let page = rpc
                .request(
                    "thread/turns/list",
                    json!({"threadId": thread, "limit": 10, "itemsView": "notLoaded"}),
                )
                .await?;
            running = page["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|turn| turn["status"] == "inProgress")
                // 没有开始时间的回合无法确认归属，按本次回合处理。
                .filter(|turn| {
                    turn["startedAt"]
                        .as_i64()
                        .is_none_or(|t| started_within.contains(&t))
                })
                .filter_map(|turn| turn["id"].as_str().map(str::to_owned))
                .collect();
            if !running.is_empty() {
                break;
            }
        }
        for turn in &running {
            rpc.request(
                "turn/interrupt",
                json!({"threadId": thread, "turnId": turn}),
            )
            .await?;
        }
        let _ = rpc.socket.close(None).await;
        Ok(running.len())
    })
    .await
    .map_err(|_| "Codex daemon 中断回合超时".to_owned())?
}

struct Connection {
    socket: WebSocketStream<UnixStream>,
    next_id: u64,
}

impl Connection {
    async fn open(socket: &Path) -> AppResult<Self> {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|e| format!("无法连接 Codex daemon：{e}"))?;
        let (socket, _) = client_async("ws://localhost/rpc", stream)
            .await
            .map_err(|e| format!("Codex daemon WebSocket 握手失败：{e}"))?;
        let mut rpc = Connection { socket, next_id: 1 };
        rpc.request(
            "initialize",
            json!({"clientInfo": {"name": "CloudMCP", "version": env!("CARGO_PKG_VERSION")}}),
        )
        .await?;
        rpc.send(json!({"method": "initialized"})).await?;
        Ok(rpc)
    }

    async fn send(&mut self, message: Value) -> AppResult<()> {
        self.socket
            .send(Message::text(message.to_string()))
            .await
            .map_err(|e| format!("无法向 Codex daemon 发送消息：{e}"))
    }

    async fn request(&mut self, method: &str, params: Value) -> AppResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"id": id, "method": method, "params": params}))
            .await?;
        while let Some(message) = self.socket.next().await {
            match message.map_err(|e| format!("Codex {method} 读取响应失败：{e}"))? {
                Message::Text(text) => {
                    let mut response: Value = serde_json::from_str(text.as_ref())
                        .map_err(|e| format!("Codex {method} 返回了无效 JSON：{e}"))?;
                    if response.get("method").is_some() || response["id"].as_u64() != Some(id) {
                        continue;
                    }
                    if let Some(error) = response.get("error") {
                        let message = error["message"].as_str().unwrap_or("未知错误");
                        return Err(format!(
                            "Codex {method} 失败（{}）：{message}",
                            error["code"]
                        ));
                    }
                    return response
                        .as_object_mut()
                        .and_then(|r| r.remove("result"))
                        .ok_or_else(|| format!("Codex {method} 响应缺少 result"));
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        Err(format!("Codex {method} 响应前连接已关闭"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    const WORKSPACE: &str = "/tmp/authorized workspace";
    const SESSION: &str = "af0bd4da-fc06-4c09-8840-c9af5249f5b8";

    async fn request(socket: &mut WebSocketStream<UnixStream>, method: &str) -> Value {
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let request: Value = serde_json::from_str(&message).unwrap();
        assert_eq!(request["method"], method);
        request
    }

    async fn send(socket: &mut WebSocketStream<UnixStream>, value: Value) {
        socket.send(Message::text(value.to_string())).await.unwrap();
    }

    async fn initialize(listener: UnixListener) -> WebSocketStream<UnixStream> {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(stream, |request: &Request, response: Response| {
            assert_eq!(request.uri().path(), "/rpc");
            Ok(response)
        })
        .await
        .unwrap();
        let initialize = request(&mut socket, "initialize").await;
        assert_eq!(initialize["id"], 1);
        assert_eq!(initialize["params"]["clientInfo"]["name"], "CloudMCP");
        assert_eq!(
            initialize["params"]["clientInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        socket
            .send(Message::Ping(b"ping".to_vec().into()))
            .await
            .unwrap();
        send(&mut socket, json!({"id": 99, "result": {}})).await;
        send(
            &mut socket,
            json!({"method": "configWarning", "params": {}}),
        )
        .await;
        send(&mut socket, json!({"id": 1, "result": {}})).await;
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Pong(b"ping".to_vec().into())
        );
        assert_eq!(
            request(&mut socket, "initialized").await,
            json!({"method": "initialized"})
        );
        socket
    }

    fn thread_result(sandbox: &str) -> Value {
        json!({
            "thread": {"id": SESSION, "status": {"type": "idle"}},
            "cwd": WORKSPACE,
            "approvalPolicy": "never",
            "sandbox": {"type": sandbox},
        })
    }

    #[tokio::test]
    async fn websocket_creates_full_access_review_thread_and_persists_its_name_before_close() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let mut socket = initialize(listener).await;
            let start = request(&mut socket, "thread/start").await;
            assert_eq!(start["id"], 2);
            assert_eq!(
                start["params"],
                json!({
                    "cwd": WORKSPACE, "approvalPolicy": "never", "sandbox": "danger-full-access",
                    "ephemeral": false,
                    "config": {"thread_unload_delay_secs": 60, "shell_environment_policy.set.CODEX_DELEGATE_WORKER": "1"},
                })
            );
            send(
                &mut socket,
                json!({"method": "thread/started", "params": {"thread": {"id": SESSION}}}),
            )
            .await;
            send(
                &mut socket,
                json!({"id": 2, "result": thread_result("dangerFullAccess")}),
            )
            .await;

            let name = request(&mut socket, "thread/name/set").await;
            assert_eq!(name["id"], 3);
            assert_eq!(
                name["params"],
                json!({"threadId": SESSION, "name": "CloudMCP · 审查变更"})
            );
            send(&mut socket, json!({"id": 3, "result": {}})).await;
            assert!(socket.next().await.unwrap().unwrap().is_close());
        };
        let (thread, ()) = tokio::join!(
            prepare_thread(
                &path,
                WORKSPACE,
                None,
                " 审查变更 ",
                Some(DelegationRole::Review)
            ),
            server,
        );
        assert_eq!(thread.unwrap(), SESSION);
    }

    #[tokio::test]
    async fn websocket_resumes_thread_with_workspace_and_permission_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let mut socket = initialize(listener).await;
            let resume = request(&mut socket, "thread/resume").await;
            assert_eq!(resume["id"], 2);
            assert_eq!(
                resume["params"],
                json!({
                    "threadId": SESSION, "excludeTurns": true,
                    "cwd": WORKSPACE, "approvalPolicy": "never", "sandbox": "danger-full-access",
                    "config": {"thread_unload_delay_secs": 60, "shell_environment_policy.set.CODEX_DELEGATE_WORKER": "1"},
                })
            );
            send(
                &mut socket,
                json!({"id": 2, "result": thread_result("dangerFullAccess")}),
            )
            .await;
            assert!(socket.next().await.unwrap().unwrap().is_close());
        };
        let (thread, ()) = tokio::join!(
            prepare_thread(
                &path,
                WORKSPACE,
                Some(SESSION),
                "resume",
                Some(DelegationRole::Implement)
            ),
            server,
        );
        assert_eq!(thread.unwrap(), SESSION);
    }

    #[tokio::test]
    async fn websocket_rejects_resume_when_the_daemon_ignores_the_full_access_override() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let mut socket = initialize(listener).await;
            request(&mut socket, "thread/resume").await;
            send(
                &mut socket,
                json!({"id": 2, "result": thread_result("readOnly")}),
            )
            .await;
        };
        let (thread, ()) = tokio::join!(
            prepare_thread(
                &path,
                WORKSPACE,
                Some(SESSION),
                "review",
                Some(DelegationRole::Review)
            ),
            server,
        );
        assert!(thread.unwrap_err().contains("权限与请求不一致"));
    }

    #[tokio::test]
    async fn interrupt_stops_only_this_runs_turns_still_in_progress() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let mut socket = initialize(listener).await;
            let read = request(&mut socket, "thread/read").await;
            assert_eq!(read["params"]["threadId"], SESSION);
            send(&mut socket, json!({"id": read["id"], "result": {}})).await;
            let list = request(&mut socket, "thread/turns/list").await;
            assert_eq!(list["params"]["threadId"], SESSION);
            send(
                &mut socket,
                json!({"id": list["id"], "result": {"data": [
                    {"id": "turn-later", "status": "inProgress", "startedAt": 181},
                    {"id": "turn-upper", "status": "inProgress", "startedAt": 180},
                    {"id": "turn-done", "status": "completed", "startedAt": 150},
                    {"id": "turn-unknown", "status": "inProgress"},
                    {"id": "turn-lower", "status": "inProgress", "startedAt": 100},
                    {"id": "turn-earlier", "status": "inProgress", "startedAt": 99},
                ]}}),
            )
            .await;
            for expected in ["turn-upper", "turn-unknown", "turn-lower"] {
                let interrupt = request(&mut socket, "turn/interrupt").await;
                assert_eq!(
                    interrupt["params"],
                    json!({"threadId": SESSION, "turnId": expected})
                );
                send(&mut socket, json!({"id": interrupt["id"], "result": {}})).await;
            }
        };
        // CLI 在 170 秒退出，thread/read 在 178 秒返回：上界取较晚者再加 2 秒，即 180。
        let (count, ()) = tokio::join!(
            interrupt_running_turns_with_clock(&path, SESSION, 100, 170, || 178),
            server
        );
        assert_eq!(count.unwrap(), 3);
    }

    #[tokio::test]
    async fn websocket_surfaces_app_server_rpc_errors() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let mut socket = initialize(listener).await;
            request(&mut socket, "thread/start").await;
            send(
                &mut socket,
                json!({"id": 2, "error": {"code": -32602, "message": "invalid config"}}),
            )
            .await;
        };
        let (thread, ()) =
            tokio::join!(prepare_thread(&path, WORKSPACE, None, "new", None), server);
        assert_eq!(
            thread.unwrap_err(),
            "Codex thread/start 失败（-32602）：invalid config"
        );
    }
}
