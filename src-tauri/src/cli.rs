//! The headless `cloudmcp` command line for servers without a desktop (Linux). The desktop app
//! builds the same binary with a window; without the `desktop` feature this is the only entry.
use crate::{
    cloudflare, headless, privacy,
    store::{err, AppResult, Settings, Store},
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};

const USAGE: &str = "CloudMCP — scoped local MCP tools for remote agents

Usage: cloudmcp [--data-dir DIR] <command>

Commands:
  serve [--config FILE] [--tunnel]   Run the MCP service until stopped (Ctrl-C / SIGTERM)
  status                             Show settings, directories and the MCP address
  token [--rotate]                   Print (or replace) the MCP access token
  dir list                           List authorized directories
  dir add PATH [--name NAME]         Authorize a directory
  dir rm NAME                        Remove an authorized directory
  tunnel login                       Authorize Cloudflare (prints a link to open in any browser)
  tunnel setup HOSTNAME              Create a fixed tunnel for HOSTNAME, e.g. linux.example.com
  tunnel logout                      Forget the Cloudflare authorization
  config get [KEY]                   Print settings as JSON
  config set KEY VALUE               Change one setting (VALUE is JSON or plain text)
  service install                    Write a systemd user service and print how to enable it
  version                            Print the version

The data directory defaults to the desktop app's, or CLOUDMCP_DATA_DIR when set.
Changes made while `serve` runs take effect after the service restarts.";

/// Whether the desktop build should treat its first argument as a CLI command rather than open
/// the window (macOS can pass its own launch arguments).
pub fn is_command(arg: &str) -> bool {
    matches!(
        arg,
        "--data-dir"
            | "help"
            | "--help"
            | "-h"
            | "version"
            | "--version"
            | "-V"
            | "serve"
            | "status"
            | "token"
            | "dir"
            | "config"
            | "service"
            | "tunnel"
    )
}

pub fn run(args: Vec<String>) -> AppResult<()> {
    let mut args = args.into_iter().peekable();
    let mut data_dir = std::env::var_os("CLOUDMCP_DATA_DIR").map(PathBuf::from);
    if args.peek().map(String::as_str) == Some("--data-dir") {
        args.next();
        data_dir = Some(PathBuf::from(args.next().ok_or("--data-dir 需要目录")?));
    }
    let rest: Vec<String> = args.collect();
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    let open = || -> AppResult<Arc<Store>> {
        Store::open(match &data_dir {
            Some(dir) => dir.clone(),
            None => headless::default_data_dir()?,
        })
    };
    match words.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["version"] | ["--version"] | ["-V"] => {
            println!("cloudmcp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["serve", flags @ ..] => {
            let mut config = None;
            let mut tunnel = false;
            let mut it = flags.iter();
            while let Some(flag) = it.next() {
                match *flag {
                    "--config" => config = Some(*it.next().ok_or("--config 需要文件路径")?),
                    "--tunnel" => tunnel = true,
                    other => return Err(format!("未知参数：{other}\n\n{USAGE}")),
                }
            }
            let store = match config {
                Some(path) => headless::open_with_config(path, data_dir.clone())?,
                None => open()?,
            };
            headless::serve(store, tunnel)
        }
        ["status"] => {
            let store = open()?;
            let settings = store.config();
            println!("version     {}", env!("CARGO_PKG_VERSION"));
            println!(
                "data        {}",
                privacy::text(&store.dir.to_string_lossy())
            );
            println!("mcp         http://127.0.0.1:{}/mcp", settings.port);
            println!("tunnel      {}", tunnel_line(&settings));
            println!("agent       {}", settings.local_agent);
            println!(
                "workspace   {}",
                if settings.disk_mode {
                    "整盘（disk）"
                } else {
                    "授权目录"
                }
            );
            for scope in store.stored_scopes()? {
                println!("  {:<20} {}", scope.name, privacy::text(&scope.path));
            }
            Ok(())
        }
        ["token"] => {
            println!("{}", open()?.token.lock().unwrap());
            Ok(())
        }
        ["token", "--rotate"] => {
            println!("{}", open()?.rotate_token()?);
            Ok(())
        }
        ["dir", "list"] | ["dir"] => {
            for scope in open()?.stored_scopes()? {
                println!("{}\t{}", scope.name, scope.path);
            }
            Ok(())
        }
        ["dir", "add", path, flags @ ..] => {
            let name = match flags {
                [] => None,
                ["--name", name] => Some(*name),
                _ => return Err(USAGE.into()),
            };
            let path = PathBuf::from(path).canonicalize().map_err(err)?;
            let scope = open()?.add_scope(&path, name)?;
            println!("{}\t{}", scope.name, scope.path);
            Ok(())
        }
        ["dir", "rm", name] => {
            let store = open()?;
            let scope = store
                .stored_scopes()?
                .into_iter()
                .find(|s| s.name == *name)
                .ok_or_else(|| format!("没有名为 {name} 的授权目录"))?;
            store.remove_scope(&scope.id)
        }
        ["config", "get"] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&open()?.config()).map_err(err)?
            );
            Ok(())
        }
        ["config", "get", key] => {
            let value = json!(open()?.config());
            let value = value.get(*key).ok_or_else(|| format!("没有设置项 {key}"))?;
            println!("{value}");
            Ok(())
        }
        ["config", "set", key, value] => {
            let store = open()?;
            let settings = set_key(store.config(), key, value)?;
            store.save_settings(settings)
        }
        ["tunnel", "login"] => tunnel_login(&*open()?),
        ["tunnel", "setup", host] => {
            let store = open()?;
            let result = runtime()?.block_on(cloudflare::setup(&store, host))?;
            println!("{}", serde_json::to_string_pretty(&result).map_err(err)?);
            println!("运行 `cloudmcp serve --tunnel` 或重启服务后生效。");
            Ok(())
        }
        ["tunnel", "logout"] => cloudflare::logout(&*open()?),
        ["service", "install"] => install_service(data_dir.as_ref()),
        _ => Err(format!("无法识别的命令\n\n{USAGE}")),
    }
}

fn runtime() -> AppResult<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(err)
}

/// `cloudflared tunnel login` with its output shown: on a server the authorization link is
/// opened in a browser on any other device, and the certificate lands in CloudMCP's data.
fn tunnel_login(store: &Store) -> AppResult<()> {
    if cloudflare::logged_in(store) {
        println!("已登录 Cloudflare。");
        return Ok(());
    }
    cloudflare::private_dir(&cloudflare::home(store))?;
    let status = runtime()?.block_on(async {
        let mut cmd = cloudflare::cloudflared(store);
        cmd.args(["tunnel", "login"])
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit());
        cmd.status()
            .await
            .map_err(|e| format!("无法启动 cloudflared：{e}"))
    })?;
    if !cloudflare::logged_in(store) {
        store.audit("cloudflare.login", "", false);
        return Err(format!("Cloudflare 登录未完成（cloudflared {status}）"));
    }
    store.audit("cloudflare.login", "", true);
    println!("Cloudflare 已授权。下一步：cloudmcp tunnel setup <域名>");
    Ok(())
}

fn tunnel_line(s: &Settings) -> String {
    match (s.tunnel_mode.as_str(), s.public_url.is_empty()) {
        ("quick", _) => "quick（临时 trycloudflare 地址）".into(),
        (mode, true) => format!("{mode} {}", s.tunnel_name),
        (mode, false) => format!("{mode} {} → {}", s.tunnel_name, s.public_url),
    }
}

/// Sets one field through the settings' JSON form, so every setting is reachable by its name.
fn set_key(settings: Settings, key: &str, value: &str) -> AppResult<Settings> {
    let mut object = json!(settings);
    let slot = object
        .get_mut(key)
        .ok_or_else(|| format!("没有设置项 {key}"))?;
    let parsed = serde_json::from_str::<Value>(value).unwrap_or_else(|_| json!(value));
    // A string setting keeps plain text such as a path even when it happens to parse as JSON.
    *slot = if slot.is_string() && !parsed.is_string() {
        json!(value)
    } else {
        parsed
    };
    serde_json::from_value(object).map_err(|e| format!("{key} 的值无效：{e}"))
}

fn install_service(data_dir: Option<&PathBuf>) -> AppResult<()> {
    let exe = std::env::current_exe().map_err(err)?;
    let unit_dir = dirs::config_dir()
        .ok_or("无法解析配置目录")?
        .join("systemd/user");
    std::fs::create_dir_all(&unit_dir).map_err(err)?;
    let env = data_dir
        .map(|d| format!("Environment=CLOUDMCP_DATA_DIR={}\n", d.display()))
        .unwrap_or_default();
    let unit = format!(
        "[Unit]\nDescription=CloudMCP\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\n{env}ExecStart={} serve --tunnel\nRestart=on-failure\nRestartSec=5\n\n\
         [Install]\nWantedBy=default.target\n",
        exe.display()
    );
    let path = unit_dir.join("cloudmcp.service");
    std::fs::write(&path, unit).map_err(err)?;
    println!("已写入 {}", path.display());
    println!("启用并开机常驻：");
    println!("  systemctl --user daemon-reload");
    println!("  systemctl --user enable --now cloudmcp");
    println!("  sudo loginctl enable-linger $USER   # 未登录时也保持运行");
    Ok(())
}
