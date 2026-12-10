use crate::{
    files,
    store::{err, AppResult, Store},
};
use std::path::{Path, PathBuf};
use tokio::process::Command;
pub fn terminate(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }
}

#[cfg(target_os = "macos")]
fn apple_developer_paths() -> Option<(PathBuf, PathBuf)> {
    // Match the system toolchain selected in the command's cleared environment.
    let output = std::process::Command::new("/usr/bin/xcode-select")
        .arg("--print-path")
        .env_clear()
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let selected = Path::new(
        std::str::from_utf8(&output.stdout)
            .ok()?
            .trim_end_matches(['\r', '\n']),
    );
    if !selected.is_absolute() {
        return None;
    }
    let developer = selected.canonicalize().ok()?;
    let tools = developer.join("usr").canonicalize().ok()?;
    (tools.is_dir() && tools != developer && tools.starts_with(&developer))
        .then_some((developer, tools))
}

/// `share` is, for a share's command, the snapshot of directories it may execute in: the sandbox
/// writes only there, and the worker records the same snapshot to revoke against.
pub fn command(
    store: &Store,
    workspace: &str,
    command: &str,
    share: Option<&[crate::store::Scope]>,
) -> AppResult<(Command, tempfile::TempDir)> {
    if !SUPPORTED {
        return Err("直接命令执行当前仅支持 macOS 与 Linux".into());
    }
    if command.trim().is_empty() || command.len() > 16000 {
        return Err("命令不能为空且不能超过 16 KB".into());
    }
    let scope = store.scope(workspace)?;
    files::root(store, &scope.id)?;
    if share.is_some_and(|roots| !roots.iter().any(|s| s.id == scope.id)) {
        return Err("此分享没有这个目录的执行权限".into());
    }
    let temp = tempfile::tempdir().map_err(err)?;
    #[cfg(not(target_os = "macos"))]
    {
        let cmd = linux_command(store, &scope.path, command, temp.path(), share)?;
        return Ok((cmd, temp));
    }
    #[cfg(target_os = "macos")]
    {
        let mut profile = "(version 1)\n(deny default)\n(allow process-exec process-fork sysctl-read mach-lookup)\n(allow signal process-info* (target same-sandbox))\n(allow file-read-metadata)\n(allow file-read* (literal \"/\"))\n(allow file-write-data (literal \"/dev/null\"))\n(allow network*)\n".to_owned();
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        for path in [
            "/System",
            "/usr",
            "/bin",
            "/sbin",
            "/Library/Apple",
            "/Library/Frameworks",
            "/opt/homebrew",
            "/private/etc",
            "/dev",
        ] {
            profile.push_str(&format!("(allow file-read* (subpath \"{path}\"))\n"));
        }
        if let Some((developer, tools)) = apple_developer_paths() {
            cmd.arg("-D")
                .arg(format!("APPLE_DEVELOPER_DIR={}", developer.display()))
                .arg("-D")
                .arg(format!("APPLE_DEVELOPER_USR={}", tools.display()));
            // Apple's /usr/bin/git uses xcrun, which reads the selected developer directory and its SDKs.
            profile.push_str(
                "(allow file-read* (subpath (param \"APPLE_DEVELOPER_DIR\")))\n\
             (allow file-read* (subpath (param \"APPLE_DEVELOPER_USR\")))\n\
             (allow file-read* (subpath \"/private/var/db/xcode_select_link\"))\n\
             (allow file-read* (subpath \"/private/var/select\"))\n",
            );
        }
        let scopes = match share {
            Some(roots) => roots.to_vec(),
            None => store.scopes()?,
        };
        for (index, root) in scopes.iter().enumerate() {
            let path = Path::new(&root.path);
            if path.canonicalize().map_err(err)? != path {
                return Err("授权目录路径已改变，请在本机重新授权".into());
            }
            cmd.args(["-D", &format!("ROOT_{index}={}", root.path)]);
            profile.push_str(&format!(
                "(allow file-read* file-write* (subpath (param \"ROOT_{index}\")))\n"
            ));
            profile.push_str(&format!(
                "(deny file-write-unlink (literal (param \"ROOT_{index}\")))\n"
            ));
        }
        // The disk workspace covers CloudMCP's data directory and the user's exclusions; keep them out
        // of reach. Later rules win in a sandbox profile, so these denies override the allows above.
        let hidden = store
            .hidden_dirs()
            .into_iter()
            .filter(|d| scopes.iter().any(|s| d.starts_with(&s.path)));
        for (index, dir) in hidden.enumerate() {
            cmd.args(["-D", &format!("HIDDEN_{index}={}", dir.display())]);
            profile.push_str(&format!(
                "(deny file-read* file-write* (subpath (param \"HIDDEN_{index}\")))\n"
            ));
        }
        cmd.args([
            "-D",
            &format!(
                "COMMAND_TMP={}",
                temp.path().canonicalize().map_err(err)?.display()
            ),
        ]);
        profile.push_str("(allow file-read* file-write* (subpath (param \"COMMAND_TMP\")))\n");
        // Every local agent choice gets the developer toolchain: remote callers commit and push with
        // command_exec even when Codex or Pi does the implementation work.
        let toolchain = toolchain_access(&mut cmd, &mut profile);
        // A share's command must not write the owner's other directories, even ones under a
        // temp or cache path the toolchain rules allow. Later rules win, so these come last.
        if share.is_some() {
            // CloudMCP's own data directory stays out of reach wherever it lives.
            cmd.args(["-D", &format!("DATA_DIR={}", store.data_dir().display())]);
            profile.push_str("(deny file-read* file-write* (subpath (param \"DATA_DIR\")))\n");
            let others = store
                .stored_scopes()?
                .into_iter()
                .filter(|s| !scopes.iter().any(|r| r.id == s.id));
            for (index, other) in others.enumerate() {
                cmd.args(["-D", &format!("OTHER_{index}={}", other.path)]);
                profile.push_str(&format!(
                    "(deny file-read* file-write* (subpath (param \"OTHER_{index}\")))\n"
                ));
            }
        }
        cmd.args(["-p", &profile, "/bin/sh", "-c", command])
            .env_clear()
            .env("TMPDIR", temp.path())
            .env("LANG", "en_US.UTF-8")
            .current_dir(&scope.path);
        cmd.env("HOME", &toolchain.home)
            .env("PATH", &toolchain.path);
        for (key, value) in toolchain.env {
            cmd.env(key, value);
        }
        Ok((cmd, temp))
    }
}

/// Platforms with a direct command runner.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// Linux servers run commands as the service user in the authorized directory, with a cleared
/// environment like macOS, inside the Landlock sandbox described in `landlock.rs`.
#[cfg(not(target_os = "macos"))]
fn linux_command(
    store: &Store,
    dir: &str,
    command: &str,
    temp: &Path,
    share: Option<&[crate::store::Scope]>,
) -> AppResult<Command> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let path = [
        ".cargo/bin",
        ".local/bin",
        ".bun/bin",
        ".volta/bin",
        ".local/share/pnpm",
    ]
    .iter()
    .map(|rel| home.join(rel))
    .filter(|p| p.is_dir())
    .map(|p| p.to_string_lossy().into_owned())
    .chain(["/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_owned()])
    .collect::<Vec<_>>()
    .join(":");
    let mut cmd;
    #[cfg(target_os = "linux")]
    if crate::landlock::disabled() {
        if share.is_some() {
            return Err("本机关闭了命令沙箱，分享的命令不能运行".into());
        }
        cmd = Command::new("/bin/sh");
    } else {
        let spec = crate::landlock::spec(store, temp, share)?;
        cmd = Command::new(std::env::current_exe().map_err(err)?);
        cmd.arg("--landlock")
            .arg(serde_json::to_string(&spec).map_err(err)?)
            .args(["--", "/bin/sh"]);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = store;
        cmd = Command::new("/bin/sh");
    }
    cmd.args(["-c", command])
        .env_clear()
        .env("TMPDIR", temp)
        .env(
            "LANG",
            std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()),
        )
        .env("HOME", &home)
        .env("PATH", path)
        .current_dir(dir);
    for key in [
        "USER",
        "LOGNAME",
        "SHELL",
        "SSH_AUTH_SOCK",
        "XDG_RUNTIME_DIR",
    ] {
        if let Ok(value) = std::env::var(key) {
            cmd.env(key, value);
        }
    }
    Ok(cmd)
}

#[cfg(target_os = "macos")]
const BASE_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Read-only toolchain locations, relative to the user's home directory.
#[cfg(target_os = "macos")]
const HOME_READ: &[&str] = &[
    ".gitconfig",
    ".gitignore_global",
    ".config",
    ".ssh",
    ".local",
    ".nvm",
    ".volta",
    ".npmrc",
    ".yarnrc",
    "Library/Keychains",
    "Library/Preferences",
    "Library/Application Support/fnm",
];
/// Toolchain homes and caches that builds update, relative to the user's home directory.
#[cfg(target_os = "macos")]
const HOME_WRITE: &[&str] = &[
    ".cargo",
    ".rustup",
    ".npm",
    ".pnpm-store",
    ".yarn",
    ".bun",
    ".cache",
    ".local/share/pnpm",
    ".local/state",
    ".ssh/known_hosts",
    "Library/pnpm",
    "Library/Caches",
];
/// Toolchain bin directories placed before the base PATH, relative to the user's home directory.
#[cfg(target_os = "macos")]
const HOME_BIN: &[&str] = &[
    ".cargo/bin",
    ".local/bin",
    "Library/pnpm",
    ".bun/bin",
    ".volta/bin",
];

#[cfg(target_os = "macos")]
struct Toolchain {
    home: PathBuf,
    path: String,
    env: Vec<(&'static str, String)>,
}

#[cfg(target_os = "macos")]
fn darwin_dir(name: libc::c_int) -> Option<PathBuf> {
    let mut buf = vec![0 as libc::c_char; 1024];
    let len = unsafe { libc::confstr(name, buf.as_mut_ptr(), buf.len()) };
    if len == 0 || len > buf.len() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_str()
        .ok()?;
    PathBuf::from(text).canonicalize().ok()
}

/// With Codex delegation turned off the calling agent implements changes itself, so ordinary
/// commands get the developer toolchain Codex would otherwise provide: the real HOME for Git and
/// SSH configuration, Rust and Node toolchains with their caches, Xcode, and the per-user
/// temporary and cache directories that xcrun, cargo and package managers write to.
/// Writes outside authorized directories stay limited to toolchain homes and caches.
#[cfg(target_os = "macos")]
fn toolchain_access(cmd: &mut Command, profile: &mut String) -> Toolchain {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let mut index = 0usize;
    let mut allow = |cmd: &mut Command, profile: &mut String, path: &Path, write: bool| {
        let Ok(path) = path.canonicalize() else {
            return;
        };
        let key = format!("TOOL_{index}");
        index += 1;
        cmd.args(["-D", &format!("{key}={}", path.display())]);
        let filter = if path.is_dir() { "subpath" } else { "literal" };
        let rights = if write {
            "file-read* file-write*"
        } else {
            "file-read*"
        };
        profile.push_str(&format!("(allow {rights} ({filter} (param \"{key}\")))\n"));
    };
    for path in [
        "/Library/Developer",
        "/Applications/Xcode.app",
        "/Applications/Xcode-beta.app",
        "/Library/Java",
    ] {
        allow(cmd, profile, Path::new(path), false);
    }
    for rel in HOME_READ {
        allow(cmd, profile, &home.join(rel), false);
    }
    // Git config often includes sibling files such as ~/.gitconfig-work through includeIf.
    if let Ok(entries) = std::fs::read_dir(&home) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with(".gitconfig") || name.starts_with(".gitignore"))
                && !HOME_READ.contains(&name.as_ref())
            {
                allow(cmd, profile, &entry.path(), false);
            }
        }
    }
    for rel in HOME_WRITE {
        allow(cmd, profile, &home.join(rel), true);
    }
    for dir in [
        libc::_CS_DARWIN_USER_TEMP_DIR,
        libc::_CS_DARWIN_USER_CACHE_DIR,
    ]
    .into_iter()
    .filter_map(darwin_dir)
    {
        allow(cmd, profile, &dir, true);
    }
    allow(cmd, profile, Path::new("/private/tmp"), true);
    // Keychain access for Git's osxkeychain helper, gh and other credential helpers: the login
    // keychain files, the system keychains and MDS database the Security framework opens, the
    // keychain search list in preferences, and the shared memory securityd uses for change notices.
    allow(cmd, profile, &home.join("Library/Keychains"), true);
    for path in [
        "/Library/Keychains",
        "/Library/Security",
        "/Library/Preferences",
        "/private/var/db/mds",
        "/private/var/db/DetachedSignatures",
    ] {
        allow(cmd, profile, Path::new(path), false);
    }
    profile.push_str(
        "(allow user-preference-read)\n\
         (allow ipc-posix-shm-read-data ipc-posix-shm-write-data ipc-posix-shm-read-metadata (ipc-posix-name \"com.apple.AppleDatabaseChanged\"))\n",
    );
    let mut env = Vec::new();
    for key in ["USER", "LOGNAME", "SHELL", "SSH_AUTH_SOCK"] {
        if let Ok(value) = std::env::var(key) {
            if key == "SSH_AUTH_SOCK" {
                allow(cmd, profile, Path::new(&value), true);
            }
            env.push((key, value));
        }
    }
    let path = HOME_BIN
        .iter()
        .map(|rel| home.join(rel))
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
        .chain([BASE_PATH.to_owned()])
        .collect::<Vec<_>>()
        .join(":");
    Toolchain { home, path, env }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::command;
    use crate::store::Store;

    #[tokio::test]
    async fn apple_git_can_initialize_a_repository_in_the_sandbox() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let store = Store::open(root.join("data")).unwrap();
        store.add_scope(&workspace, Some("git-test")).unwrap();

        let (mut cmd, _command_temp) =
            command(&store, "git-test", "/usr/bin/git init --quiet", None).unwrap();
        let output = cmd.output().await.unwrap();

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(workspace.join(".git/HEAD").is_file());
    }

    fn env_of(cmd: &tokio::process::Command, key: &str) -> Option<String> {
        cmd.as_std()
            .get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    #[tokio::test]
    async fn commands_get_the_developer_toolchain_with_every_local_agent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let store = Store::open(root.join("data")).unwrap();
        store.add_scope(&workspace, Some("tool-test")).unwrap();

        let (cmd, _sandbox_temp) = command(&store, "tool-test", "true", None).unwrap();
        let home = dirs::home_dir().unwrap();
        assert_eq!(
            env_of(&cmd, "HOME").unwrap(),
            home.to_string_lossy().as_ref(),
            "the default settings keep the toolchain"
        );

        let mut settings = store.config();
        settings.local_agent = "none".into();
        store.save_settings(settings).unwrap();
        let (mut cmd, _sandbox_temp) = command(
            &store,
            "tool-test",
            "/usr/bin/git --version && /usr/bin/git config --global --list >/dev/null && /usr/bin/git status --short >/dev/null 2>&1 || /usr/bin/git init --quiet",
            None,
        )
        .unwrap();
        assert_eq!(
            env_of(&cmd, "HOME").unwrap(),
            home.to_string_lossy().as_ref()
        );
        assert!(env_of(&cmd, "PATH").unwrap().ends_with("/usr/sbin:/sbin"));
        let output = cmd.output().await.unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(!stderr.contains("xcrun_db"), "{stderr}");
    }

    /// Stores a throwaway credential with Git's osxkeychain helper outside the sandbox and reads it
    /// back inside. It writes to the default keychain, so it only runs when CLOUDMCP_KEYCHAIN_TEST
    /// is set (CI prepares a temporary keychain for it).
    #[tokio::test]
    async fn git_reads_keychain_credentials_in_the_sandbox() {
        if std::env::var_os("CLOUDMCP_KEYCHAIN_TEST").is_none() {
            return;
        }
        let host = format!("cloudmcp-{}.invalid", uuid::Uuid::new_v4().simple());
        let helper = |action: &str, input: String| {
            let mut child = std::process::Command::new("/usr/bin/git")
                .args(["credential-osxkeychain", action])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            assert!(child.wait().unwrap().success());
        };
        let entry =
            format!("protocol=https\nhost={host}\nusername=ci\npassword=sandbox-secret\n\n");
        helper("store", entry.clone());

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let store = Store::open(root.join("data")).unwrap();
        store.add_scope(&workspace, Some("keychain-test")).unwrap();
        let (mut cmd, _sandbox_temp) = command(
            &store,
            "keychain-test",
            &format!("printf 'protocol=https\\nhost={host}\\n\\n' | /usr/bin/git credential-osxkeychain get"),
            None,
        )
        .unwrap();
        let output = cmd.output().await.unwrap();
        helper("erase", entry);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("password=sandbox-secret"),
            "stdout: {stdout}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
