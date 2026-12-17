//! Remote node SSH secrets (passwords, key passphrases and private keys), kept the way `~/.ssh`
//! keeps keys: one JSON file in CloudMCP's own data directory, readable only by the user (0600,
//! directory 0700). The data directory is hidden from every file tool and command sandbox.
//!
//! Versions up to 0.3.5 kept them in the macOS login keychain, whose access list names the app's
//! signature. A self-signed build has no Team ID, so every update made macOS ask again. A secret
//! the file does not hold yet is read from the keychain once, written here, and only then removed
//! from the keychain.
use crate::store::{err, AppResult};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub const FILE: &str = "ssh-secrets.json";

/// Where older versions kept a secret.
pub trait Legacy: Send + Sync {
    fn get(&self, account: &str) -> Option<String>;
    /// Removes the old copy; failures are ignored, since the file already holds it.
    fn delete(&self, account: &str);
}

/// The login keychain service versions up to 0.3.5 used.
#[cfg(target_os = "macos")]
pub struct Keychain;

#[cfg(target_os = "macos")]
const KEYCHAIN: &str = "CloudMCP SSH";

#[cfg(target_os = "macos")]
impl Legacy for Keychain {
    fn get(&self, account: &str) -> Option<String> {
        security_framework::passwords::get_generic_password(KEYCHAIN, account)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    }
    fn delete(&self, account: &str) {
        let _ = security_framework::passwords::delete_generic_password(KEYCHAIN, account);
    }
}

/// No older store to migrate from.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct NoLegacy;

impl Legacy for NoLegacy {
    fn get(&self, _: &str) -> Option<String> {
        None
    }
    fn delete(&self, _: &str) {}
}

pub struct Secrets {
    path: PathBuf,
    lock: Mutex<()>,
    legacy: Box<dyn Legacy>,
    /// Accounts already looked up in the legacy store this run, so a declined keychain prompt is
    /// not shown again until the next launch.
    tried: Mutex<HashSet<String>>,
}

impl Secrets {
    pub fn new(dir: &Path, legacy: Box<dyn Legacy>) -> Self {
        Self {
            path: dir.join(FILE),
            lock: Mutex::new(()),
            legacy,
            tried: Mutex::new(HashSet::new()),
        }
    }

    fn read(&self) -> AppResult<BTreeMap<String, String>> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("SSH 凭据文件已损坏（{}）：{e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("无法读取 SSH 凭据文件：{e}")),
        }
    }

    /// Replaces the file atomically: a 0600 temporary file next to it, synced, then renamed over.
    fn write(&self, secrets: &BTreeMap<String, String>) -> AppResult<()> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let dir = self.path.parent().ok_or("SSH 凭据文件路径无效")?;
        // The store opens the data directory as 0700; one made here for the file gets the same.
        if !dir.exists() {
            fs::create_dir_all(dir).map_err(err)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(err)?;
        }
        let text = serde_json::to_vec_pretty(secrets).map_err(err)?;
        let temp = dir.join(format!(".{FILE}.{}", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(&text)?;
            file.sync_all()?;
            fs::rename(&temp, &self.path)?;
            // The rename is durable only once the directory entry is.
            fs::File::open(dir)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map_err(|e| format!("无法写入 SSH 凭据文件：{e}"))
    }

    pub fn get(&self, account: &str) -> Option<String> {
        let _guard = self.lock.lock().unwrap();
        // An unreadable file is never rewritten here, so the secrets it holds are not lost.
        let mut secrets = self.read().ok()?;
        if let Some(secret) = secrets.get(account) {
            return Some(secret.clone());
        }
        if !self.tried.lock().unwrap().insert(account.to_owned()) {
            return None;
        }
        let secret = self.legacy.get(account)?;
        secrets.insert(account.to_owned(), secret.clone());
        // The old copy goes only once the file holds the secret.
        if self.write(&secrets).is_ok() {
            self.legacy.delete(account);
        }
        Some(secret)
    }

    pub fn set(&self, account: &str, secret: &str) -> AppResult<()> {
        let _guard = self.lock.lock().unwrap();
        let mut secrets = self.read()?;
        if secrets.get(account).map(String::as_str) == Some(secret) {
            return Ok(());
        }
        secrets.insert(account.to_owned(), secret.to_owned());
        self.write(&secrets)
    }

    pub fn delete(&self, account: &str) -> AppResult<()> {
        let _guard = self.lock.lock().unwrap();
        let mut secrets = self.read()?;
        if secrets.remove(account).is_some() {
            self.write(&secrets)
        } else {
            // A secret never moved over may still sit in the old store.
            self.legacy.delete(account);
            Ok(())
        }
    }
}

static SECRETS: OnceLock<Secrets> = OnceLock::new();

/// Opens the secret file in the app's data directory; called once at startup.
pub fn init(dir: &Path) {
    #[cfg(target_os = "macos")]
    let legacy: Box<dyn Legacy> = Box::new(Keychain);
    #[cfg(not(target_os = "macos"))]
    let legacy: Box<dyn Legacy> = Box::new(NoLegacy);
    let _ = SECRETS.set(Secrets::new(dir, legacy));
}

pub fn global() -> AppResult<&'static Secrets> {
    SECRETS.get().ok_or_else(|| "SSH 凭据存储尚未初始化".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, sync::Arc};

    #[derive(Default)]
    struct Fake {
        items: Mutex<BTreeMap<String, String>>,
        reads: Mutex<Vec<String>>,
    }
    impl Legacy for Arc<Fake> {
        fn get(&self, account: &str) -> Option<String> {
            self.reads.lock().unwrap().push(account.to_owned());
            self.items.lock().unwrap().get(account).cloned()
        }
        fn delete(&self, account: &str) {
            self.items.lock().unwrap().remove(account);
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn round_trips_with_private_permissions() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        let store = Secrets::new(&dir, Box::new(NoLegacy));
        assert_eq!(store.get("node"), None);
        store.set("node", "pw").unwrap();
        store.set("node#key", "-----BEGIN KEY-----\n").unwrap();
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        assert_eq!(mode(&dir.join(FILE)), 0o600);
        assert_eq!(mode(&dir), 0o700);
        // A fresh instance reads what the last one wrote, and no temporary file is left behind.
        let again = Secrets::new(&dir, Box::new(NoLegacy));
        assert_eq!(
            again.get("node#key").as_deref(),
            Some("-----BEGIN KEY-----\n")
        );
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(FILE)]);
        again.set("node", "new").unwrap();
        assert_eq!(again.get("node").as_deref(), Some("new"));
        assert_eq!(mode(&dir.join(FILE)), 0o600);
    }

    #[test]
    fn delete_removes_only_that_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = Secrets::new(dir.path(), Box::new(NoLegacy));
        store.set("a", "1").unwrap();
        store.set("b", "2").unwrap();
        store.delete("a").unwrap();
        store.delete("missing").unwrap();
        assert_eq!(store.get("a"), None);
        assert_eq!(store.get("b").as_deref(), Some("2"));
    }

    #[test]
    fn corrupt_file_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), "not json").unwrap();
        let fake = Arc::new(Fake::default());
        fake.items.lock().unwrap().insert("a".into(), "1".into());
        let store = Secrets::new(dir.path(), Box::new(fake.clone()));
        assert_eq!(store.get("a"), None);
        assert!(store.set("a", "2").is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join(FILE)).unwrap(),
            "not json"
        );
        assert!(fake.items.lock().unwrap().contains_key("a"));
    }

    #[test]
    fn migrates_from_legacy_once_and_removes_old_copy() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake::default());
        fake.items
            .lock()
            .unwrap()
            .insert("node".into(), "pw".into());
        let store = Secrets::new(dir.path(), Box::new(fake.clone()));
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        assert!(fake.items.lock().unwrap().is_empty());
        assert_eq!(mode(&dir.path().join(FILE)), 0o600);
        // Later reads come from the file without touching the old store.
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        let fresh = Secrets::new(dir.path(), Box::new(fake.clone()));
        assert_eq!(fresh.get("node").as_deref(), Some("pw"));
        assert_eq!(fake.reads.lock().unwrap().len(), 1);
        // A secret the old store lacks is asked for once per run, not on every read.
        assert_eq!(store.get("other"), None);
        assert_eq!(store.get("other"), None);
        assert_eq!(fake.reads.lock().unwrap().len(), 2);
    }

    #[test]
    fn keeps_legacy_copy_when_file_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        // A read-only data directory, so the file cannot be created.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let fake = Arc::new(Fake::default());
        fake.items
            .lock()
            .unwrap()
            .insert("node".into(), "pw".into());
        let store = Secrets::new(dir.path(), Box::new(fake.clone()));
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!dir.path().join(FILE).exists());
        assert_eq!(
            fake.items.lock().unwrap().get("node").map(String::as_str),
            Some("pw")
        );
    }

    #[test]
    fn delete_clears_unmigrated_legacy_copy() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake::default());
        fake.items
            .lock()
            .unwrap()
            .insert("node".into(), "pw".into());
        let store = Secrets::new(dir.path(), Box::new(fake.clone()));
        store.delete("node").unwrap();
        assert!(fake.items.lock().unwrap().is_empty());
        assert_eq!(store.get("node"), None);
    }
}
