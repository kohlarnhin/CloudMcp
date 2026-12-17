use chrono::Utc;
use rand::{rngs::OsRng, RngCore};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub type AppResult<T> = Result<T, String>;
pub fn now() -> String {
    Utc::now().to_rfc3339()
}
pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn clipped(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect::<String>() + "\n…（已截断）"
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub port: u16,
    pub cloudflared_path: String,
    pub tunnel_mode: String,
    pub tunnel_name: String,
    pub public_url: String,
    pub result_chars: usize,
    pub command_timeout_seconds: u64,
    /// Start the MCP service and connect the tunnel when the app opens.
    pub auto_start: bool,
    /// Default delegation for remote callers: "none", "codex" or "pi". A default other than
    /// "none" must also be enabled below. Older settings only stored codex_enabled; Store::open
    /// derives this from it.
    pub local_agent: String,
    /// Whether codex_exec is offered at all. When enabled but not the default, remote agents
    /// use it only when the user explicitly asks for Codex.
    pub codex_enabled: bool,
    pub codex_path: String,
    pub codex_remote: bool,
    /// Ask the calling agent to have Codex review its finished changes (delegation=review)
    /// before committing. Needs codex_enabled.
    pub codex_review: bool,
    /// Whether pi_exec is offered at all; same rules as codex_enabled.
    pub pi_enabled: bool,
    pub pi_path: String,
    /// Ask the calling agent to have Pi review its finished changes (pi_exec delegation=review)
    /// before committing. Needs pi_enabled. Independent of codex_review.
    pub pi_review: bool,
    /// Open the whole disk ("/") as one workspace named `disk` instead of the listed directories.
    /// The listed directories are kept and come back when this is turned off.
    pub disk_mode: bool,
    /// Absolute directories hidden from the disk workspace. CloudMCP's data directory is always hidden.
    pub disk_excludes: Vec<String>,
}
impl Settings {
    /// Agents that are enabled but not the default: offered only on explicit request.
    pub fn on_request(&self) -> Vec<&'static str> {
        let mut agents = Vec::new();
        if self.codex_enabled && self.local_agent != "codex" {
            agents.push("codex");
        }
        if self.pi_enabled && self.local_agent != "pi" {
            agents.push("pi");
        }
        agents
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            port: 8787,
            cloudflared_path: "cloudflared".into(),
            tunnel_mode: "quick".into(),
            tunnel_name: String::new(),
            public_url: String::new(),
            result_chars: 6000,
            command_timeout_seconds: 3600,
            auto_start: false,
            local_agent: "none".into(),
            codex_enabled: false,
            codex_path: find_binary("codex"),
            codex_remote: true,
            codex_review: false,
            pi_enabled: false,
            pi_path: find_binary("pi"),
            pi_review: false,
            disk_mode: false,
            disk_excludes: Vec::new(),
        }
    }
}
/// The delegation part of Settings, saved on its own from the delegation page.
#[derive(Deserialize)]
pub struct AgentSettings {
    pub local_agent: String,
    pub codex_enabled: bool,
    pub codex_path: String,
    pub codex_remote: Option<bool>,
    pub codex_review: bool,
    pub pi_enabled: bool,
    pub pi_path: String,
    #[serde(default)]
    pub pi_review: bool,
}
fn validate_agents(s: &Settings) -> AppResult<()> {
    if !matches!(s.local_agent.as_str(), "none" | "codex" | "pi") {
        return Err("未知的本机委派方式".into());
    }
    if s.local_agent == "codex" && !s.codex_enabled {
        return Err("请先启用 Codex，再设为默认委派".into());
    }
    if s.local_agent == "pi" && !s.pi_enabled {
        return Err("请先启用 Pi，再设为默认委派".into());
    }
    if s.codex_review && !s.codex_enabled {
        return Err("请先启用 Codex，再打开完成后审查".into());
    }
    if s.pi_review && !s.pi_enabled {
        return Err("请先启用 Pi，再打开完成后审查".into());
    }
    if s.codex_enabled && s.codex_path.trim().is_empty() {
        return Err("Codex 可执行文件路径不能为空".into());
    }
    if s.pi_enabled && s.pi_path.trim().is_empty() {
        return Err("Pi 可执行文件路径不能为空".into());
    }
    Ok(())
}
pub fn find_binary(name: &str) -> String {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&paths)
        .chain(dirs::home_dir().map(|home| home.join(".local/bin")))
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
        ])
    {
        let p = dir.join(name);
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    name.to_owned()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Scope {
    pub id: String,
    pub name: String,
    pub path: String,
    pub created_at: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Audit {
    pub id: i64,
    pub time: String,
    pub action: String,
    pub target: String,
    pub success: bool,
}
#[derive(Default)]
pub struct LiveState {
    pub server: Option<CancellationToken>,
    pub port: Option<u16>,
    pub tunnel: Option<CancellationToken>,
    pub tunnel_url: Option<String>,
    pub tunnel_error: Option<String>,
    pub server_id: Option<String>,
    pub tunnel_id: Option<String>,
}
pub struct Store {
    pub dir: PathBuf,
    pub db: Mutex<Connection>,
    pub settings: Mutex<Settings>,
    pub token: Mutex<String>,
    pub live: Mutex<LiveState>,
    pub roots: Mutex<HashMap<String, Arc<cap_std::fs::Dir>>>,
    /// Live connections to forwarded local MCP servers.
    pub proxy: crate::proxy::Pool,
}
impl Store {
    pub fn open(dir: PathBuf) -> AppResult<Arc<Self>> {
        fs::create_dir_all(&dir).map_err(err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(err)?;
        }
        let db = Connection::open(dir.join("cloudmcp.sqlite3")).map_err(err)?;
        db.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(err)?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL); CREATE TABLE IF NOT EXISTS scopes (id TEXT PRIMARY KEY, name TEXT NOT NULL, path TEXT UNIQUE NOT NULL, created_at TEXT NOT NULL); CREATE TABLE IF NOT EXISTS audit (id INTEGER PRIMARY KEY, time TEXT NOT NULL, action TEXT NOT NULL, target TEXT NOT NULL, success INTEGER NOT NULL);").map_err(err)?;
        crate::executions::init(&db)?;
        crate::oauth::init(&db)?;
        let mut settings: Settings = db
            .query_row("SELECT value FROM settings WHERE key='settings'", [], |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()
            .map_err(err)?
            .map(|mut stored| {
                // Settings saved before the local agent choice existed only know codex_enabled.
                if stored.get("local_agent").is_none() {
                    let codex = stored["codex_enabled"].as_bool().unwrap_or(true);
                    stored["local_agent"] = Value::from(if codex { "codex" } else { "none" });
                }
                // Before 0.2.0 the single choice also decided which agent was available.
                if stored.get("pi_enabled").is_none() {
                    let agent = stored["local_agent"].as_str().unwrap_or("none").to_owned();
                    stored["codex_enabled"] = Value::from(agent == "codex");
                    stored["pi_enabled"] = Value::from(agent == "pi");
                }
                serde_json::from_value(stored)
            })
            .transpose()
            .map_err(err)?
            .unwrap_or_default();
        if !matches!(settings.local_agent.as_str(), "none" | "codex" | "pi")
            || (settings.local_agent == "codex" && !settings.codex_enabled)
            || (settings.local_agent == "pi" && !settings.pi_enabled)
        {
            settings.local_agent = "none".into();
        }
        settings.codex_review &= settings.codex_enabled;
        settings.pi_review &= settings.pi_enabled;
        let token: String = db
            .query_row("SELECT value FROM settings WHERE key='token'", [], |r| {
                r.get(0)
            })
            .unwrap_or_else(|_| new_token());
        db.execute(
            "INSERT OR REPLACE INTO settings VALUES ('token', ?)",
            [&token],
        )
        .map_err(err)?;
        let store = Arc::new(Self {
            dir,
            db: Mutex::new(db),
            settings: Mutex::new(settings),
            token: Mutex::new(token),
            live: Mutex::new(LiveState::default()),
            roots: Mutex::new(HashMap::new()),
            proxy: Default::default(),
        });
        for scope in store.all_scopes()? {
            if let Ok(root) =
                cap_std::fs::Dir::open_ambient_dir(&scope.path, cap_std::ambient_authority())
            {
                store.roots.lock().unwrap().insert(scope.id, Arc::new(root));
            }
        }
        Ok(store)
    }
    pub fn config(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }
    pub fn save_settings(&self, s: Settings) -> AppResult<()> {
        if s.port < 1024 {
            return Err("请选择 1024–65535 之间的端口".into());
        }
        if !(1000..=16000).contains(&s.result_chars) {
            return Err("结果字符上限应为 1000–16000".into());
        }
        if !(1..=86400).contains(&s.command_timeout_seconds) {
            return Err("命令执行时限应为 1–86400 秒".into());
        }
        validate_agents(&s)?;
        if !matches!(s.tunnel_mode.as_str(), "quick" | "named") {
            return Err("未知隧道模式".into());
        }
        if self.live.lock().unwrap().server.is_some() {
            return Err("请先停止连接，再修改设置".into());
        }
        self.persist(s)
    }
    /// Delegation can change while the service runs: each remote session reads it when it
    /// connects, so the change applies to new sessions.
    pub fn save_agents(&self, agents: AgentSettings) -> AppResult<()> {
        let mut s = self.config();
        s.local_agent = agents.local_agent;
        s.codex_enabled = agents.codex_enabled;
        s.codex_path = agents.codex_path;
        s.codex_remote = agents.codex_remote.unwrap_or(s.codex_remote);
        s.codex_review = agents.codex_review;
        s.pi_enabled = agents.pi_enabled;
        s.pi_path = agents.pi_path;
        s.pi_review = agents.pi_review;
        validate_agents(&s)?;
        self.persist(s)
    }
    /// Can change while the service runs; it only matters the next time the app opens.
    pub fn save_auto_start(&self, enabled: bool) -> AppResult<()> {
        let mut s = self.config();
        s.auto_start = enabled;
        self.persist(s)
    }
    fn persist(&self, s: Settings) -> AppResult<()> {
        self.db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings VALUES ('settings', ?)",
                [serde_json::to_string(&s).map_err(err)?],
            )
            .map_err(err)?;
        *self.settings.lock().unwrap() = s;
        Ok(())
    }
    /// The workspaces remote callers can use: the whole disk in disk mode, else the listed ones.
    pub fn scopes(&self) -> AppResult<Vec<Scope>> {
        if self.config().disk_mode {
            return Ok(vec![disk_scope()]);
        }
        self.stored_scopes()
    }
    /// Every workspace an execution may belong to, active or not.
    pub fn all_scopes(&self) -> AppResult<Vec<Scope>> {
        let mut scopes = self.stored_scopes()?;
        scopes.push(disk_scope());
        Ok(scopes)
    }
    /// The directories listed on the directories page.
    pub fn stored_scopes(&self) -> AppResult<Vec<Scope>> {
        let db = self.db.lock().unwrap();
        let mut q = db
            .prepare("SELECT id,name,path,created_at FROM scopes ORDER BY created_at")
            .map_err(err)?;
        let rows = q
            .query_map([], |r| {
                Ok(Scope {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })
            .map_err(err)?;
        rows.collect::<Result<_, _>>().map_err(err)
    }
    pub fn scope(&self, name: &str) -> AppResult<Scope> {
        let scopes = self.scopes()?;
        if let Some(scope) = scopes.iter().find(|s| s.id == name) {
            return Ok(scope.clone());
        }
        let matches: Vec<_> = scopes.into_iter().filter(|s| s.name == name).collect();
        match matches.len() {
            1 => Ok(matches.into_iter().next().unwrap()),
            0 => Err("目录未授权或已撤销；请先调用 workspace_list 查询目录名称".into()),
            _ => Err("存在同名授权目录，请在本机为目录设置唯一名称".into()),
        }
    }
    /// The data directory as the file system resolves it.
    pub fn data_dir(&self) -> PathBuf {
        self.dir.canonicalize().unwrap_or_else(|_| self.dir.clone())
    }
    /// Directories remote callers may never reach: CloudMCP's own data directory and, in disk
    /// mode, the user's exclusions.
    pub fn hidden_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.data_dir()];
        let s = self.config();
        if s.disk_mode {
            dirs.extend(s.disk_excludes.iter().map(PathBuf::from));
        }
        dirs
    }
    /// Whether an absolute path points into a hidden directory.
    pub fn is_private(&self, path: &Path) -> bool {
        let hidden = self.hidden_dirs();
        if hidden.iter().any(|d| path.starts_with(d)) || path.starts_with(&self.dir) {
            return true;
        }
        // Resolve symlinks; for a path that does not exist yet, resolve its nearest existing parent.
        let mut probe = path;
        loop {
            if let Ok(real) = probe.canonicalize() {
                return hidden.iter().any(|d| real.starts_with(d));
            }
            match probe.parent() {
                Some(parent) => probe = parent,
                None => return false,
            }
        }
    }
    /// Switches between the listed directories and the whole disk, and sets the disk exclusions.
    /// Running executions of the workspaces that stop being available are cancelled.
    pub fn save_disk(&self, enabled: bool, excludes: Vec<String>) -> AppResult<()> {
        let mut clean: Vec<String> = Vec::new();
        for exclude in excludes {
            let path = Path::new(exclude.trim());
            if !path.is_absolute() {
                return Err(format!("排除目录需为绝对路径：{exclude}"));
            }
            let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            if path == Path::new("/") {
                return Err("不能排除整个磁盘".into());
            }
            let path = path.to_string_lossy().into_owned();
            if !clean.contains(&path) {
                clean.push(path);
            }
        }
        let mut s = self.config();
        let switched = s.disk_mode != enabled;
        s.disk_mode = enabled;
        s.disk_excludes = clean;
        self.persist(s)?;
        if switched {
            if enabled {
                for scope in self.stored_scopes()? {
                    crate::executions::cancel_scope(self, Some(&scope.id), "已切换为整盘模式")?;
                }
            } else {
                crate::executions::cancel_scope(self, Some(DISK_ID), "已关闭整盘模式")?;
            }
            self.audit("disk.mode", if enabled { "on" } else { "off" }, true);
        }
        Ok(())
    }
    pub fn add_scope(&self, path: &Path, name: Option<&str>) -> AppResult<Scope> {
        let path = path.canonicalize().map_err(err)?;
        if !path.is_dir() {
            return Err("请选择一个目录".into());
        }
        let data = self.data_dir();
        if data.starts_with(&path) || path.starts_with(&data) {
            return Err(
                "授权目录不能包含 CloudMCP 自身的数据目录；要开放整个磁盘请使用整盘模式".into(),
            );
        }
        for s in self.stored_scopes()? {
            let p = Path::new(&s.path);
            if p.starts_with(&path) || path.starts_with(p) {
                return Err("此目录已授权，或与现有授权目录重叠".into());
            }
        }
        let root =
            cap_std::fs::Dir::open_ambient_dir(&path, cap_std::ambient_authority()).map_err(err)?;
        let name = name.map(str::to_owned).unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "root".into())
        });
        validate_scope_name(&name)?;
        let scope = Scope {
            id: Uuid::new_v4().to_string(),
            name,
            path: path.to_string_lossy().into_owned(),
            created_at: now(),
        };
        let inserted = self.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO scopes SELECT ?,?,?,? WHERE NOT EXISTS (SELECT 1 FROM scopes WHERE name=?)",
                params![scope.id, scope.name, scope.path, scope.created_at, scope.name],
            )
            .map_err(err)?;
        if inserted == 0 {
            return Err("目录名称已使用，请设置不同的名称".into());
        }
        self.roots
            .lock()
            .unwrap()
            .insert(scope.id.clone(), Arc::new(root));
        self.audit("scope.add", &scope.path, true);
        Ok(scope)
    }
    pub fn rename_scope(&self, id: &str, name: &str) -> AppResult<()> {
        validate_scope_name(name)?;
        let scope = self.stored_scope(id)?;
        let changed = self.db.lock().unwrap().execute(
            "UPDATE scopes SET name=? WHERE id=? AND NOT EXISTS (SELECT 1 FROM scopes WHERE name=? AND id<>?)",
            params![name, scope.id, name, scope.id],
        ).map_err(err)?;
        if changed == 0 {
            return Err("目录名称已使用，请设置不同的名称".into());
        }
        self.audit("scope.rename", name, true);
        Ok(())
    }
    fn stored_scope(&self, id: &str) -> AppResult<Scope> {
        self.stored_scopes()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| "目录未授权或已撤销".into())
    }
    pub fn remove_scope(&self, id: &str) -> AppResult<()> {
        let s = self.stored_scope(id)?;
        crate::executions::cancel_scope(self, Some(&s.id), "目录授权已撤销")?;
        self.db
            .lock()
            .unwrap()
            .execute("DELETE FROM scopes WHERE id=?", [&s.id])
            .map_err(err)?;
        self.roots.lock().unwrap().remove(&s.id);
        crate::shares::forget_scope(self, &s.id)?;
        self.audit("scope.remove", &s.path, true);
        Ok(())
    }
    pub fn cancel_commands(&self) {
        let _ = crate::executions::cancel_scope(self, None, "本机停止服务或更新令牌");
    }
    pub fn audit(&self, action: &str, target: &str, success: bool) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO audit (time,action,target,success) VALUES (?,?,?,?)",
            params![now(), action, clipped(target, 240), success],
        );
        let _ = db.execute(
            "DELETE FROM audit WHERE id < (SELECT MAX(id)-1000 FROM audit)",
            [],
        );
    }
    pub fn audits(&self) -> AppResult<Vec<Audit>> {
        let db = self.db.lock().unwrap();
        let mut q = db
            .prepare("SELECT id,time,action,target,success FROM audit ORDER BY id DESC LIMIT 100")
            .map_err(err)?;
        let rows = q
            .query_map([], |r| {
                Ok(Audit {
                    id: r.get(0)?,
                    time: r.get(1)?,
                    action: r.get(2)?,
                    target: r.get(3)?,
                    success: r.get(4)?,
                })
            })
            .map_err(err)?;
        rows.collect::<Result<_, _>>().map_err(err)
    }
    pub fn rotate_token(&self) -> AppResult<String> {
        let token = new_token();
        self.db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings VALUES ('token',?)",
                [&token],
            )
            .map_err(err)?;
        *self.token.lock().unwrap() = token.clone();
        self.cancel_commands();
        self.audit("token.rotate", "", true);
        Ok(token)
    }
}
fn validate_scope_name(name: &str) -> AppResult<()> {
    if name.trim() != name
        || name.is_empty()
        || name.chars().count() > 80
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || matches!(name, "." | "..")
        || Uuid::parse_str(name).is_ok()
    {
        return Err("目录名称需为 1–80 个字符，不能包含路径分隔符、控制字符或使用 UUID".into());
    }
    Ok(())
}
pub const DISK_ID: &str = "disk";
fn disk_scope() -> Scope {
    Scope {
        id: DISK_ID.into(),
        name: DISK_ID.into(),
        path: "/".into(),
        created_at: String::new(),
    }
}
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod settings_tests {
    use super::Store;

    #[test]
    fn older_codex_toggle_maps_to_the_local_agent_choice() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("data");
        {
            let store = Store::open(dir.clone()).unwrap();
            assert_eq!(store.config().local_agent, "none");
            assert!(!store.config().codex_enabled && !store.config().pi_enabled);
            store
                .db
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO settings VALUES ('settings', ?)",
                    [r#"{"port":8787,"codex_enabled":false,"codex_path":"codex"}"#],
                )
                .unwrap();
        }
        let store = Store::open(dir).unwrap();
        let settings = store.config();
        assert_eq!(settings.local_agent, "none");
        assert!(!settings.codex_enabled && !settings.pi_enabled);
        assert!(settings.codex_remote);

        let mut changed = settings.clone();
        changed.local_agent = "elsewhere".into();
        assert!(store.save_settings(changed).is_err());
        let mut changed = settings.clone();
        changed.local_agent = "codex".into();
        assert!(
            store.save_settings(changed).is_err(),
            "a default must be enabled first"
        );
        let mut changed = settings;
        changed.codex_enabled = true;
        changed.local_agent = "codex".into();
        store.save_settings(changed).unwrap();
        assert!(store.config().codex_enabled);
        assert!(store.config().on_request().is_empty());
    }

    #[test]
    fn the_old_single_choice_enables_only_that_agent() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("data");
        {
            let store = Store::open(dir.clone()).unwrap();
            store
                .db
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR REPLACE INTO settings VALUES ('settings', ?)",
                    [r#"{"port":8787,"local_agent":"pi","codex_enabled":false,"pi_path":"pi"}"#],
                )
                .unwrap();
        }
        let store = Store::open(dir).unwrap();
        let mut settings = store.config();
        assert_eq!(settings.local_agent, "pi");
        assert!(settings.pi_enabled && !settings.codex_enabled);

        settings.codex_enabled = true;
        settings.codex_path = "codex".into();
        settings.local_agent = "none".into();
        store.save_settings(settings).unwrap();
        assert_eq!(store.config().on_request(), ["codex", "pi"]);
    }

    #[test]
    fn delegation_can_change_while_the_service_runs() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        store.live.lock().unwrap().server = Some(Default::default());
        assert!(store.save_settings(store.config()).is_err());
        let agents = |local_agent: &str, codex_enabled: bool| super::AgentSettings {
            local_agent: local_agent.into(),
            codex_enabled,
            codex_path: "codex".into(),
            codex_remote: Some(false),
            codex_review: codex_enabled,
            pi_enabled: false,
            pi_path: "pi".into(),
            pi_review: false,
        };
        assert!(store.save_agents(agents("codex", false)).is_err());
        store.save_agents(agents("codex", true)).unwrap();
        let settings = store.config();
        assert!(settings.codex_enabled && settings.codex_review);
        assert_eq!(settings.local_agent, "codex");
        assert_eq!(settings.port, 8787);
        assert!(!settings.codex_remote);
        assert!(
            !Store::open(store.dir.clone())
                .unwrap()
                .config()
                .codex_remote
        );
        store.save_auto_start(true).unwrap();
        assert!(store.config().auto_start && store.config().codex_review);
    }
}
