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
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub const FILE: &str = "ssh-secrets.json";
/// Held with `flock` around every read-modify-write, so two instances sharing the data directory
/// never overwrite each other's changes.
const LOCK: &str = ".ssh-secrets.lock";

/// Where older versions kept a secret.
pub trait Legacy: Send + Sync {
    fn get(&self, account: &str) -> Option<String>;
    /// Removes the old copy; a missing one is not an error.
    fn delete(&self, account: &str) -> AppResult<()>;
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
    fn delete(&self, account: &str) -> AppResult<()> {
        match security_framework::passwords::delete_generic_password(KEYCHAIN, account) {
            Ok(()) => Ok(()),
            // errSecItemNotFound: nothing to delete.
            Err(e) if e.code() == -25300 => Ok(()),
            Err(e) => Err(format!("无法从钥匙串删除旧凭据：{e}")),
        }
    }
}

/// No older store to migrate from.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct NoLegacy;

impl Legacy for NoLegacy {
    fn get(&self, _: &str) -> Option<String> {
        None
    }
    fn delete(&self, _: &str) -> AppResult<()> {
        Ok(())
    }
}

pub struct Secrets {
    path: PathBuf,
    lock: Mutex<()>,
    legacy: Box<dyn Legacy>,
    /// Accounts already looked up in the legacy store this run, so a declined keychain prompt is
    /// not shown again until the next launch.
    tried: Mutex<HashSet<String>>,
    /// Secrets read from the legacy store that could not be written to the file yet. They stay
    /// usable, and each later read tries to write them again.
    pending: Mutex<HashMap<String, String>>,
}

/// The exclusive `flock` on the lock file, released when dropped.
struct FileLock(#[allow(dead_code)] fs::File);

impl Secrets {
    pub fn new(dir: &Path, legacy: Box<dyn Legacy>) -> Self {
        Self {
            path: dir.join(FILE),
            lock: Mutex::new(()),
            legacy,
            tried: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    fn file_lock(&self) -> AppResult<FileLock> {
        use std::os::fd::AsRawFd;
        let dir = self.dir();
        // The store opens the data directory as 0700; one made here for the file gets the same.
        if !dir.exists() {
            fs::create_dir_all(dir).map_err(err)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(err)?;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join(LOCK))
            .map_err(|e| format!("无法锁定 SSH 凭据文件：{e}"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(format!(
                "无法锁定 SSH 凭据文件：{}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(FileLock(file))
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
    /// Called with the file lock held, so temporary files an interrupted write left behind can go.
    fn write(&self, _lock: &FileLock, secrets: &BTreeMap<String, String>) -> AppResult<()> {
        let dir = self.dir();
        let prefix = format!(".{FILE}.");
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let text = serde_json::to_vec_pretty(secrets).map_err(err)?;
        let temp = dir.join(format!("{prefix}{}", uuid::Uuid::new_v4()));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            file.write_all(&text)?;
            file.sync_all()?;
            fs::rename(&temp, &self.path)
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法写入 SSH 凭据文件：{e}"));
        }
        // The new file is in place; syncing the directory entry only makes the rename durable
        // sooner, so a failure here is not reported as a failed write.
        if let Ok(dir) = fs::File::open(dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    /// Writes a secret read from the legacy store to the file, and only then removes the old
    /// copy. Kept in memory when the file cannot take it yet.
    fn persist(&self, account: &str, secret: &str) {
        let saved = self.file_lock().and_then(|lock| {
            let mut secrets = self.read()?;
            if !secrets.contains_key(account) {
                secrets.insert(account.to_owned(), secret.to_owned());
                self.write(&lock, &secrets)?;
            }
            Ok(())
        });
        let mut pending = self.pending.lock().unwrap();
        if saved.is_ok() {
            pending.remove(account);
            // Left behind if the keychain refuses; the file copy is the one used from now on.
            let _ = self.legacy.delete(account);
        } else {
            pending.insert(account.to_owned(), secret.to_owned());
        }
    }

    pub fn get(&self, account: &str) -> Option<String> {
        let _guard = self.lock.lock().unwrap();
        if let Some(secret) = self.read().ok()?.remove(account) {
            return Some(secret);
        }
        let pending = self.pending.lock().unwrap().get(account).cloned();
        if let Some(secret) = pending {
            self.persist(account, &secret);
            return Some(secret);
        }
        if !self.tried.lock().unwrap().insert(account.to_owned()) {
            return None;
        }
        let secret = self.legacy.get(account)?;
        self.persist(account, &secret);
        Some(secret)
    }

    pub fn set(&self, account: &str, secret: &str) -> AppResult<()> {
        self.set_many(&[(account, secret)])
    }

    /// Writes several secrets in one replacement of the file, so either all or none are saved.
    pub fn set_many(&self, items: &[(&str, &str)]) -> AppResult<()> {
        let _guard = self.lock.lock().unwrap();
        let lock = self.file_lock()?;
        let mut secrets = self.read()?;
        let before = secrets.clone();
        for (account, secret) in items {
            secrets.insert((*account).to_owned(), (*secret).to_owned());
        }
        if secrets != before {
            self.write(&lock, &secrets)?;
        }
        let mut pending = self.pending.lock().unwrap();
        for (account, _) in items {
            pending.remove(*account);
        }
        Ok(())
    }

    pub fn delete(&self, account: &str) -> AppResult<()> {
        let _guard = self.lock.lock().unwrap();
        let lock = self.file_lock()?;
        let mut secrets = self.read()?;
        let in_file = secrets.remove(account).is_some();
        if in_file {
            self.write(&lock, &secrets)?;
        }
        let pending = self.pending.lock().unwrap().remove(account).is_some();
        if !in_file || pending {
            // A secret never moved over may still sit in the old store.
            self.legacy.delete(account)?;
        }
        Ok(())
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
        fn delete(&self, account: &str) -> AppResult<()> {
            self.items.lock().unwrap().remove(account);
            Ok(())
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
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec![LOCK.to_owned(), FILE.to_owned()]);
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
        // Still usable from memory, and the keychain copy stays.
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        assert_eq!(
            fake.items.lock().unwrap().get("node").map(String::as_str),
            Some("pw")
        );
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!dir.path().join(FILE).exists());
        // Once the directory is writable, the next read finishes the move.
        assert_eq!(store.get("node").as_deref(), Some("pw"));
        assert!(fake.items.lock().unwrap().is_empty());
        assert_eq!(fake.reads.lock().unwrap().len(), 1);
        let fresh = Secrets::new(dir.path(), Box::new(NoLegacy));
        assert_eq!(fresh.get("node").as_deref(), Some("pw"));
    }

    #[test]
    fn set_many_writes_together_and_clears_stale_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(format!(".{FILE}.leftover"));
        fs::write(&stale, "{}").unwrap();
        let store = Secrets::new(dir.path(), Box::new(NoLegacy));
        store
            .set_many(&[("node", "pass"), ("node#key", "key")])
            .unwrap();
        assert!(!stale.exists());
        assert_eq!(store.get("node").as_deref(), Some("pass"));
        assert_eq!(store.get("node#key").as_deref(), Some("key"));
    }

    #[test]
    fn instances_sharing_a_directory_keep_each_others_writes() {
        let dir = tempfile::tempdir().unwrap();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let path = dir.path().to_owned();
                std::thread::spawn(move || {
                    // Separate instances, as two app processes would have.
                    let store = Secrets::new(&path, Box::new(NoLegacy));
                    for i in 0..25 {
                        store.set(&format!("{t}-{i}"), "x").unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let store = Secrets::new(dir.path(), Box::new(NoLegacy));
        assert_eq!(store.read().unwrap().len(), 100);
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
