//! The management API: the same operations the desktop window performs, addressed by command name
//! with JSON arguments. A serving CLI process listens on a private unix socket in its data
//! directory; the Mac app reaches a remote node by running `cloudmcp rpc` over SSH, so SSH is the
//! only authentication and the management surface never leaves the machine.
use crate::{
    cloudflare, executions, portal, privacy, prompts, proxy, server, shares, skills,
    store::{err, AppResult, Settings, Store},
    tunnel,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Everything the window shows on its pages in one value.
pub fn snapshot(store: &Store) -> AppResult<Value> {
    let scopes = store.stored_scopes()?;
    let audit = store.audits()?;
    let executions = executions::recent(store)?;
    let settings = store.config();
    let live = store.live.lock().unwrap();
    // Configuration executable paths stay local; public workspace paths are normalized.
    Ok(json!({
        "settings": settings,
        "scopes": privacy::value(json!(scopes)),
        "shares": shares::list(store)?.iter().map(shares::Share::public).collect::<Vec<_>>(),
        "executions": privacy::value(json!(executions)),
        "audit": privacy::value(json!(audit)),
        "server_running": live.server.is_some(),
        "tunnel_running": live.tunnel.is_some(),
        "public_url": live.tunnel_url,
        "tunnel_error": live.tunnel_error.as_ref().map(|e| privacy::text(e)),
        "data_dir": privacy::text(&store.dir.to_string_lossy()),
        "cloudflare": cloudflare::status(store),
        "platform": std::env::consts::OS,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

pub async fn dependencies(store: &Store) -> AppResult<Value> {
    let config = store.config();
    let mut entries = Vec::new();
    let mut checks = vec![("cloudflared", tunnel::executable(&config.cloudflared_path))];
    if config.codex_enabled {
        checks.push(("codex", PathBuf::from(&config.codex_path)));
    }
    if config.pi_enabled {
        checks.push(("pi", PathBuf::from(&config.pi_path)));
    }
    for (name, path) in checks {
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tokio::process::Command::new(&path)
                .arg("--version")
                .output(),
        )
        .await;
        let (available, version) = match output {
            Ok(Ok(o)) => (
                o.status.success(),
                crate::store::clipped(String::from_utf8_lossy(&o.stdout).trim(), 160),
            ),
            _ => (false, "未找到或无法启动".into()),
        };
        entries.push(json!({"name":name,"path":path.to_string_lossy(),"available":available,"version":privacy::text(&version)}));
    }
    Ok(json!(entries))
}

/// Subdirectories of `path` (the home directory when empty), for choosing a folder on a node
/// that has no file dialog.
pub fn browse(path: Option<&str>) -> AppResult<Value> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let dir = match path.map(str::trim).filter(|p| !p.is_empty()) {
        Some("~") => home.clone(),
        Some(p) => match p.strip_prefix("~/") {
            Some(tail) => home.join(tail),
            None => PathBuf::from(p),
        },
        None => home.clone(),
    };
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("无法打开目录：{e}"))?;
    if !dir.is_dir() {
        return Err("不是目录".into());
    }
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(err)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            dirs.push(name);
        }
    }
    dirs.sort_by_key(|n| (n.starts_with('.'), n.to_lowercase()));
    dirs.truncate(2000);
    Ok(json!({
        "path": dir.to_string_lossy(),
        "parent": dir.parent().map(|p| p.to_string_lossy().into_owned()),
        "home": home.to_string_lossy(),
        "dirs": dirs,
    }))
}

fn arg<T: DeserializeOwned>(args: &Value, keys: &[&str]) -> AppResult<T> {
    let value = keys
        .iter()
        .find_map(|k| args.get(*k))
        .cloned()
        .unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|e| format!("参数 {} 无效：{e}", keys[0]))
}
fn ok<T: serde::Serialize>(value: T) -> AppResult<Value> {
    Ok(json!(value))
}

/// Runs one management command. Names and argument keys match the desktop window's commands, so
/// the front end calls a remote node exactly as it calls the local one.
pub async fn call(store: &Arc<Store>, cmd: &str, args: Value) -> AppResult<Value> {
    let a = &args;
    match cmd {
        "snapshot" => snapshot(store),
        "add_scope" => {
            let path: String = arg(a, &["path"])?;
            let name: Option<String> = arg(a, &["name"])?;
            store
                .add_scope(Path::new(&path), name.as_deref())
                .map(|s| privacy::value(json!(s)))
                .map_err(|e| privacy::text(&e))
        }
        "remove_scope" => ok(store.remove_scope(&arg::<String>(a, &["id"])?)?),
        "rename_scope" => {
            ok(store.rename_scope(&arg::<String>(a, &["id"])?, &arg::<String>(a, &["name"])?)?)
        }
        "execution_detail" | "cancel_execution" => {
            let run = executions::RunArgs {
                workspace: arg(a, &["workspace"])?,
                run_id: arg(a, &["runId", "run_id"])?,
            };
            let result = if cmd == "execution_detail" {
                executions::get(store, run)
            } else {
                executions::cancel(store, run)
            };
            result.map(privacy::value).map_err(|e| privacy::text(&e))
        }
        "save_settings" => ok(store.save_settings(arg::<Settings>(a, &["settings"])?)?),
        "save_agents" => ok(store.save_agents(arg(a, &["agents"])?)?),
        "save_disk" => ok(store.save_disk(arg(a, &["enabled"])?, arg(a, &["excludes"])?)?),
        "save_auto_start" => ok(store.save_auto_start(arg(a, &["enabled"])?)?),
        "start_server" => ok(server::start(store.clone()).await?),
        "stop_server" => ok(server::stop(store)),
        "start_tunnel" => ok(tunnel::start(store.clone()).await?),
        "stop_tunnel" => ok(tunnel::stop(store)),
        "get_token" => ok(store.token.lock().unwrap().clone()),
        "rotate_token" => ok(store.rotate_token()?),
        "dependencies" => dependencies(store).await,
        "portal_status" => portal::call(portal::Action::Status).await,
        "cloudflare_login" => cloudflare::login_url(store).await,
        "cloudflare_status" => Ok(cloudflare::status(store)),
        "cloudflare_logout" => ok(cloudflare::logout(store)?),
        "cloudflare_setup" => cloudflare::setup(store, &arg::<String>(a, &["hostname"])?)
            .await
            .map_err(|e| privacy::text(&e)),
        "proxy_list" => {
            let entries: Vec<_> = proxy::list(store)?
                .into_iter()
                .map(|s| {
                    let connected = proxy::connected(store, &s.name);
                    let mut v = json!(s);
                    v["connected"] = json!(connected);
                    v
                })
                .collect();
            ok(entries)
        }
        "proxy_save" => {
            let original: Option<String> = arg(a, &["original"])?;
            ok(proxy::save(
                store,
                arg(a, &["server"])?,
                original.as_deref(),
            )?)
        }
        "proxy_remove" => ok(proxy::remove(store, &arg::<String>(a, &["name"])?)?),
        "proxy_toggle" => ok(proxy::set_enabled(
            store,
            &arg::<String>(a, &["name"])?,
            arg(a, &["enabled"])?,
        )?),
        "proxy_test" => proxy::test(store, &arg::<String>(a, &["name"])?)
            .await
            .map_err(|e| privacy::text(&e)),
        "proxy_import_sources" => ok(proxy::import_sources()),
        "proxy_parse" => ok(proxy::parse_pasted(&arg::<String>(a, &["text"])?)),
        "proxy_import" => ok(proxy::import(store, arg(a, &["servers"])?)?),
        "prompts_get" => Ok(prompts::overview(store)),
        "prompts_save" => ok(prompts::save(store, arg(a, &["text"])?)?),
        "skill_list" => ok(skills::list(store)?),
        "skill_read" => skills::read(store, &arg::<String>(a, &["name"])?, None, false),
        "skill_save" => {
            let original: Option<String> = arg(a, &["original"])?;
            ok(skills::save(
                store,
                &arg::<String>(a, &["name"])?,
                &arg::<String>(a, &["content"])?,
                original.as_deref(),
            )?)
        }
        "skill_remove" => ok(skills::remove(store, &arg::<String>(a, &["name"])?)?),
        "skill_toggle" => ok(skills::set_enabled(
            store,
            &arg::<String>(a, &["name"])?,
            arg(a, &["enabled"])?,
        )?),
        "skill_import_sources" => ok(skills::import_sources()),
        "skill_scan" => ok(skills::scan(Path::new(&arg::<String>(a, &["path"])?))),
        "skill_parse" => Ok(skills::parse_pasted(&arg::<String>(a, &["text"])?)),
        "skill_import" => ok(skills::import(store, arg(a, &["paths"])?)?),
        "share_save" => shares::save(store, arg(a, &["share"])?),
        "share_remove" => ok(shares::remove(store, &arg::<String>(a, &["id"])?)?),
        "share_token" => ok(shares::token(store, &arg::<String>(a, &["id"])?)?),
        "share_rotate" => ok(shares::rotate(store, &arg::<String>(a, &["id"])?)?),
        "browse_dirs" => browse(arg::<Option<String>>(a, &["path"])?.as_deref()),
        "version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        _ => Err(format!("未知的管理命令：{cmd}")),
    }
}

/// Path of the management socket inside a data directory.
pub fn socket_path(dir: &Path) -> PathBuf {
    dir.join("admin.sock")
}

/// Serves the management API on the data directory's unix socket, readable only by the owner.
/// Each connection carries one request line `{"cmd":..,"args":{..}}` and gets one response line
/// `{"ok":..}` or `{"err":".."}`.
#[cfg(unix)]
pub async fn listen(store: Arc<Store>) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let path = socket_path(&store.dir);
    if path.exists() {
        if tokio::net::UnixStream::connect(&path).await.is_ok() {
            return Err("另一个 CloudMCP 服务正在使用此数据目录".into());
        }
        std::fs::remove_file(&path).map_err(err)?;
    }
    let listener = tokio::net::UnixListener::bind(&path).map_err(err)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    crate::rt::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let store = store.clone();
            crate::rt::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                if BufReader::new(read).read_line(&mut line).await.is_err() {
                    return;
                }
                let reply = respond(&store, &line).await;
                let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
            });
        }
    });
    Ok(())
}

/// Answers one request line.
pub async fn respond(store: &Arc<Store>, line: &str) -> Value {
    let request: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => return json!({ "err": format!("请求无效：{e}") }),
    };
    let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
    let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
    match call(store, cmd, args).await {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "err": e }),
    }
}

/// Sends one request line to a running service and returns its response line.
#[cfg(unix)]
pub async fn request(dir: &Path, line: &str) -> std::io::Result<String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let stream = tokio::net::UnixStream::connect(socket_path(dir)).await?;
    let (read, mut write) = stream.into_split();
    write
        .write_all(format!("{}\n", line.trim()).as_bytes())
        .await?;
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await?;
    Ok(reply)
}
