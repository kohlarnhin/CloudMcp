//! Instructions a remote agent receives when it connects: one prompt the user can replace,
//! followed by a part CloudMCP writes from the Agent settings (which local agents are
//! supported, which one is the default, and whether Codex reviews finished work).
use crate::store::{AppResult, Settings, Store};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Upper bound for a custom prompt, so a pasted log cannot flood every session.
const MAX_CHARS: usize = 20_000;

const DEFAULT_PROMPT: &str = concat!(
    "CloudMCP exposes local filesystem tools and persistent background commands to remote agents. ",
    "Start with workspace_list and use the authorized directory NAME as workspace. ",
    "Prefer fs_edit when modifying existing files; read with fs_read line mode to locate the text first, and fs_search to find code. ",
    "command_exec runs with the developer toolchain: Git with the user's config and SSH keys, cargo/rustup, pnpm/npm/yarn/bun, and Xcode command line tools, all inside a sandbox that only writes to authorized directories, toolchain caches and temp directories. ",
    "Start long builds and tests with command_exec and follow them with execution_wait and execution_output instead of polling. ",
    "Verify the diff and the project's checks yourself before committing; commit, push or release only when the user asked for it. ",
    "When switching agents, query execution_list for the directory and inspect execution_get. Reuse request_id when retrying lost responses. ",
    "Public home paths use ~/ as an alias for this machine's home directory. ",
    "Use relative file paths, paginated logs and fs_image to retrieve only needed evidence."
);

const CODEX_SUPPORT: &str = concat!(
    "Codex: the local Codex agent is available through codex_exec, with the user's own Codex credentials and full host access. ",
    "Give it the goal, constraints and acceptance criteria; use delegation=implement to leave changes in the worktree, or delegation=review for a read-only review. ",
    "Follow a run with execution_wait instead of polling execution_get. Resume the exact registered session_id only after the previous execution has stopped; reuse request_id when retrying lost responses. ",
    "After each round, verify the diff and the applicable checks yourself. If acceptance fails, record needs_work with execution_review and send the confirmed findings to the same session_id with a new request_id. ",
    "You keep decisions, commits, tags, pushes and releases. codex_portal shows the local Codex account and quota."
);

const PI_SUPPORT: &str = concat!(
    "Pi: the local Pi agent is available through pi_exec, using the user's own models, keys, MCP servers and codemode, with full access on this machine. ",
    "Give it the goal, constraints and acceptance criteria, then follow it with execution_wait. ",
    "After each round, inspect the diff with fs_read/fs_search or command_exec (git diff) and run the project's checks. If acceptance fails, record needs_work with execution_review and resume the same Pi session_id with a new request_id and the confirmed findings. ",
    "You keep decisions, commits, pushes and releases."
);

const REVIEW_STEP: &str = concat!(
    "Review: the user wants Codex to review finished work. Once the changes are complete (yours or a delegated agent's) and the checks pass, and before any commit, push or release, ",
    "start a new codex_exec run with delegation=review, giving the goal and asking it to review the uncommitted diff for bugs, regressions and missing tests; follow it with execution_wait. ",
    "Fix the findings you confirm, rerun the checks, and say in your report what the review found and what you changed. Skip it for work with no code changes."
);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn read_setting(store: &Store, key: &str) -> Option<String> {
    store
        .db
        .lock()
        .unwrap()
        .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
            r.get::<_, String>(0)
        })
        .ok()
}

/// The user's own prompt, if any. Before 0.2.0 there was one per delegation mode; the one for
/// the mode then in use carries over.
pub fn custom(store: &Store) -> Option<String> {
    if let Some(text) = read_setting(store, "prompt") {
        return Some(text).filter(|t| !t.trim().is_empty());
    }
    let old: BTreeMap<String, String> = read_setting(store, "prompts")
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mode = store.config().local_agent;
    old.get(&mode)
        .or_else(|| old.get("none"))
        .cloned()
        .filter(|t| !t.trim().is_empty())
}

/// The part CloudMCP writes from the Agent settings; empty when no local agent is supported.
pub fn appendix(config: &Settings) -> String {
    let mut parts: Vec<&str> = Vec::new();
    parts.push(match config.local_agent.as_str() {
        "codex" => "Default delegation: Codex. Hand implementation work to codex_exec with delegation=implement, then verify and accept it yourself. Small edits can still be made directly.",
        "pi" => "Default delegation: Pi. Hand implementation work to pi_exec, then verify and accept it yourself. Small edits can still be made directly.",
        _ => "Default delegation: none. Read, edit, build, test, commit and release yourself with the fs_* tools and command_exec.",
    });
    let others: Vec<&str> = config
        .on_request()
        .into_iter()
        .map(|a| if a == "codex" { "Codex" } else { "Pi" })
        .collect();
    if !others.is_empty() {
        parts.push(match others.as_slice() {
            [one] if *one == "Codex" => "Codex is supported but not the default: use it only when the user explicitly asks for Codex.",
            [_] => "Pi is supported but not the default: use it only when the user explicitly asks for Pi.",
            _ => "Codex and Pi are supported but not the default: use one only when the user explicitly asks for it.",
        });
    }
    if config.codex_enabled {
        parts.push(CODEX_SUPPORT);
    }
    if config.pi_enabled {
        parts.push(PI_SUPPORT);
    }
    if config.codex_enabled && config.codex_review {
        parts.push(REVIEW_STEP);
    }
    parts.join("\n\n")
}

/// What a connecting agent receives: the prompt, then the part written from the settings.
pub fn session(store: &Store, config: &Settings) -> String {
    let base = custom(store).unwrap_or_else(|| DEFAULT_PROMPT.to_owned());
    format!("{base}\n\n{}", appendix(config))
}

/// Stores the custom prompt; an empty or missing text restores the default.
pub fn save(store: &Store, text: Option<String>) -> AppResult<()> {
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if text.as_ref().is_some_and(|t| t.chars().count() > MAX_CHARS) {
        return Err(format!("提示词不能超过 {MAX_CHARS} 个字符"));
    }
    let value = text.filter(|t| t != DEFAULT_PROMPT).unwrap_or_default();
    store
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('prompt', ?)",
            [value],
        )
        .map_err(err)?;
    Ok(())
}

pub fn overview(store: &Store) -> Value {
    json!({
        "default": DEFAULT_PROMPT,
        "custom": custom(store),
        "appendix": appendix(&store.config()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_prompt_with_the_settings_written_after_it() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let text = session(&store, &store.config());
        assert!(text.starts_with(DEFAULT_PROMPT));
        assert!(text.contains("Default delegation: none"));
        assert!(!text.contains("codex_exec"));

        save(&store, Some("  只读，不要改文件。 ".into())).unwrap();
        assert_eq!(custom(&store).as_deref(), Some("只读，不要改文件。"));
        let mut settings = store.config();
        settings.codex_enabled = true;
        settings.codex_review = true;
        let text = session(&store, &settings);
        assert!(text.starts_with("只读，不要改文件。"));
        assert!(text.contains("only when the user explicitly asks for Codex"));
        assert!(text.contains("Review:"));
        settings.local_agent = "codex".into();
        assert!(!appendix(&settings).contains("explicitly asks"));

        save(&store, Some(String::new())).unwrap();
        assert!(custom(&store).is_none());
    }

    #[test]
    fn the_prompt_for_the_old_mode_carries_over() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        store
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings VALUES ('prompts', ?)",
                [r#"{"none":"自己做"}"#],
            )
            .unwrap();
        assert_eq!(custom(&store).as_deref(), Some("自己做"));
    }
}
