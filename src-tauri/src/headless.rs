use crate::{
    privacy, server,
    store::{err, AppResult, Store},
};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Deserialize)]
struct Config {
    data_dir: Option<String>,
    port: Option<u16>,
    token: Option<String>,
    command_timeout_seconds: Option<u64>,
    codex_path: Option<String>,
    codex_enabled: Option<bool>,
    codex_remote: Option<bool>,
    /// Default delegation: none, codex or pi. Naming an agent here also enables it.
    local_agent: Option<String>,
    pi_enabled: Option<bool>,
    codex_review: Option<bool>,
    pi_review: Option<bool>,
    pi_path: Option<String>,
    #[serde(default)]
    directories: Vec<Directory>,
    /// Open the whole disk as the `disk` workspace instead of `directories`.
    disk: Option<bool>,
    /// Absolute directories hidden from the disk workspace.
    disk_excludes: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Directory {
    Path(String),
    Named { path: String, name: String },
}
fn expand(path: &str) -> AppResult<PathBuf> {
    if path == "~" {
        return dirs::home_dir().ok_or_else(|| "无法解析主目录".into());
    }
    if let Some(tail) = path.strip_prefix("~/") {
        return dirs::home_dir()
            .map(|p| p.join(tail))
            .ok_or_else(|| "无法解析主目录".into());
    }
    Ok(PathBuf::from(path))
}
/// The data directory the desktop app uses, shared by the headless runner and the CLI.
pub fn default_data_dir() -> AppResult<PathBuf> {
    Ok(dirs::data_dir()
        .ok_or("无法解析应用数据目录")?
        .join("dev.cloudmcp.desktop"))
}

pub fn run(path: &str) -> AppResult<()> {
    let store = open_with_config(path, None)?;
    serve(store, false)
}

/// Opens the store named by the config file (or `data_dir` when given) and applies the file.
pub fn open_with_config(path: &str, data_dir: Option<PathBuf>) -> AppResult<Arc<Store>> {
    let config: Config =
        serde_json::from_slice(&std::fs::read(expand(path)?).map_err(err)?).map_err(err)?;
    let data = match (data_dir, config.data_dir.as_deref()) {
        (Some(dir), _) => dir,
        (None, Some(path)) => expand(path)?,
        (None, None) => default_data_dir()?,
    };
    let store = Store::open(data)?;
    if config.port.is_some()
        || config.command_timeout_seconds.is_some()
        || config.codex_path.is_some()
        || config.codex_enabled.is_some()
        || config.codex_remote.is_some()
        || config.local_agent.is_some()
        || config.pi_enabled.is_some()
        || config.codex_review.is_some()
        || config.pi_review.is_some()
        || config.pi_path.is_some()
    {
        let mut settings = store.config();
        if let Some(port) = config.port {
            settings.port = port;
        }
        if let Some(timeout) = config.command_timeout_seconds {
            settings.command_timeout_seconds = timeout;
        }
        if let Some(enabled) = config.codex_enabled {
            settings.codex_enabled = enabled;
            settings.codex_review &= enabled;
            if !enabled && settings.local_agent == "codex" {
                settings.local_agent = "none".into();
            }
        }
        if let Some(remote) = config.codex_remote {
            settings.codex_remote = remote;
        }
        if let Some(enabled) = config.pi_enabled {
            settings.pi_enabled = enabled;
            settings.pi_review &= enabled;
            if !enabled && settings.local_agent == "pi" {
                settings.local_agent = "none".into();
            }
        }
        if let Some(review) = config.codex_review {
            settings.codex_review = review;
        }
        if let Some(review) = config.pi_review {
            settings.pi_review = review;
        }
        if let Some(agent) = config.local_agent {
            match agent.as_str() {
                "codex" => settings.codex_enabled = true,
                "pi" => settings.pi_enabled = true,
                _ => {}
            }
            settings.local_agent = agent;
        }
        if let Some(path) = config.pi_path {
            settings.pi_path = expand(&path)?.to_string_lossy().into_owned();
        }
        if let Some(path) = config.codex_path {
            settings.codex_path = expand(&path)?.to_string_lossy().into_owned();
        }
        store.save_settings(settings)?;
    }
    if let Some(token) = config.token {
        if token.len() < 32 || token.len() > 8192 || token.contains(['\n', '\r']) {
            return Err("配置中的访问令牌应至少 32 字节，且不能包含换行".into());
        }
        store
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings VALUES ('token',?)",
                [&token],
            )
            .map_err(err)?;
        *store.token.lock().unwrap() = token;
    }
    for directory in config.directories {
        let (path, name) = match directory {
            Directory::Path(p) => (p, None),
            Directory::Named { path, name } => (path, Some(name)),
        };
        let path = expand(&path)?.canonicalize().map_err(err)?;
        if let Some(scope) = store
            .stored_scopes()?
            .iter()
            .find(|s| Path::new(&s.path) == path)
        {
            if let Some(name) = name {
                if name != scope.name {
                    store.rename_scope(&scope.id, &name)?;
                }
            }
        } else {
            store.add_scope(&path, name.as_deref())?;
        }
    }
    if config.disk.is_some() || config.disk_excludes.is_some() {
        let current = store.config();
        let excludes = match config.disk_excludes {
            Some(list) => list
                .iter()
                .map(|p| expand(p).map(|p| p.to_string_lossy().into_owned()))
                .collect::<AppResult<_>>()?,
            None => current.disk_excludes,
        };
        store.save_disk(config.disk.unwrap_or(current.disk_mode), excludes)?;
    }
    Ok(store)
}

/// Runs the MCP service, and the tunnel when asked, until SIGINT or SIGTERM.
pub fn serve(store: Arc<Store>, tunnel: bool) -> AppResult<()> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(err)?.block_on(async move {
        #[cfg(unix)]
        crate::admin::listen(store.clone()).await?;
        server::start(store.clone()).await?;
        eprintln!("CloudMCP: http://127.0.0.1:{}/mcp",store.config().port);
        if tunnel || store.config().auto_start {
            crate::tunnel::start(store.clone()).await?;
            eprintln!("Tunnel: starting cloudflared ({})", store.config().tunnel_mode);
        }
        eprintln!("Local data: {}",privacy::text(&store.dir.to_string_lossy()));
        #[cfg(unix)] {
            use tokio::signal::unix::{signal,SignalKind};
            let mut term=signal(SignalKind::terminate()).map_err(err)?;
            tokio::select!{result=tokio::signal::ctrl_c()=>result.map_err(err)?,_=term.recv()=>{}}
        }
        #[cfg(not(unix))] tokio::signal::ctrl_c().await.map_err(err)?;
        server::stop(&store);
        crate::tunnel::stop(&store);
        #[cfg(unix)]
        let _ = std::fs::remove_file(crate::admin::socket_path(&store.dir));
        Ok(())
    })
}
