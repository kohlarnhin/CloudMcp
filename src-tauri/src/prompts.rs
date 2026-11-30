//! Instructions a remote agent receives when it connects: one default per local
//! delegation mode (none, codex, pi), each of which the user can replace.
use crate::store::{AppResult, Store};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const MODES: [&str; 3] = ["none", "codex", "pi"];
/// Upper bound for a custom prompt, so a pasted log cannot flood every session.
const MAX_CHARS: usize = 20_000;

const INSTRUCTIONS_DIRECT: &str = concat!(
    "CloudMCP exposes local filesystem tools and persistent background commands to remote agents. ",
    "Codex delegation is turned off on this machine: there is no codex_exec, and you, the calling agent, read, edit, build, test, commit and release directly. ",
    "Start with workspace_list and use the authorized directory NAME as workspace. ",
    "Prefer fs_edit when modifying existing files; read with fs_read line mode to locate the text first, and fs_search to find code. ",
    "command_exec runs with the developer toolchain: Git with the user's config and SSH keys, cargo/rustup, pnpm/npm/yarn/bun, and Xcode command line tools, all inside a sandbox that only writes to authorized directories, toolchain caches and temp directories. ",
    "Start long builds and tests with command_exec and follow them with execution_wait and execution_output instead of polling. ",
    "Verify the diff and the project's checks yourself before committing; commit, push or release only when the user asked for it. ",
    "When switching agents, query execution_list for the directory and inspect execution_get. Reuse request_id when retrying lost responses. ",
    "Public home paths use ~/ as an alias for this machine's home directory. ",
    "Use relative file paths, paginated logs and fs_image to retrieve only needed evidence."
);

const INSTRUCTIONS_PI: &str = concat!(
    "CloudMCP exposes local filesystem tools, persistent background commands and the local Pi coding agent to remote agents. ",
    "Start with workspace_list and use the authorized directory NAME as workspace. ",
    "Delegate implementation work to Pi with pi_exec: give the goal, constraints and acceptance criteria, then follow it with execution_wait. ",
    "Pi uses the user's own models, keys, MCP servers and codemode, and works with full access on this machine. ",
    "Keep decisions with yourself: after each Pi round, inspect the diff with fs_read/fs_search or command_exec (git diff) and run the project's checks. ",
    "If acceptance fails, record needs_work with execution_review and resume the same Pi session_id with a new request_id and the confirmed findings. ",
    "Small edits can be made directly with fs_edit; command_exec runs with the developer toolchain (Git with the user's config, cargo, pnpm/npm, Xcode tools) in a sandbox that writes only to authorized directories, toolchain caches and temp directories. ",
    "Commit, push or release only when the user asked for it. ",
    "When switching agents, query execution_list for the directory and inspect execution_get. Reuse request_id when retrying lost responses. ",
    "Public home paths use ~/ as an alias for this machine's home directory. ",
    "Use relative file paths, paginated logs and fs_image to retrieve only needed evidence."
);

const INSTRUCTIONS_CODEX: &str = concat!(
        "CloudMCP exposes local filesystem tools and persistent background executions to remote agents. ",
        "Start with workspace_list and use the authorized directory NAME as workspace. ",
        "Prefer fs_edit when modifying existing files; read with fs_read line mode to locate the text first. ",
        "Use execution_wait instead of repeatedly calling execution_get while a command or Codex run is in progress. ",
        "When switching agents, query execution_list for the directory and inspect execution_get. ",
        "Resume the exact registered Codex session_id only after the previous execution has stopped. ",
        "Reuse request_id when retrying lost responses. command_exec uses the macOS directory sandbox. ",
        "codex_exec uses local Codex credentials and gives full host access by default. Use delegation=review for read-only review. ",
        "Execution records, session IDs, and local process state are independent of remote connections and account limits. ",
        "For development delivery with codex-delegate, use delegation=implement to leave the changes in the worktree. The calling agent owns decisions, tags, commits, pushes, releases and deployments. ",
        "Independently verify the diff and applicable tests after each round. If acceptance fails, record needs_work with execution_review, then send the confirmed findings to codex_exec with the same session_id and a new request_id. Verify again after rework. ",
        "On acceptance, record completed and perform the authorized scoped Git commit through command_exec. When release is requested and authorized, run the project's release workflow as the caller. Finish after confirming acceptance and the requested commit or release results, or report a concrete blocker. ",
        "For an unknown execution, inspect the process and explicitly confirm it has stopped before starting another round. ",
        "Public home paths use ~/ as an alias for this machine's home directory. ",
        "Use relative file paths, paginated logs and fs_image to retrieve only needed evidence."
    );

pub fn default_for(mode: &str) -> &'static str {
    match mode {
        "pi" => INSTRUCTIONS_PI,
        "codex" => INSTRUCTIONS_CODEX,
        _ => INSTRUCTIONS_DIRECT,
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn custom(store: &Store) -> BTreeMap<String, String> {
    store
        .db
        .lock()
        .unwrap()
        .query_row("SELECT value FROM settings WHERE key='prompts'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// The prompt in effect for a mode: the user's own text, or the built-in default.
pub fn active(store: &Store, mode: &str) -> String {
    custom(store)
        .remove(mode)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| default_for(mode).to_owned())
}

/// Stores a custom prompt for a mode; an empty or missing text restores the default.
pub fn save(store: &Store, mode: &str, text: Option<String>) -> AppResult<()> {
    if !MODES.contains(&mode) {
        return Err("未知的委派方式".into());
    }
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if text.as_ref().is_some_and(|t| t.chars().count() > MAX_CHARS) {
        return Err(format!("提示词不能超过 {MAX_CHARS} 个字符"));
    }
    let mut all = custom(store);
    match text {
        Some(text) if text != default_for(mode) => {
            all.insert(mode.to_owned(), text);
        }
        _ => {
            all.remove(mode);
        }
    }
    store
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('prompts', ?)",
            [serde_json::to_string(&all).map_err(err)?],
        )
        .map_err(err)?;
    Ok(())
}

pub fn overview(store: &Store) -> Value {
    let custom = custom(store);
    let modes: Vec<Value> = MODES
        .iter()
        .map(|mode| {
            json!({
                "mode": mode,
                "default": default_for(mode),
                "custom": custom.get(*mode),
            })
        })
        .collect();
    json!({ "active": store.config().local_agent, "modes": modes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_prompts_follow_the_mode_and_reset_to_default() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        assert_eq!(active(&store, "none"), INSTRUCTIONS_DIRECT);
        save(&store, "none", Some("  只读，不要改文件。 ".into())).unwrap();
        assert_eq!(active(&store, "none"), "只读，不要改文件。");
        assert_eq!(active(&store, "pi"), INSTRUCTIONS_PI);
        save(&store, "none", Some(String::new())).unwrap();
        assert_eq!(active(&store, "none"), INSTRUCTIONS_DIRECT);
        assert!(save(&store, "other", None).is_err());
    }
}
