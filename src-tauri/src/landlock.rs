//! Linux command sandbox. `command_exec` starts `cloudmcp --landlock SPEC -- /bin/sh -c …`; that
//! process restricts itself with Landlock and then executes the shell, so every command and its
//! children can read system and toolchain locations, write only authorized directories, the
//! command's temporary directory and toolchain caches, and never reach CloudMCP's data directory
//! or the user's exclusions. Kernels without Landlock (before 5.13) run the command unrestricted
//! with a warning; `CLOUDMCP_SANDBOX=none` turns the sandbox off for containers and VMs.
use crate::store::{err, AppResult, Store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Default)]
pub struct Spec {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// A share's command: refuse to run unless the sandbox is fully enforced.
    #[serde(default)]
    pub strict: bool,
}

const SYSTEM_READ: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/etc",
    "/opt",
    "/proc",
    "/sys",
    "/run",
    "/snap",
    "/nix",
    "/var/lib",
    "/usr/local",
];
const SYSTEM_WRITE: &[&str] = &["/dev", "/tmp", "/var/tmp", "/dev/shm"];
/// Read-only toolchain locations, relative to the user's home directory.
const HOME_READ: &[&str] = &[
    ".gitconfig",
    ".gitignore_global",
    ".config",
    ".ssh",
    ".nvm",
    ".volta",
    ".npmrc",
    ".yarnrc",
    ".local/bin",
    ".local/lib",
    ".local/share/fnm",
    ".pyenv",
    ".sdkman",
    ".deno",
];
/// Toolchain homes and caches that builds update, relative to the user's home directory.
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
    ".gradle",
    ".m2",
    "go",
];

pub fn disabled() -> bool {
    std::env::var("CLOUDMCP_SANDBOX").is_ok_and(|v| v == "none" || v == "off")
}

/// The paths a command in this store may read and write.
/// `share` limits the workspaces to the ones that share may execute in.
pub fn spec(store: &Store, temp: &Path, share: Option<&[crate::store::Scope]>) -> AppResult<Spec> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let hidden: Vec<PathBuf> = store
        .hidden_dirs()
        .into_iter()
        .map(|d| d.canonicalize().unwrap_or(d))
        .collect();
    let mut spec = Spec {
        strict: share.is_some(),
        ..Spec::default()
    };
    let read = SYSTEM_READ
        .iter()
        .map(PathBuf::from)
        .chain(HOME_READ.iter().map(|r| home.join(r)));
    let write = SYSTEM_WRITE
        .iter()
        .map(PathBuf::from)
        .chain(HOME_WRITE.iter().map(|r| home.join(r)))
        .chain([temp.canonicalize().map_err(err)?])
        .chain(
            match share {
                Some(roots) => roots.to_vec(),
                None => store.scopes()?,
            }
            .into_iter()
            .map(|s| PathBuf::from(s.path)),
        );
    for path in read.filter(|p| p.exists()) {
        carve(&path, &hidden, &mut spec.read);
    }
    for path in write.filter(|p| p.exists()) {
        carve(&path, &hidden, &mut spec.write);
    }
    Ok(spec)
}

/// Adds `root` to `out`, leaving out every hidden directory beneath it: Landlock can only grant,
/// so a root containing a hidden directory is replaced by its other children, recursively.
fn carve(root: &Path, hidden: &[PathBuf], out: &mut Vec<PathBuf>) {
    if hidden.iter().any(|h| h == root) {
        return;
    }
    if !hidden.iter().any(|h| h.starts_with(root)) {
        out.push(root.to_path_buf());
        return;
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                carve(&path, hidden, out);
            } else if !hidden.iter().any(|h| h == &path) {
                out.push(path);
            }
        }
    }
}

/// Entry for `cloudmcp --landlock SPEC -- PROGRAM ARGS…`: restricts this process, then runs the
/// program in its place.
pub fn exec(spec: &str, argv: &[String]) -> AppResult<()> {
    use std::os::unix::process::CommandExt;
    let program = argv.first().ok_or("缺少要执行的程序")?;
    let spec: Spec = serde_json::from_str(spec).map_err(err)?;
    if spec.strict && disabled() {
        return Err("沙箱已关闭，分享的命令不能运行".into());
    }
    if !disabled() {
        restrict(&spec)?;
    }
    Err(format!(
        "无法执行 {program}：{}",
        std::process::Command::new(program).args(&argv[1..]).exec()
    ))
}

fn restrict(spec: &Spec) -> AppResult<()> {
    use landlock::{
        Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
        RulesetStatus, ABI,
    };
    let abi = ABI::V3;
    let all = AccessFs::from_all(abi);
    let read = AccessFs::from_read(abi);
    let file = AccessFs::from_file(abi);
    let mut ruleset = Ruleset::default()
        .handle_access(all)
        .map_err(err)?
        .create()
        .map_err(err)?;
    for (paths, access) in [(&spec.read, read), (&spec.write, all)] {
        for path in paths {
            let Ok(fd) = PathFd::new(path) else { continue };
            let access = if path.is_dir() { access } else { access & file };
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, access))
                .map_err(err)?;
        }
    }
    let status = ruleset.restrict_self().map_err(err)?;
    if spec.strict && status.ruleset != RulesetStatus::FullyEnforced {
        return Err("此内核的 Landlock 无法完整生效，分享的命令不能运行".into());
    }
    if status.ruleset == RulesetStatus::NotEnforced {
        eprintln!("cloudmcp: 此内核不支持 Landlock，命令未受沙箱限制");
    }
    Ok(())
}
