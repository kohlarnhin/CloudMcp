//! Remote nodes: Linux machines running the headless `cloudmcp`, managed from this window over
//! SSH. Every page call for a remote node runs `cloudmcp rpc` on it through one multiplexed SSH
//! connection, so SSH keys are the only authentication and nothing new is exposed to the network.
use crate::store::{err, AppResult, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tauri::State;
use tokio::{io::AsyncWriteExt, process::Command};

const REPO: &str = "https://github.com/kohlarnhin/CloudMcp";

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    /// An SSH destination: a `~/.ssh/config` alias, `host`, `user@host` or `ssh://user@host:port`.
    pub host: String,
}

fn load(store: &Store) -> Vec<Node> {
    let db = store.db.lock().unwrap();
    db.query_row("SELECT value FROM settings WHERE key='nodes'", [], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .and_then(|v| serde_json::from_str(&v).ok())
    .unwrap_or_default()
}
fn store_nodes(store: &Store, nodes: &[Node]) -> AppResult<()> {
    let text = serde_json::to_string(nodes).map_err(err)?;
    store
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('nodes',?)",
            [&text],
        )
        .map_err(err)?;
    Ok(())
}
fn find(store: &Store, id: &str) -> AppResult<Node> {
    load(store)
        .into_iter()
        .find(|n| n.id == id)
        .ok_or_else(|| "节点不存在".into())
}

fn check_host(host: &str) -> AppResult<&str> {
    let host = host.trim();
    if host.is_empty()
        || host.starts_with('-')
        || host.len() > 255
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("SSH 主机格式无效，请填写 ~/.ssh/config 中的别名或 user@host".into());
    }
    Ok(host)
}

/// Where multiplexed SSH connections live. Unix socket paths are short on macOS, so this stays in
/// /tmp rather than the data directory.
fn control_dir() -> AppResult<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = PathBuf::from(format!("/tmp/cloudmcp-ssh-{}", unsafe { libc::getuid() }));
    std::fs::create_dir_all(&dir).map_err(err)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
    Ok(dir)
}

fn ssh(host: &str, remote: &str) -> AppResult<Command> {
    let control = control_dir()?.join("%C");
    let mut cmd = Command::new("/usr/bin/ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ControlMaster=auto",
        "-o",
        &format!("ControlPath={}", control.display()),
        "-o",
        "ControlPersist=600",
        "-o",
        "ServerAliveInterval=15",
        "--",
        check_host(host)?,
        remote,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    Ok(cmd)
}

/// Runs a remote shell snippet and returns its standard output.
async fn run(host: &str, remote: &str, input: &str, timeout: Duration) -> AppResult<String> {
    let mut child = ssh(host, remote)?
        .spawn()
        .map_err(|e| format!("无法启动 ssh：{e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).await.map_err(err)?;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "SSH 操作超时".to_owned())?
        .map_err(err)?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim().lines().last().unwrap_or("").to_owned();
        return Err(match output.status.code() {
            Some(255) if detail.contains("Permission denied") => {
                format!("SSH 认证失败：{detail}。请先在终端执行 ssh-copy-id {host} 配置密钥登录")
            }
            Some(255) => format!("SSH 连接失败：{detail}"),
            Some(127) => "远端未安装 cloudmcp".into(),
            _ if !detail.is_empty() => detail,
            _ => format!("远端命令失败（{}）", output.status),
        });
    }
    Ok(stdout)
}

const RPC: &str = "PATH=\"$HOME/.local/bin:$PATH\"; exec cloudmcp rpc";

/// One management call on a node, the remote form of the window's own commands.
async fn rpc(host: &str, cmd: &str, args: Value) -> AppResult<Value> {
    let line = json!({ "cmd": cmd, "args": args }).to_string();
    let timeout = match cmd {
        "cloudflare_setup" | "proxy_test" => Duration::from_secs(180),
        _ => Duration::from_secs(60),
    };
    let out = run(host, RPC, &line, timeout).await?;
    let reply: Value = serde_json::from_str(out.trim())
        .map_err(|_| format!("远端响应无效：{}", crate::store::clipped(out.trim(), 200)))?;
    match reply.get("err").and_then(Value::as_str) {
        Some(e) => Err(e.to_owned()),
        None => Ok(reply.get("ok").cloned().unwrap_or(Value::Null)),
    }
}

#[tauri::command]
pub fn node_list(state: State<'_, Arc<Store>>) -> Value {
    json!(load(&state))
}

#[tauri::command]
pub fn node_save(state: State<'_, Arc<Store>>, node: Node) -> AppResult<Node> {
    check_host(&node.host)?;
    let mut nodes = load(&state);
    let name = node.name.trim();
    let mut node = Node {
        id: node.id,
        name: if name.is_empty() {
            node.host.trim().to_owned()
        } else {
            name.to_owned()
        },
        host: node.host.trim().to_owned(),
    };
    if let Some(slot) = nodes
        .iter_mut()
        .find(|n| n.id == node.id && !node.id.is_empty())
    {
        *slot = node.clone();
    } else {
        if nodes.iter().any(|n| n.host == node.host) {
            return Err("该主机已添加".into());
        }
        node.id = uuid::Uuid::new_v4().to_string();
        nodes.push(node.clone());
    }
    store_nodes(&state, &nodes)?;
    Ok(node)
}

#[tauri::command]
pub fn node_remove(state: State<'_, Arc<Store>>, id: String) -> AppResult<()> {
    let nodes: Vec<Node> = load(&state).into_iter().filter(|n| n.id != id).collect();
    store_nodes(&state, &nodes)
}

/// Host aliases from `~/.ssh/config` (and files it includes from `~/.ssh/config.d`), skipping
/// wildcard patterns.
#[tauri::command]
pub fn ssh_hosts() -> Vec<String> {
    let Some(home) = dirs::home_dir() else {
        return vec![];
    };
    let mut files = vec![home.join(".ssh/config")];
    if let Ok(entries) = std::fs::read_dir(home.join(".ssh/config.d")) {
        files.extend(entries.flatten().map(|e| e.path()));
    }
    let mut hosts = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            let mut words = line.split_whitespace();
            if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("host")) {
                continue;
            }
            for host in words {
                if !host.contains(['*', '?', '!']) && !hosts.iter().any(|h| h == host) {
                    hosts.push(host.to_owned());
                }
            }
        }
    }
    hosts
}

/// Connects to a host and reports its system, architecture and installed CloudMCP version.
#[tauri::command]
pub async fn node_probe(host: String) -> AppResult<Value> {
    let out = run(
        &host,
        "PATH=\"$HOME/.local/bin:$PATH\"; uname -s; uname -m; (cloudmcp version 2>/dev/null || true); (command -v cloudflared >/dev/null && echo cloudflared || true)",
        "",
        Duration::from_secs(30),
    )
    .await?;
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let version = lines
        .iter()
        .find_map(|l| l.strip_prefix("cloudmcp "))
        .map(str::to_owned);
    Ok(json!({
        "os": lines.first().copied().unwrap_or(""),
        "arch": lines.get(1).copied().unwrap_or(""),
        "version": version,
        "cloudflared": lines.contains(&"cloudflared"),
        "latest": env!("CARGO_PKG_VERSION"),
    }))
}

/// Installs or upgrades CloudMCP (this app's version) and, when missing, cloudflared into
/// `~/.local/bin` on the host, then enables the systemd user service.
#[tauri::command]
pub async fn node_install(host: String) -> AppResult<Value> {
    let version = env!("CARGO_PKG_VERSION");
    let script = format!(
        r#"set -e
case "$(uname -s)" in Linux) ;; *) echo "仅支持 Linux 主机" >&2; exit 1;; esac
case "$(uname -m)" in
  x86_64|amd64) a=x86_64; c=amd64;;
  aarch64|arm64) a=aarch64; c=arm64;;
  *) echo "不支持的架构 $(uname -m)" >&2; exit 1;;
esac
fetch() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL "$1" -o "$2"; else wget -qO "$2" "$1"; fi; }}
bin="$HOME/.local/bin"; mkdir -p "$bin"; t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
name="cloudmcp_{version}_linux_$a"
fetch "{REPO}/releases/download/{version}/$name.tar.gz" "$t/c.tgz" || {{ echo "下载 CloudMCP {version} 失败" >&2; exit 1; }}
tar -xzf "$t/c.tgz" -C "$t"
systemctl --user stop cloudmcp >/dev/null 2>&1 || true
pkill -f "^$bin/cloudmcp( --data-dir [^ ]+)? serve" >/dev/null 2>&1 || true
install -m 755 "$t/$name/cloudmcp" "$bin/cloudmcp"
if ! PATH="$bin:$PATH" command -v cloudflared >/dev/null 2>&1; then
  fetch "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-$c" "$t/cloudflared" && install -m 755 "$t/cloudflared" "$bin/cloudflared" || echo "cloudflared 安装失败，可稍后手动安装" >&2
fi
"$bin/cloudmcp" service install --enable >&2 || echo "未能启用 systemd 服务，将按需启动" >&2
"$bin/cloudmcp" version
"#
    );
    let out = run(&host, "sh -s", &script, Duration::from_secs(300)).await?;
    Ok(json!({ "version": out.trim().strip_prefix("cloudmcp ").unwrap_or(out.trim()) }))
}

/// A page call for a remote node. A Cloudflare login opens the authorization link here on the Mac
/// and waits until the node holds the certificate.
#[tauri::command]
pub async fn node_call(
    state: State<'_, Arc<Store>>,
    node: String,
    command: String,
    args: Option<Value>,
) -> AppResult<Value> {
    let node = find(&state, &node)?;
    let result = rpc(&node.host, &command, args.unwrap_or_else(|| json!({}))).await?;
    if command == "cloudflare_login" {
        if let Some(url) = result.get("url").and_then(Value::as_str) {
            if !url.starts_with("https://") {
                return Err("授权链接无效".into());
            }
            let _ = std::process::Command::new("/usr/bin/open")
                .arg(url)
                .status();
            let deadline = std::time::Instant::now() + Duration::from_secs(600);
            while std::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let status = rpc(&node.host, "cloudflare_status", json!({})).await?;
                if status["logged_in"] == json!(true) {
                    return Ok(Value::Null);
                }
            }
            return Err("等待浏览器授权超时，请重新登录".into());
        }
        return Ok(Value::Null);
    }
    Ok(result)
}
