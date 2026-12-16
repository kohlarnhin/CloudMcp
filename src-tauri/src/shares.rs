//! Shares: extra access tokens for the same MCP endpoint. Each share sees only the directories
//! granted to it, each at its own level (read, or read and write), so one tunnel can serve
//! several people with different access. Shares run no commands for now: command execution and
//! the execution tools stay with the owner token, which keeps full access. Nor may a share change
//! anything in a Git directory, whose hooks and config run when the owner next uses Git there.
use crate::store::{err, now, AppResult, Scope, Store};
use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path};
use std::sync::Mutex;
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Serializes every read-modify-write of the share list, so concurrent management calls (the
/// window, a remote console) cannot write back a stale list such as an old token.
static WRITE: Mutex<()> = Mutex::new(());

/// What a share may do in one directory. Each level includes the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// List, read, search and view images.
    Read,
    /// Also write, edit, create and rename files; deleting and changing .git needs `risky`.
    Write,
    /// Also run commands and the enabled local agents (Codex, Pi) in the directory. Only the
    /// owner token has it; a share cannot be granted it.
    Execute,
}
impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "只读",
            Self::Write => "读写",
            Self::Execute => "读写与执行",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub scope_id: String,
    pub level: Level,
    /// With write: also delete files and directories and change anything in a Git directory,
    /// whose hooks and config run when the owner next uses Git there. Off unless chosen.
    #[serde(default)]
    pub risky: bool,
}
impl Grant {
    /// The permission names workspace_list reports to a share for this directory.
    pub fn permissions(&self) -> Vec<&'static str> {
        let mut p = vec!["read"];
        if self.level >= Level::Write {
            p.extend(["write", "create", "rename"]);
            if self.risky {
                p.extend(["delete", "git"]);
            }
        }
        p
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    pub name: String,
    pub token: String,
    pub enabled: bool,
    /// RFC 3339; the share stops working after this time.
    #[serde(default)]
    pub expires_at: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub grants: Vec<Grant>,
}
impl Share {
    pub fn expired(&self) -> bool {
        self.expires_at
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| t.with_timezone(&Utc) <= Utc::now())
    }
    pub fn active(&self) -> bool {
        self.enabled && !self.expired()
    }
    pub fn grant(&self, scope_id: &str) -> Option<&Grant> {
        self.grants.iter().find(|g| g.scope_id == scope_id)
    }
    pub fn level(&self, scope_id: &str) -> Option<Level> {
        self.grant(scope_id).map(|g| g.level)
    }
    /// Whether the share may delete and change Git directories in this directory.
    pub fn risky(&self, scope_id: &str) -> bool {
        self.grant(scope_id)
            .is_some_and(|g| g.risky && g.level >= Level::Write)
    }
    /// The share as the window shows it: no token, which the window asks for separately.
    pub fn public(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "enabled": self.enabled,
            "expires_at": self.expires_at,
            "expired": self.expired(),
            "created_at": self.created_at,
            "grants": self.grants,
        })
    }
}

/// What the window sends to create (no id) or change a share.
#[derive(Deserialize)]
pub struct ShareInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub grants: Vec<Grant>,
}
fn yes() -> bool {
    true
}

pub fn list(store: &Store) -> AppResult<Vec<Share>> {
    let raw: Option<String> = store
        .db
        .lock()
        .unwrap()
        .query_row("SELECT value FROM settings WHERE key='shares'", [], |r| {
            r.get(0)
        })
        // Only a missing row means no shares: a failed read must not let the next save replace
        // every share with the one being saved.
        .optional()
        .map_err(err)?;
    match raw {
        Some(raw) => {
            let mut shares: Vec<Share> = serde_json::from_str(&raw).map_err(err)?;
            // Shares run no commands: an execute grant saved by an earlier build reads as write.
            for g in shares.iter_mut().flat_map(|s| s.grants.iter_mut()) {
                g.level = g.level.min(Level::Write);
            }
            Ok(shares)
        }
        None => Ok(Vec::new()),
    }
}
fn persist(store: &Store, shares: &[Share]) -> AppResult<()> {
    store
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('shares', ?)",
            [serde_json::to_string(shares).map_err(err)?],
        )
        .map_err(err)?;
    Ok(())
}

/// The share a bearer token belongs to, when it is enabled and not expired. Every token is
/// compared in constant time.
pub fn by_token(store: &Store, token: &str) -> Option<Share> {
    if token.is_empty() {
        return None;
    }
    let mut found = None;
    for share in list(store).ok()? {
        if bool::from(share.token.as_bytes().ct_eq(token.as_bytes())) {
            found = Some(share);
        }
    }
    found.filter(Share::active)
}

pub fn get(store: &Store, id: &str) -> AppResult<Share> {
    list(store)?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "分享不存在或已删除".into())
}

fn validate(store: &Store, input: &ShareInput, others: &[Share]) -> AppResult<()> {
    let name = input.name.as_str();
    if name.trim() != name
        || name.is_empty()
        || name.chars().count() > 40
        || name.chars().any(char::is_control)
    {
        return Err("分享名称需为 1–40 个字符，首尾不能有空格".into());
    }
    if others.iter().any(|s| s.name == name) {
        return Err("分享名称已使用，请换一个".into());
    }
    if let Some(t) = &input.expires_at {
        DateTime::parse_from_rfc3339(t).map_err(|_| "到期时间格式无效".to_owned())?;
    }
    let scopes = store.stored_scopes()?;
    let mut seen = Vec::new();
    for g in &input.grants {
        if !scopes.iter().any(|s| s.id == g.scope_id) {
            return Err("授权的目录不存在或已撤销，请刷新后重试".into());
        }
        if g.level > Level::Write {
            return Err("分享暂不开放命令执行，目录只能授予只读或读写".into());
        }
        if seen.contains(&&g.scope_id) {
            return Err("同一目录只能授权一次".into());
        }
        seen.push(&g.scope_id);
    }
    Ok(())
}

/// Creates a share (with a new token) or changes one.
pub fn save(store: &Store, mut input: ShareInput) -> AppResult<Value> {
    for g in &mut input.grants {
        g.risky &= g.level == Level::Write;
    }
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut shares = list(store)?;
    let index = match &input.id {
        Some(id) => Some(
            shares
                .iter()
                .position(|s| &s.id == id)
                .ok_or("分享不存在或已删除")?,
        ),
        None => None,
    };
    let others: Vec<Share> = shares
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != index)
        .map(|(_, s)| s.clone())
        .collect();
    validate(store, &input, &others)?;
    let share = match index {
        Some(i) => {
            let old = shares[i].clone();
            let share = Share {
                name: input.name,
                enabled: input.enabled,
                expires_at: input.expires_at,
                grants: input.grants,
                ..old.clone()
            };
            shares[i] = share.clone();
            persist(store, &shares)?;
            store.audit("share.update", &share.name, true);
            share
        }
        None => {
            let share = Share {
                id: Uuid::new_v4().to_string(),
                name: input.name,
                token: crate::store::new_token(),
                enabled: input.enabled,
                expires_at: input.expires_at,
                created_at: now(),
                grants: input.grants,
            };
            shares.push(share.clone());
            persist(store, &shares)?;
            store.audit("share.create", &share.name, true);
            share
        }
    };
    Ok(share.public())
}

pub fn remove(store: &Store, id: &str) -> AppResult<()> {
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut shares = list(store)?;
    let share = shares
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .ok_or("分享不存在或已删除")?;
    shares.retain(|s| s.id != id);
    persist(store, &shares)?;
    crate::executions::cancel_share(store, id, None, "分享已删除")?;
    store.audit("share.remove", &share.name, true);
    Ok(())
}

pub fn token(store: &Store, id: &str) -> AppResult<String> {
    Ok(get(store, id)?.token)
}

/// Replaces a share's token; the old one stops working and its executions are stopped.
pub fn rotate(store: &Store, id: &str) -> AppResult<String> {
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut shares = list(store)?;
    let share = shares
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or("分享不存在或已删除")?;
    share.token = crate::store::new_token();
    let (token, name) = (share.token.clone(), share.name.clone());
    persist(store, &shares)?;
    crate::executions::cancel_share(store, id, None, "分享令牌已更新")?;
    store.audit("share.rotate", &name, true);
    Ok(token)
}

/// Drops a revoked directory from every share.
pub fn forget_scope(store: &Store, scope_id: &str) -> AppResult<()> {
    let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut shares = list(store)?;
    let before: usize = shares.iter().map(|s| s.grants.len()).sum();
    for s in &mut shares {
        s.grants.retain(|g| g.scope_id != scope_id);
    }
    if shares.iter().map(|s| s.grants.len()).sum::<usize>() != before {
        persist(store, &shares)?;
    }
    Ok(())
}

/// The directories a command may write to: every workspace for the owner. Shares run no
/// commands, so a share's execution (one left from an earlier build) is refused and stopped.
pub fn command_roots(store: &Store, share: Option<&str>) -> AppResult<Vec<Scope>> {
    match share {
        None => store.scopes(),
        Some(_) => Err(NO_COMMANDS.into()),
    }
}
const NO_COMMANDS: &str = "分享暂不开放命令执行";

pub const GIT_DENIED: &str = "此分享未开启「允许危险操作」，不能修改 .git 目录里的文件";
pub const DELETE_DENIED: &str = "此分享未开启「允许危险操作」，不能删除文件或目录";
/// Whether a path a share wants to change, relative to the workspace `base`, lies in a Git
/// directory: by name at any depth (any case, as on macOS), or through a symlink that leads there.
pub fn touches_git(base: &Path, rel: &str) -> bool {
    let is_git = |p: &Path| {
        p.components().any(|c| {
            matches!(c, Component::Normal(n) if n.to_string_lossy().eq_ignore_ascii_case(".git"))
        })
    };
    if is_git(Path::new(rel)) {
        return true;
    }
    // The deepest part of the path that exists, resolved, shows where a symlink really leads.
    let real_base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    // A directory granted from inside a Git directory is all Git directory.
    if is_git(&real_base) {
        return true;
    }
    let mut p = base.join(rel);
    loop {
        if let Ok(real) = p.canonicalize() {
            return match real.strip_prefix(&real_base) {
                Ok(inside) => is_git(inside),
                Err(_) => true,
            };
        }
        if !p.pop() {
            return false;
        }
    }
}

/// Who is calling the MCP endpoint: the owner token or one share.
#[derive(Clone)]
pub enum Access {
    Owner,
    Share(Share),
}
impl Access {
    pub fn share(&self) -> Option<&Share> {
        match self {
            Self::Owner => None,
            Self::Share(s) => Some(s),
        }
    }
    pub fn share_id(&self) -> Option<String> {
        self.share().map(|s| s.id.clone())
    }
    /// Whether the share this request came with still stands as it was: not deleted, disabled,
    /// expired or given a new token since the request was authenticated.
    pub fn current(&self, store: &Store) -> bool {
        match self {
            Self::Owner => true,
            Self::Share(share) => {
                get(store, &share.id).is_ok_and(|now| now.active() && now.token == share.token)
            }
        }
    }
    /// Checks that the caller may act on a workspace at `need` and returns the directory. A
    /// share is checked against its current grants, not the ones it had when the request began.
    pub fn check(&self, store: &Store, workspace: &str, need: Level) -> AppResult<Scope> {
        let Some(share) = self.share() else {
            return store.scope(workspace);
        };
        if need > Level::Write {
            return Err(NO_COMMANDS.into());
        }
        let share = match get(store, &share.id) {
            Ok(now) if now.active() && now.token == share.token => now,
            _ => return Err("分享已停用、过期或令牌已更新".into()),
        };
        if store.config().disk_mode {
            return Err("本机处于整盘模式，分享暂停使用".into());
        }
        let denied = || "目录未授权给此分享；请先调用 workspace_list 查询目录名称".to_owned();
        let scope = store.scope(workspace).map_err(|_| denied())?;
        match share.level(&scope.id) {
            None => Err(denied()),
            Some(level) if level < need => Err(format!(
                "此分享对目录 {} 只有{}权限，需要{}权限",
                scope.name,
                level.label(),
                need.label()
            )),
            Some(_) => Ok(scope),
        }
    }
    /// The workspaces the caller sees, each with its permissions.
    pub fn workspaces(&self, store: &Store) -> AppResult<Value> {
        const ALL: [&str; 6] = ["read", "write", "create", "rename", "delete", "execute"];
        match self {
            Self::Owner => Ok(json!({"workspaces": store.scopes()?, "permissions": ALL})),
            Self::Share(share) => {
                // List the grants as they are now, as check does.
                let share = match get(store, &share.id) {
                    Ok(now) if now.active() && now.token == share.token => now,
                    _ => return Err("分享已停用、过期或令牌已更新".into()),
                };
                let scopes = if store.config().disk_mode {
                    Vec::new()
                } else {
                    store.stored_scopes()?
                };
                let entries: Vec<Value> = scopes
                    .into_iter()
                    .filter_map(|scope| {
                        let grant = share.grant(&scope.id)?;
                        let mut v = json!(scope);
                        v["permissions"] = json!(grant.permissions());
                        Some(v)
                    })
                    .collect();
                Ok(json!({"workspaces": entries, "share": share.name}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, std::sync::Arc<Store>, String, String) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for d in ["a", "b"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        let store = Store::open(root.join("data")).unwrap();
        let a = store.add_scope(&root.join("a"), Some("a")).unwrap().id;
        let b = store.add_scope(&root.join("b"), Some("b")).unwrap().id;
        (temp, store, a, b)
    }

    #[test]
    fn a_failed_read_keeps_existing_shares() {
        let (_t, store, a, _b) = setup();
        let input = |name: &str| ShareInput {
            id: None,
            name: name.into(),
            enabled: true,
            expires_at: None,
            grants: vec![Grant {
                scope_id: a.clone(),
                level: Level::Read,
                risky: false,
            }],
        };
        save(&store, input("alice")).unwrap();
        let db = |sql: &str| store.db.lock().unwrap().execute_batch(sql).unwrap();
        db("ALTER TABLE settings RENAME TO settings_away");
        assert!(
            list(&store).is_err(),
            "a failed read is an error, not an empty list"
        );
        assert!(save(&store, input("bob")).is_err());
        db("ALTER TABLE settings_away RENAME TO settings");
        let names: Vec<_> = list(&store).unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["alice"]);
    }

    #[test]
    fn a_share_sees_and_reaches_only_its_directories_at_its_level() {
        let (_t, store, a, _b) = setup();
        let created = save(
            &store,
            ShareInput {
                id: None,
                name: "alice".into(),
                enabled: true,
                expires_at: None,
                grants: vec![Grant {
                    scope_id: a.clone(),
                    level: Level::Read,
                    risky: false,
                }],
            },
        )
        .unwrap();
        assert!(
            created.get("token").is_none(),
            "the window never gets tokens in lists"
        );
        let id = created["id"].as_str().unwrap().to_owned();
        let token = token(&store, &id).unwrap();
        assert_ne!(token, *store.token.lock().unwrap());
        let access = Access::Share(by_token(&store, &token).unwrap());
        let listed = access.workspaces(&store).unwrap();
        let names: Vec<&str> = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a"]);
        assert_eq!(listed["workspaces"][0]["permissions"], json!(["read"]));
        assert!(access.check(&store, "a", Level::Read).is_ok());
        assert!(access.check(&store, "a", Level::Write).is_err());
        assert!(access.check(&store, "b", Level::Read).is_err());
        assert!(Access::Owner.check(&store, "b", Level::Execute).is_ok());

        // Disabled, expired and rotated shares stop matching.
        save(
            &store,
            ShareInput {
                id: Some(id.clone()),
                name: "alice".into(),
                enabled: false,
                expires_at: None,
                grants: vec![],
            },
        )
        .unwrap();
        assert!(by_token(&store, &token).is_none());
        save(
            &store,
            ShareInput {
                id: Some(id.clone()),
                name: "alice".into(),
                enabled: true,
                expires_at: Some("2000-01-01T00:00:00Z".into()),
                grants: vec![],
            },
        )
        .unwrap();
        assert!(by_token(&store, &token).is_none());
        save(
            &store,
            ShareInput {
                id: Some(id.clone()),
                name: "alice".into(),
                enabled: true,
                expires_at: None,
                grants: vec![Grant {
                    scope_id: a.clone(),
                    level: Level::Write,
                    risky: false,
                }],
            },
        )
        .unwrap();
        assert!(by_token(&store, &token).is_some());
        // Shares run no commands, whatever they are granted.
        let access = Access::Share(by_token(&store, &token).unwrap());
        assert!(access.check(&store, "a", Level::Write).is_ok());
        assert!(access.check(&store, "a", Level::Execute).is_err());
        assert!(command_roots(&store, Some(&id)).is_err());
        assert_eq!(command_roots(&store, None).unwrap().len(), 2);
        let rotated = rotate(&store, &id).unwrap();
        assert!(by_token(&store, &token).is_none());
        assert!(by_token(&store, &rotated).is_some());
        assert!(by_token(&store, "").is_none());
    }

    #[test]
    fn git_directories_are_found_by_name_and_through_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        std::fs::create_dir_all(base.join("repo/.git/hooks")).unwrap();
        std::fs::create_dir(base.join("src")).unwrap();
        std::os::unix::fs::symlink("repo/.git", base.join("link")).unwrap();
        for rel in [
            ".git",
            ".git/hooks/pre-commit",
            ".GIT/config",
            "sub/.git",
            "repo/.git/config",
            "link/hooks/pre-commit",
            "link",
        ] {
            assert!(touches_git(base, rel), "{rel} is in a Git directory");
        }
        for rel in [
            "src/main.rs",
            "new.txt",
            "repo/README.md",
            ".gitignore",
            ".github/workflows/ci.yml",
        ] {
            assert!(!touches_git(base, rel), "{rel} is not in a Git directory");
        }
        assert!(touches_git(&base.join("repo/.git/hooks"), "pre-commit"));
        assert!(touches_git(&base.join("link"), "config"));

        // A grant saved before risky existed reads as not risky, and permissions follow it.
        let old: Grant = serde_json::from_str(r#"{"scope_id":"a","level":"write"}"#).unwrap();
        assert!(!old.risky);
        assert_eq!(old.permissions(), ["read", "write", "create", "rename"]);
        let risky = Grant { risky: true, ..old };
        assert_eq!(
            risky.permissions(),
            ["read", "write", "create", "rename", "delete", "git"]
        );
    }

    #[test]
    fn grants_follow_directories_and_names_stay_unique() {
        let (_t, store, a, b) = setup();
        let input = |name: &str, grants: Vec<Grant>| ShareInput {
            id: None,
            name: name.into(),
            enabled: true,
            expires_at: None,
            grants,
        };
        let g = |id: &str, level| Grant {
            scope_id: id.into(),
            level,
            risky: false,
        };
        let id = save(
            &store,
            input("bob", vec![g(&a, Level::Write), g(&b, Level::Read)]),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(save(&store, input("bob", vec![])).is_err());
        assert!(save(&store, input(" bob", vec![])).is_err());
        assert!(save(&store, input("x", vec![g("missing", Level::Read)])).is_err());
        assert!(save(&store, input("x", vec![g(&a, Level::Execute)])).is_err());
        // An execute grant saved by an earlier build reads as write.
        let mut stored = list(&store).unwrap();
        stored[0].grants[0].level = Level::Execute;
        persist(&store, &stored).unwrap();
        assert_eq!(get(&store, &id).unwrap().level(&a), Some(Level::Write));
        assert!(save(
            &store,
            input("x", vec![g(&a, Level::Read), g(&a, Level::Write)])
        )
        .is_err());
        store.remove_scope(&b).unwrap();
        assert_eq!(get(&store, &id).unwrap().grants, vec![g(&a, Level::Write)]);
        // Disk mode pauses every share.
        let share = Access::Share(get(&store, &id).unwrap());
        store.save_disk(true, vec![]).unwrap();
        assert!(share.check(&store, "a", Level::Read).is_err());
        assert_eq!(share.workspaces(&store).unwrap()["workspaces"], json!([]));
        remove(&store, &id).unwrap();
        assert!(list(&store).unwrap().is_empty());
    }
}
