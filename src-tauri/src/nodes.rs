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

/// How the app signs in to a node.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// Whatever `~/.ssh/config`, the agent and the default keys provide.
    #[default]
    Config,
    /// A password, kept in the app's SSH secret file (see `secrets.rs`).
    Password,
    /// A private key, kept in the SSH secret file with its passphrase when it has one.
    Key,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    /// A `~/.ssh/config` alias, a host name or an IP address (older nodes may hold `user@host`).
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default)]
    pub auth: Auth,
    /// The key file older versions signed in with. It is read into the secret file once it loads,
    /// unless a user certificate sits next to it, which only the file keeps working with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_path: Option<String>,
    /// Whether the secret file (the login keychain up to 0.3.5) holds this node's password or key
    /// passphrase. The name stays so saved nodes keep their meaning.
    #[serde(default)]
    pub has_secret: bool,
    /// Whether the secret file (the login keychain up to 0.3.5) holds this node's private key.
    #[serde(default)]
    pub has_key: bool,
    /// The saved key's type and fingerprint (`ED25519 SHA256:…`), for the window to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
}

/// A node as the window sends it: the connection plus, when the user entered them, the password or
/// passphrase and the private key to keep in the secret file, and a host key fingerprint the user has
/// just approved.
#[derive(Deserialize)]
pub struct Target {
    #[serde(flatten)]
    node: Node,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    host_key: Option<String>,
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

fn plain(value: &str, what: &str) -> AppResult<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.len() > 255
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("{what}格式无效"));
    }
    Ok(())
}

/// Trims and checks a node's connection fields.
fn tidy(mut node: Node) -> AppResult<Node> {
    node.host = node.host.trim().to_owned();
    plain(&node.host, "主机")?;
    node.user = node
        .user
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    if let Some(user) = &node.user {
        plain(user, "用户名")?;
        if user.contains('@') {
            return Err("用户名格式无效".into());
        }
    }
    if node.port == Some(0) {
        return Err("端口无效".into());
    }
    if node.auth != Auth::Key {
        node.key_path = None;
        node.has_key = false;
        node.key_fingerprint = None;
    }
    if node.auth == Auth::Config {
        node.has_secret = false;
    }
    let name = node.name.trim();
    node.name = if name.is_empty() {
        label(&node)
    } else {
        name.chars().take(40).collect()
    };
    Ok(node)
}

/// `user@host:port`, with the parts the node leaves to SSH defaults left out.
fn label(node: &Node) -> String {
    let mut text = node.host.clone();
    if let Some(user) = &node.user {
        text = format!("{user}@{text}");
    }
    if let Some(port) = node.port.filter(|p| *p != 22) {
        text = format!("{text}:{port}");
    }
    text
}

fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// A saved secret; one still in the keychain from an older version moves to the file here.
fn secret_get(id: &str) -> Option<String> {
    crate::secrets::global().ok()?.get(id)
}
fn secret_set(id: &str, secret: &str) -> AppResult<()> {
    crate::secrets::global()?.set(id, secret)
}
fn secret_delete(id: &str) -> AppResult<()> {
    crate::secrets::global()?.delete(id)
}
/// The secret file account holding a node's private key; its password or passphrase sits under the
/// node id itself.
fn key_account(id: &str) -> String {
    format!("{id}#key")
}

/// A private key as SSH reads it: Unix line endings and a final newline, without which OpenSSH
/// refuses the file.
fn normalize_key(text: &str) -> AppResult<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim();
    if text.len() > 32 * 1024
        || !text.starts_with("-----BEGIN ")
        || !text.contains("PRIVATE KEY-----")
        || !text.ends_with("-----")
    {
        return Err("私钥格式无效：需要以 -----BEGIN … PRIVATE KEY----- 开头的完整私钥".into());
    }
    Ok(format!("{text}\n"))
}

/// The user certificate OpenSSH would load next to an old node's key file, which a key written
/// elsewhere would lose; such nodes keep using the file.
fn key_cert(node: &Node) -> Option<PathBuf> {
    let path = expand(node.key_path.as_deref()?);
    let cert = PathBuf::from(format!("{}-cert.pub", path.display()));
    cert.is_file().then_some(cert)
}

/// The node's saved private key: the secret file copy, or for nodes from older versions the key file
/// they point at.
fn stored_key(node: &Node) -> Option<String> {
    if node.has_key {
        return secret_get(&key_account(&node.id));
    }
    let path = node.key_path.as_deref()?;
    normalize_key(&std::fs::read_to_string(expand(path)).ok()?).ok()
}

/// A private key or secret written out for one SSH run: 0600, in the app's private /tmp directory, and
/// deleted when dropped. SSH reads it only while signing in, so a shared connection outlives it.
struct TempKey(PathBuf);

impl TempKey {
    fn new(content: &str) -> AppResult<Self> {
        Self::named("key", content)
    }

    fn named(prefix: &str, content: &str) -> AppResult<Self> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let path = control_dir()?.join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(err)?;
        let key = TempKey(path);
        file.write_all(content.as_bytes()).map_err(err)?;
        Ok(key)
    }
}

impl Drop for TempKey {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const KEYGEN: &str = "/usr/bin/ssh-keygen";

/// Checks that a private key loads, with its passphrase when it has one. Returns whether it is
/// encrypted and its type and fingerprint.
async fn check_key(key: &str, passphrase: Option<&str>) -> AppResult<(bool, String)> {
    let file = TempKey::new(key)?;
    let output = |mut cmd: Command| async move {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(15), cmd.output())
            .await
            .map_err(|_| "校验私钥超时".to_owned())?
            .map_err(|e| format!("无法运行 ssh-keygen：{e}"))
    };
    let mut plain = Command::new(KEYGEN);
    plain.args(["-y", "-P", "", "-f"]).arg(&file.0);
    let mut out = output(plain).await?;
    let encrypted = !out.status.success();
    if encrypted {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !stderr.contains("incorrect passphrase") {
            return Err("私钥格式无效或不受支持".into());
        }
        let Some(passphrase) = passphrase.filter(|p| !p.is_empty()) else {
            return Err("这把私钥有口令，请填写私钥口令".into());
        };
        let mut cmd = Command::new(KEYGEN);
        cmd.args(["-y", "-f"]).arg(&file.0);
        let _secret = askpass_env(&mut cmd, Some(passphrase))?;
        out = output(cmd).await?;
        if !out.status.success() {
            return Err("私钥口令不正确".into());
        }
    }
    let public = TempKey::new(&String::from_utf8_lossy(&out.stdout))?;
    let mut list = Command::new(KEYGEN);
    list.arg("-lf").arg(&public.0);
    let listed = output(list).await?;
    let fingerprint = fingerprint(&String::from_utf8_lossy(&listed.stdout));
    if !listed.status.success() || !fingerprint.contains("SHA256:") {
        return Err("无法读取私钥指纹".into());
    }
    Ok((encrypted, fingerprint))
}

/// `ED25519 SHA256:…` from a `ssh-keygen -l` line such as `256 SHA256:… comment (ED25519)`.
fn fingerprint(line: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let hash = words
        .iter()
        .find(|w| w.starts_with("SHA256:"))
        .copied()
        .unwrap_or("");
    let kind = words
        .last()
        .filter(|w| w.starts_with('(') && w.ends_with(')'))
        .map(|w| w.trim_matches(['(', ')']))
        .unwrap_or("");
    format!("{kind} {hash}").trim().to_owned()
}

/// Makes SSH (or ssh-keygen) ask this app for passwords, passphrases and host keys. The secret
/// goes in a 0600 file the helper reads, never in the environment, which SSH can pass on to a
/// ProxyCommand or, through SendEnv, to the server; keep the returned file until the run ends.
fn askpass_env(cmd: &mut Command, secret: Option<&str>) -> AppResult<Option<TempKey>> {
    let exe = std::env::current_exe().map_err(err)?;
    cmd.env("SSH_ASKPASS", exe)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", ":0")
        .env(ASKPASS, "1")
        .env_remove(ASKPASS_SECRET)
        .env_remove(ASKPASS_HOST_KEY)
        .env_remove(ASKPASS_REPORT);
    let Some(secret) = secret else {
        return Ok(None);
    };
    let file = TempKey::named("secret", secret)?;
    cmd.env(ASKPASS_SECRET, &file.0);
    Ok(Some(file))
}

/// Where multiplexed SSH connections live. Unix socket paths are short on macOS, so this stays in
/// /tmp rather than the data directory.
fn control_dir() -> AppResult<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = PathBuf::from(format!("/tmp/cloudmcp-ssh-{}", unsafe { libc::getuid() }));
    std::fs::create_dir_all(&dir).map_err(err)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| sweep(&dir));
    Ok(dir)
}

/// Removes keys and secrets a crashed or force-quit run left behind. Runs once per launch, and
/// only takes files old enough that no SSH run can still be reading them.
fn sweep(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = ["key-", "gen-", "secret-", "hostkey-"]
            .iter()
            .any(|p| name.starts_with(p));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(120));
        if ours && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One SSH invocation for a node. The connection is shared between calls (ControlMaster), so a
/// password or passphrase is only needed when it is first opened. SSH asks for those, and for an
/// unknown host key, through this app running as its askpass helper (see [`askpass`]); the
/// password itself goes from the secret file or the form to the helper's environment, never onto a
/// command line.
struct Ssh<'a> {
    node: &'a Node,
    /// A password or passphrase the user has just typed and not saved yet.
    secret: Option<&'a str>,
    /// A private key the user has just entered and not saved yet.
    key: Option<&'a str>,
    /// A host key fingerprint the user has just approved.
    host_key: Option<&'a str>,
    /// Where the helper leaves an unknown host key's fingerprint for the window to show.
    report: Option<PathBuf>,
    /// Sign in on a connection of its own, neither using nor replacing the shared one: a form
    /// test must prove what the form holds without touching the saved node's connection.
    fresh: bool,
}

impl Ssh<'_> {
    fn base(
        &self,
        key_file: Option<&std::path::Path>,
        keep: &mut Vec<TempKey>,
    ) -> AppResult<Command> {
        let node = self.node;
        let control = if self.fresh {
            "none".to_owned()
        } else {
            control_dir()?.join("%C").display().to_string()
        };
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args([
            "-o",
            "ConnectTimeout=10",
            "-o",
            "StrictHostKeyChecking=ask",
            "-o",
            "NumberOfPasswordPrompts=1",
            "-o",
            "ControlMaster=auto",
            "-o",
            &format!("ControlPath={control}"),
            "-o",
            "ControlPersist=600",
            "-o",
            "ServerAliveInterval=15",
        ]);
        if let Some(port) = node.port {
            cmd.args(["-p", &port.to_string()]);
        }
        if let Some(user) = &node.user {
            cmd.args(["-l", user]);
        }
        match node.auth {
            Auth::Config => {}
            Auth::Password => {
                cmd.args([
                    "-o",
                    "PreferredAuthentications=keyboard-interactive,password,publickey",
                ]);
            }
            Auth::Key => {
                if let Some(key) = key_file {
                    cmd.arg("-i").arg(key);
                }
                if let Some(cert) = key_cert(node) {
                    cmd.arg("-o")
                        .arg(format!("CertificateFile={}", cert.display()));
                }
                cmd.args([
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "PreferredAuthentications=publickey",
                ]);
            }
        }
        let secret = match node.auth {
            Auth::Config => None,
            _ => self
                .secret
                .map(str::to_owned)
                .or_else(|| node.has_secret.then(|| secret_get(&node.id)).flatten()),
        };
        keep.extend(askpass_env(&mut cmd, secret.as_deref())?);
        if let Some(key) = self.host_key {
            cmd.env(ASKPASS_HOST_KEY, key);
        }
        if let Some(report) = &self.report {
            cmd.env(ASKPASS_REPORT, report);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(cmd)
    }

    fn command(
        &self,
        remote: &str,
        key_file: Option<&std::path::Path>,
        keep: &mut Vec<TempKey>,
    ) -> AppResult<Command> {
        let mut cmd = self.base(key_file, keep)?;
        cmd.arg("--").arg(&self.node.host).arg(remote);
        Ok(cmd)
    }

    /// Closes the shared connection, so the next call signs in again with the node's current
    /// settings.
    async fn close(&self) {
        if self.fresh {
            return;
        }
        let mut keep = Vec::new();
        if let Ok(mut cmd) = self.base(None, &mut keep) {
            cmd.args(["-O", "exit", "--", &self.node.host]);
            let _ = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await;
        }
    }

    /// Runs a remote shell snippet and returns its standard output.
    async fn run(&self, remote: &str, input: &str, timeout: Duration) -> AppResult<String> {
        // Written only for this run; a shared connection that is already open never reads it.
        let mut keep = Vec::new();
        let key = match self.node.auth {
            Auth::Key => {
                let key = match self.key {
                    Some(key) => normalize_key(key)?,
                    None => stored_key(self.node).ok_or("请粘贴或选择私钥")?,
                };
                Some(TempKey::new(&key)?)
            }
            _ => None,
        };
        let mut child = self
            .command(remote, key.as_ref().map(|k| k.0.as_path()), &mut keep)?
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
        if output.status.success() {
            return Ok(stdout);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .trim()
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_owned();
        if output.status.code() == Some(255) {
            if let Some(found) = self
                .report
                .as_ref()
                .and_then(|r| std::fs::read_to_string(r).ok())
            {
                return Err(format!("{HOST_KEY_PREFIX}{}", found.trim()));
            }
            if stderr.contains("Host key verification failed")
                || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
            {
                return Err(if stderr.contains("HAS CHANGED") {
                    "主机指纹与 known_hosts 中记录的不一致，可能是重装过系统，也可能被中间人攻击。确认无误后请在终端用 ssh-keygen -R 删除旧记录".into()
                } else {
                    "主机指纹未确认".into()
                });
            }
            if detail.contains("Permission denied") || detail.contains("Too many authentication") {
                return Err(match self.node.auth {
                    Auth::Password => "SSH 认证失败：用户名或密码不正确".into(),
                    Auth::Key => "SSH 认证失败：服务器不接受这把私钥".into(),
                    Auth::Config => format!("SSH 认证失败：{detail}。可改用密码或私钥文件登录"),
                });
            }
            return Err(format!("SSH 连接失败：{detail}"));
        }
        Err(match output.status.code() {
            Some(127) => "远端未安装 cloudmcp".into(),
            _ if !detail.is_empty() => detail,
            _ => format!("远端命令失败（{}）", output.status),
        })
    }
}

/// Error prefix the window recognizes as "show this host key and ask before trusting it".
const HOST_KEY_PREFIX: &str = "HOSTKEY:";
const ASKPASS: &str = "CLOUDMCP_ASKPASS";
const ASKPASS_SECRET: &str = "CLOUDMCP_ASKPASS_SECRET";
const ASKPASS_HOST_KEY: &str = "CLOUDMCP_ASKPASS_HOST_KEY";
const ASKPASS_REPORT: &str = "CLOUDMCP_ASKPASS_REPORT";

/// Whether this process was started by SSH as the askpass helper.
pub fn is_askpass() -> bool {
    std::env::var_os(ASKPASS).is_some() && std::env::var_os("SSH_ASKPASS").is_some()
}

/// The askpass helper: SSH runs this app with a prompt and reads the answer from standard output.
/// It answers a password or passphrase prompt with the node's secret, and an unknown host key
/// prompt with "yes" only when the key is the one the user approved; otherwise it records the
/// fingerprint for the window and declines.
pub fn askpass() -> i32 {
    let prompt = std::env::args().nth(1).unwrap_or_default();
    match askpass_answer(
        &prompt,
        std::env::var(ASKPASS_SECRET)
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .as_deref(),
        std::env::var(ASKPASS_HOST_KEY).ok().as_deref(),
    ) {
        Answer::Reply(text) => {
            println!("{text}");
            0
        }
        Answer::UnknownHost(found) => {
            if let Ok(path) = std::env::var(ASKPASS_REPORT) {
                let _ = std::fs::write(path, found);
            }
            1
        }
        Answer::Decline => 1,
    }
}

#[derive(Debug, PartialEq)]
enum Answer {
    Reply(String),
    UnknownHost(String),
    Decline,
}

fn askpass_answer(prompt: &str, secret: Option<&str>, approved: Option<&str>) -> Answer {
    let lower = prompt.to_lowercase();
    if lower.contains("continue connecting") {
        let fingerprint = prompt
            .split_whitespace()
            .find(|w| w.starts_with("SHA256:"))
            .map(|w| w.trim_end_matches(['.', ',']))
            .unwrap_or("");
        if fingerprint.is_empty() {
            return Answer::Decline;
        }
        if approved == Some(fingerprint) {
            return Answer::Reply("yes".into());
        }
        let kind = prompt
            .lines()
            .find(|l| l.contains("key fingerprint is"))
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("");
        return Answer::UnknownHost(format!("{kind} {fingerprint}").trim().to_owned());
    }
    if lower.contains("password") || lower.contains("passphrase") {
        return secret
            .filter(|s| !s.is_empty())
            .map(|s| Answer::Reply(s.to_owned()))
            .unwrap_or(Answer::Decline);
    }
    Answer::Decline
}

const RPC: &str = "PATH=\"$HOME/.local/bin:$PATH\"; exec cloudmcp rpc";

/// One management call on a node, the remote form of the window's own commands.
async fn rpc(node: &Node, cmd: &str, args: Value) -> AppResult<Value> {
    let line = json!({ "cmd": cmd, "args": args }).to_string();
    let timeout = match cmd {
        "cloudflare_setup" | "proxy_test" => Duration::from_secs(180),
        _ => Duration::from_secs(60),
    };
    let ssh = Ssh {
        node,
        secret: None,
        key: None,
        host_key: None,
        report: None,
        fresh: false,
    };
    let out = ssh.run(RPC, &line, timeout).await?;
    let reply: Value = serde_json::from_str(out.trim())
        .map_err(|_| format!("远端响应无效：{}", crate::store::clipped(out.trim(), 200)))?;
    match reply.get("err").and_then(Value::as_str) {
        Some(e) => Err(e.to_owned()),
        None => Ok(reply.get("ok").cloned().unwrap_or(Value::Null)),
    }
}

/// The saved node a window target refers to, with the window's unsaved edits on top, so a form
/// can test a connection before saving it.
fn resolve(store: &Store, target: &Target) -> AppResult<Node> {
    let mut node = tidy(target.node.clone())?;
    // What the secret file holds comes from the saved node, never the window, and stays usable while
    // the auth kind is unchanged.
    let saved = find(store, &node.id).ok().filter(|s| s.auth == node.auth);
    node.has_secret = saved.as_ref().is_some_and(|s| s.has_secret);
    node.has_key = saved.as_ref().is_some_and(|s| s.has_key);
    node.key_fingerprint = saved.as_ref().and_then(|s| s.key_fingerprint.clone());
    node.key_path = saved.and_then(|s| s.key_path);
    Ok(node)
}

/// The private key a form is working with (just entered, else saved) and its passphrase (just
/// typed, else saved), checked so a bad key or passphrase is named before SSH tries it.
async fn form_key(node: &Node, target: &Target) -> AppResult<(String, bool, String)> {
    let key = match target.key.as_deref().filter(|k| !k.trim().is_empty()) {
        Some(key) => normalize_key(key)?,
        None => stored_key(node).ok_or("请粘贴或选择私钥")?,
    };
    let passphrase = match target.secret.as_deref().filter(|s| !s.is_empty()) {
        Some(typed) => Some(typed.to_owned()),
        None if node.has_secret => secret_get(&node.id),
        None => None,
    };
    let (encrypted, fingerprint) = check_key(&key, passphrase.as_deref()).await?;
    Ok((key, encrypted, fingerprint))
}

/// Saved nodes. Secrets older versions kept in the login keychain move to the secret file here,
/// so macOS asks for them one last time. Nodes from older versions that point at a key file have
/// it read into the secret file, so they no longer depend on the file.
#[tauri::command]
pub async fn node_list(state: State<'_, Arc<Store>>) -> AppResult<Value> {
    let mut nodes = load(&state);
    let accounts: Vec<String> = nodes
        .iter()
        .flat_map(|n| {
            [
                n.has_secret.then(|| n.id.clone()),
                n.has_key.then(|| key_account(&n.id)),
            ]
        })
        .flatten()
        .collect();
    // A keychain prompt blocks until the user answers it.
    let _ = tokio::task::spawn_blocking(move || {
        for account in accounts {
            let _ = secret_get(&account);
        }
    })
    .await;
    let mut changed = false;
    for node in nodes
        .iter_mut()
        .filter(|n| n.auth == Auth::Key && !n.has_key && key_cert(n).is_none())
    {
        // Imported only once it loads with its saved passphrase; otherwise the node keeps using
        // the file.
        let Some(key) = stored_key(node) else {
            continue;
        };
        let passphrase = node.has_secret.then(|| secret_get(&node.id)).flatten();
        let Ok((_, fingerprint)) = check_key(&key, passphrase.as_deref()).await else {
            continue;
        };
        if secret_set(&key_account(&node.id), &key).is_ok() {
            node.has_key = true;
            node.key_fingerprint = Some(fingerprint);
            node.key_path = None;
            changed = true;
        }
    }
    if changed {
        store_nodes(&state, &nodes)?;
    }
    Ok(json!(nodes))
}

#[tauri::command]
pub async fn node_save(state: State<'_, Arc<Store>>, node: Target) -> AppResult<Node> {
    let mut nodes = load(&state);
    let mut saved = resolve(&state, &node)?;
    let existing = nodes
        .iter()
        .position(|n| n.id == saved.id && !saved.id.is_empty());
    if existing.is_none() {
        if nodes.iter().any(|n| label(n) == label(&saved)) {
            return Err("该主机已添加".into());
        }
        saved.id = uuid::Uuid::new_v4().to_string();
    }
    // New credentials are written before the node points at them, and old ones are deleted only
    // after it no longer does, so a failure at any step leaves a node that still signs in.
    let mut stale = Vec::new();
    if saved.auth == Auth::Key {
        let (key, encrypted, fingerprint) = form_key(&saved, &node).await?;
        let passphrase = node.secret.as_deref().filter(|s| !s.is_empty());
        let account = key_account(&saved.id);
        // A new key and its passphrase are written together, so a failure cannot pair one with
        // the other's old value.
        let mut writes = vec![(account.as_str(), key.as_str())];
        if let (Some(passphrase), true) = (passphrase, encrypted) {
            writes.push((saved.id.as_str(), passphrase));
        }
        crate::secrets::global()?.set_many(&writes)?;
        if passphrase.is_some() && encrypted {
            saved.has_secret = true;
        } else if !encrypted {
            stale.push(saved.id.clone());
            saved.has_secret = false;
        }
        saved.has_key = true;
        saved.key_fingerprint = Some(fingerprint);
        saved.key_path = None;
    } else {
        stale.push(key_account(&saved.id));
        saved.has_key = false;
        saved.key_fingerprint = None;
        saved.key_path = None;
    }
    match saved.auth {
        Auth::Key => {}
        Auth::Config => {
            stale.push(saved.id.clone());
            saved.has_secret = false;
        }
        Auth::Password => match node.secret.as_deref() {
            Some(secret) if !secret.is_empty() => {
                secret_set(&saved.id, secret)?;
                saved.has_secret = true;
            }
            _ => {}
        },
    }
    if saved.auth == Auth::Password && !saved.has_secret {
        return Err("请填写密码".into());
    }
    if let Some(index) = existing {
        // Sign in afresh with the new settings.
        Ssh {
            node: &nodes[index],
            secret: None,
            key: None,
            host_key: None,
            report: None,
            fresh: false,
        }
        .close()
        .await;
        nodes[index] = saved.clone();
    } else {
        nodes.push(saved.clone());
    }
    store_nodes(&state, &nodes)?;
    for account in stale {
        secret_delete(&account).map_err(|e| format!("已保存，但旧凭据未能删除：{e}"))?;
    }
    Ok(saved)
}

#[tauri::command]
pub async fn node_remove(state: State<'_, Arc<Store>>, id: String) -> AppResult<()> {
    if let Ok(node) = find(&state, &id) {
        Ssh {
            node: &node,
            secret: None,
            key: None,
            host_key: None,
            report: None,
            fresh: false,
        }
        .close()
        .await;
    }
    secret_delete(&id)?;
    secret_delete(&key_account(&id))?;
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

/// Reads a private key file the user picked, so the form holds the key itself and the node never
/// depends on the file.
#[tauri::command]
pub fn ssh_key_read(path: String) -> AppResult<String> {
    let path = expand(&path);
    let meta = std::fs::metadata(&path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    if !meta.is_file() || meta.len() > 32 * 1024 {
        return Err("这不是私钥文件".into());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| "这不是私钥文件".to_owned())?;
    normalize_key(&text).map_err(|_| "这不是私钥文件（需要私钥，不是 .pub 公钥）".into())
}

const PROBE: &str = "PATH=\"$HOME/.local/bin:$PATH\"; uname -s; uname -m; (cloudmcp version 2>/dev/null || true); (command -v cloudflared >/dev/null && echo cloudflared || true)";

/// Connects to a node (saved or still in the form) and reports its system, architecture and
/// installed CloudMCP version. An unknown host key comes back as an error starting with
/// `HOSTKEY:` and its fingerprint; the window asks the user and calls again with `host_key` set.
#[tauri::command]
pub async fn node_probe(state: State<'_, Arc<Store>>, node: Target) -> AppResult<Value> {
    let resolved = resolve(&state, &node)?;
    let key = match resolved.auth {
        Auth::Key => Some(form_key(&resolved, &node).await?.0),
        _ => None,
    };
    let report = control_dir()?.join(format!("hostkey-{}", uuid::Uuid::new_v4()));
    let ssh = Ssh {
        node: &resolved,
        secret: node.secret.as_deref().filter(|s| !s.is_empty()),
        key: key.as_deref(),
        host_key: node.host_key.as_deref(),
        report: Some(report.clone()),
        fresh: true,
    };
    let out = ssh.run(PROBE, "", Duration::from_secs(30)).await;
    let _ = std::fs::remove_file(&report);
    let out = out?;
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

/// Installs or upgrades CloudMCP (this app's version) and cloudflared, which every node needs for
/// its public address, into `~/.local/bin` on the node, then enables the systemd user service.
/// Whatever is already in place is skipped, so this also just adds a missing cloudflared. Both
/// downloads finish before anything on the node is replaced, and a failure names its reason.
#[tauri::command]
pub async fn node_install(state: State<'_, Arc<Store>>, id: String) -> AppResult<Value> {
    let node = find(&state, &id)?;
    let version = env!("CARGO_PKG_VERSION");
    let script = format!(
        r#"set -e
case "$(uname -s)" in Linux) ;; *) echo "仅支持 Linux 主机" >&2; exit 1;; esac
case "$(uname -m)" in
  x86_64|amd64) a=x86_64; c=amd64;;
  aarch64|arm64) a=aarch64; c=arm64;;
  *) echo "不支持的架构 $(uname -m)" >&2; exit 1;;
esac
bin="$HOME/.local/bin"; mkdir -p "$bin"; t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fetch() {{
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --connect-timeout 20 --retry 3 --retry-delay 3 "$2" -o "$3" 2>"$t/err" && return 0
  elif command -v wget >/dev/null 2>&1; then
    wget -q -T 30 -t 4 -O "$3" "$2" 2>"$t/err" && return 0
  else
    echo "下载 $1 失败：主机上没有 curl 或 wget" >&2; exit 1
  fi
  echo "下载 $1 失败：$(tail -n 1 "$t/err" 2>/dev/null)。请确认主机能访问 GitHub" >&2; exit 1
}}
export PATH="$bin:$PATH"
name="cloudmcp_{version}_linux_$a"
if [ "$(cloudmcp version 2>/dev/null)" != "cloudmcp {version}" ]; then
  fetch "CloudMCP {version}" "{REPO}/releases/download/{version}/$name.tar.gz" "$t/c.tgz"
  tar -xzf "$t/c.tgz" -C "$t"
fi
if ! command -v cloudflared >/dev/null 2>&1; then
  fetch cloudflared "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-$c" "$t/cloudflared"
  chmod 755 "$t/cloudflared"
  "$t/cloudflared" --version >/dev/null 2>&1 || {{ echo "下载的 cloudflared 无法运行" >&2; exit 1; }}
  install -m 755 "$t/cloudflared" "$bin/cloudflared"
fi
if [ -f "$t/$name/cloudmcp" ]; then
  systemctl --user stop cloudmcp >/dev/null 2>&1 || true
  pkill -f "^$bin/cloudmcp( --data-dir [^ ]+)? serve" >/dev/null 2>&1 || true
  install -m 755 "$t/$name/cloudmcp" "$bin/cloudmcp"
  "$bin/cloudmcp" service install --enable >&2 || echo "未能启用 systemd 服务，将按需启动" >&2
fi
"$bin/cloudmcp" version
"#
    );
    let ssh = Ssh {
        node: &node,
        secret: None,
        key: None,
        host_key: None,
        report: None,
        fresh: false,
    };
    let out = ssh.run("sh -s", &script, Duration::from_secs(900)).await?;
    Ok(json!({ "version": out.trim().strip_prefix("cloudmcp ").unwrap_or(out.trim()) }))
}

/// A fresh ed25519 key pair for one node, generated in the app's private /tmp directory and
/// returned as (private, public) text; nothing is left on disk or in `~/.ssh`.
fn new_key() -> AppResult<(String, String)> {
    let path = control_dir()?.join(format!("gen-{}", uuid::Uuid::new_v4()));
    let public_path = path.with_extension("pub");
    let status = std::process::Command::new(KEYGEN)
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "cloudmcp", "-f"])
        .arg(&path)
        .stdin(Stdio::null())
        .status();
    let read = (
        std::fs::read_to_string(&path),
        std::fs::read_to_string(&public_path),
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&public_path);
    match (status, read) {
        (Ok(status), (Ok(private), Ok(public))) if status.success() => {
            Ok((private, public.trim().to_owned()))
        }
        _ => Err("生成密钥失败".into()),
    }
}

/// Generates a key for the node, adds its public half to the node's `authorized_keys` over the
/// current (password) connection, checks that it signs in, then switches the node to it (kept in
/// the secret file) and forgets the password.
#[tauri::command]
pub async fn node_install_key(state: State<'_, Arc<Store>>, id: String) -> AppResult<Node> {
    let node = find(&state, &id)?;
    let (private, public) = new_key()?;
    let public = public.as_str();
    if public.contains(['\n', '\'']) {
        return Err("公钥格式无效".into());
    }
    let script = format!(
        "umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && (grep -qxF '{public}' ~/.ssh/authorized_keys || printf '%s\\n' '{public}' >> ~/.ssh/authorized_keys)"
    );
    let ssh = Ssh {
        node: &node,
        secret: None,
        key: None,
        host_key: None,
        report: None,
        fresh: false,
    };
    ssh.run(&script, "", Duration::from_secs(30)).await?;
    let mut switched = Node {
        auth: Auth::Key,
        key_path: None,
        has_secret: false,
        has_key: false,
        key_fingerprint: None,
        ..node.clone()
    };
    let check = Ssh {
        node: &switched,
        secret: None,
        key: Some(&private),
        host_key: None,
        report: None,
        fresh: true,
    };
    if let Err(error) = check.run("true", "", Duration::from_secs(30)).await {
        return Err(format!(
            "公钥已写入，但用它登录失败（{error}）。服务器可能禁用了公钥登录，已保留密码登录"
        ));
    }
    let (_, fingerprint) = check_key(&normalize_key(&private)?, None).await?;
    secret_set(&key_account(&id), &normalize_key(&private)?)?;
    switched.has_key = true;
    switched.key_fingerprint = Some(fingerprint);
    let mut nodes = load(&state);
    if let Some(slot) = nodes.iter_mut().find(|n| n.id == id) {
        *slot = switched.clone();
    }
    store_nodes(&state, &nodes)?;
    // The shared connection signed in with the password; the next call signs in with the key.
    ssh.close().await;
    secret_delete(&id).map_err(|e| format!("已改为免密登录，但密码未能删除：{e}"))?;
    Ok(switched)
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
    let result = rpc(&node, &command, args.unwrap_or_else(|| json!({}))).await?;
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
                let status = rpc(&node, "cloudflare_status", json!({})).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_PROMPT: &str = "The authenticity of host '10.0.0.5 (10.0.0.5)' can't be established.\nED25519 key fingerprint is SHA256:abcDEF123+/xyz.\nThis key is not known by any other names.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";

    #[test]
    fn askpass_answers_secrets_and_only_approved_host_keys() {
        assert_eq!(
            askpass_answer("root@10.0.0.5's password: ", Some("pw"), None),
            Answer::Reply("pw".into())
        );
        assert_eq!(
            askpass_answer("(root@10.0.0.5) Password: ", Some("pw"), None),
            Answer::Reply("pw".into())
        );
        assert_eq!(
            askpass_answer(
                "Enter passphrase for key '/Users/a/.ssh/id': ",
                Some("pp"),
                None
            ),
            Answer::Reply("pp".into())
        );
        assert_eq!(
            askpass_answer("root@h's password: ", None, None),
            Answer::Decline
        );
        assert_eq!(
            askpass_answer(HOST_PROMPT, Some("pw"), None),
            Answer::UnknownHost("ED25519 SHA256:abcDEF123+/xyz".into())
        );
        assert_eq!(
            askpass_answer(HOST_PROMPT, None, Some("SHA256:other")),
            Answer::UnknownHost("ED25519 SHA256:abcDEF123+/xyz".into())
        );
        assert_eq!(
            askpass_answer(HOST_PROMPT, None, Some("SHA256:abcDEF123+/xyz")),
            Answer::Reply("yes".into())
        );
        assert_eq!(
            askpass_answer("Verification code: ", Some("pw"), None),
            Answer::Decline
        );
    }

    fn node(auth: Auth) -> Node {
        Node {
            id: String::new(),
            name: String::new(),
            host: " 10.0.0.5 ".into(),
            port: Some(2222),
            user: Some(" root ".into()),
            auth,
            key_path: Some("/nonexistent".into()),
            has_secret: true,
            has_key: true,
            key_fingerprint: Some("ED25519 SHA256:x".into()),
        }
    }

    #[test]
    fn tidy_checks_fields_and_names_the_node() {
        let n = tidy(node(Auth::Password)).unwrap();
        assert_eq!(n.host, "10.0.0.5");
        assert_eq!(n.user.as_deref(), Some("root"));
        assert_eq!(n.key_path, None);
        assert!(!n.has_key && n.key_fingerprint.is_none());
        assert_eq!(n.name, "root@10.0.0.5:2222");
        assert!(!tidy(node(Auth::Config)).unwrap().has_secret);
        assert!(tidy(node(Auth::Key)).unwrap().has_key);
        let mut bad = node(Auth::Password);
        bad.host = "-oProxyCommand=x".into();
        assert!(tidy(bad).is_err());
        let mut bad = node(Auth::Password);
        bad.user = Some("a b".into());
        assert!(tidy(bad).is_err());
        let mut bad = node(Auth::Password);
        bad.port = Some(0);
        assert!(tidy(bad).is_err());
    }

    #[test]
    fn keys_are_normalized_and_checked() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\r\nabc\r\n-----END OPENSSH PRIVATE KEY-----";
        assert_eq!(
            normalize_key(&format!("  {key}  ")).unwrap(),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"
        );
        assert!(normalize_key("ssh-ed25519 AAAA user").is_err());
        assert!(normalize_key("-----BEGIN OPENSSH PRIVATE KEY-----\nabc").is_err());
        assert_eq!(
            fingerprint("256 SHA256:QRBz3Io t (ED25519)\n"),
            "ED25519 SHA256:QRBz3Io"
        );
        assert_eq!(
            fingerprint("2048 SHA256:Im sandbox@(none) (RSA)"),
            "RSA SHA256:Im"
        );
    }

    #[tokio::test]
    async fn check_key_reads_keys_and_asks_for_passphrases() {
        let dir = std::env::temp_dir().join(format!("cloudmcp-key-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, pass: &str| {
            let path = dir.join(name);
            let ok = std::process::Command::new(KEYGEN)
                .args(["-q", "-t", "ed25519", "-C", "t", "-N", pass, "-f"])
                .arg(&path)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            std::fs::read_to_string(path).unwrap()
        };
        let plain = make("plain", "");
        let locked = make("locked", "secret-pass");
        let (encrypted, fingerprint) = check_key(&normalize_key(&plain).unwrap(), None)
            .await
            .unwrap();
        assert!(!encrypted && fingerprint.starts_with("ED25519 SHA256:"));
        assert_eq!(
            check_key(&normalize_key(&locked).unwrap(), None)
                .await
                .unwrap_err(),
            "这把私钥有口令，请填写私钥口令"
        );
        let broken = plain.replacen('A', "B", 3);
        assert!(check_key(&normalize_key(&broken).unwrap(), None)
            .await
            .is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_nodes_still_load() {
        let old: Vec<Node> =
            serde_json::from_str(r#"[{"id":"a","name":"box","host":"me@box"}]"#).unwrap();
        assert!(old[0].auth == Auth::Config && old[0].port.is_none() && !old[0].has_secret);
    }
}
