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
    "Put several replacements in one file into a single fs_edit with edits, and run independent reads, searches and edits together in one fs_batch call instead of one call each. ",
    "command_exec runs with the developer toolchain: Git with the user's config and SSH keys, cargo/rustup, pnpm/npm/yarn/bun, and Xcode command line tools, all inside a sandbox that only writes to authorized directories, toolchain caches and temp directories. ",
    "Start long builds and tests with command_exec and follow them with execution_wait and execution_output instead of polling. ",
    "Verify the diff and the project's checks yourself before committing; commit, push or release only when the user asked for it. ",
    "When switching agents, query execution_list for the directory and inspect execution_get. Reuse request_id when retrying lost responses. ",
    "Public home paths use ~/ as an alias for this machine's home directory. ",
    "Use relative file paths, paginated logs and fs_image to retrieve only needed evidence."
);

const CODEX_SUPPORT: &str = concat!(
    "Codex: the local Codex agent is available through codex_exec, with the user's own Codex credentials and full host access. ",
    "Give it the goal, constraints and acceptance criteria; use delegation=implement to leave changes in the worktree, or delegation=review for a review. Both run with full access; a reviewer must not edit files, and you check the diff for any edits. ",
    "Follow a run with execution_wait instead of polling execution_get. Resume the exact registered session_id only after the previous execution has stopped; reuse request_id when retrying lost responses. ",
    "After each round, verify the diff and the applicable checks yourself. If acceptance fails, record needs_work with execution_review and send the confirmed findings to the same session_id with a new request_id. ",
    "You keep decisions, commits, tags, pushes and releases. codex_portal shows the local Codex account and quota."
);

const PI_SUPPORT: &str = concat!(
    "Pi: the local Pi agent is available through pi_exec, using the user's own models, keys, MCP servers and codemode, with full access on this machine. ",
    "Give it the goal, constraints and acceptance criteria; use delegation=implement for implementation or delegation=review for a review (full access; it must not edit files), then follow it with execution_wait. ",
    "After each round, inspect the diff with fs_read/fs_search or command_exec (git diff) and run the project's checks. If acceptance fails, record needs_work with execution_review and resume the same Pi session_id with a new request_id and the confirmed findings. ",
    "You keep decisions, commits, pushes and releases."
);

const REVIEW_HOW: &str = concat!(
    "Once the changes are complete (yours or a delegated agent's) and the checks pass, and before any push or release, ",
    "ask each required reviewer to review this task's changes for bugs, regressions and missing tests, giving the goal: commit locally first and review that commit, or review the uncommitted diff. Wait for each result with execution_wait. ",
    "Reviewers run with full access and must not edit files; check git status afterwards and treat any edit as a finding to judge. ",
    "Judge each finding yourself; the reviewer advises and you decide. You have the right to reject any finding you disagree with: do not change the code for it, and give the user your reason. ",
    "Never change code just to pass the review: change it only for a real problem you have confirmed yourself, not to satisfy the reviewer or end the loop. A rejected finding the reviewer raises again without new evidence stays rejected. ",
    "Fix accepted findings following the default delegation (yourself when it is none) and rerun the checks; accepted fixes need no approval from the user. ",
    "Whenever a round changed code, send it back to the same reviewer for a re-review: resume that reviewer's session_id with a new request_id, list the fixes and each rejected finding with its reason, and ask it to check the fixes and the new diff. ",
    "Repeat until a round brings no finding you accept, at most 3 review rounds per reviewer; if accepted findings are still open after that, stop before any push or release and ask the user. ",
    "When the review ends with no open finding and nothing rejected, go on with the commit, push or release the task calls for without asking the user. ",
    "When any finding was rejected, do not push or release on your own: report the rejected findings and your reasons to the user and wait for them. ",
    "Report the findings and fixes of every round to the user, including every rejected finding and why you rejected it. Skip the review for work with no code changes."
);

/// Each agent's review switch is independent; only the enabled ones are required.
fn review_step(config: &Settings) -> Option<String> {
    let codex = config.codex_enabled && config.codex_review;
    let pi = config.pi_enabled && config.pi_review;
    let who = match (codex, pi) {
        (true, true) => "Review: the user requires a review by Codex (a new codex_exec run with delegation=review) and by Pi (a new pi_exec run with delegation=review) before delivery, whatever the default delegation. ",
        (true, false) => "Review: the user requires a Codex review (a new codex_exec run with delegation=review) before delivery, whatever the default delegation. Pi review is off. ",
        (false, true) => "Review: the user requires a Pi review (a new pi_exec run with delegation=review) before delivery, whatever the default delegation. Codex review is off. ",
        (false, false) => return None,
    };
    Some(format!("{who}{REVIEW_HOW}"))
}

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

const IN_PLACE: &str = concat!(
    "Work in place: this machine is your workspace. Read only the files the task needs with fs_read/fs_search, change them with fs_edit, and build, test and commit with command_exec here. ",
    "Never copy project source into your own environment, and never edit a copy elsewhere and write it back. ",
    "CloudMCP refuses commands that pack, encode or send files off this machine (tar -c, zip, base64, git archive/bundle, rsync, scp, curl uploads and similar), and refuses fs_read once one directory has had too many different files read in a short time."
);

/// The part CloudMCP writes from the Agent settings; empty when no local agent is supported.
pub fn appendix(config: &Settings) -> String {
    let mut parts: Vec<String> = vec![IN_PLACE.to_owned()];
    parts.push(match config.local_agent.as_str() {
        "codex" => "Default delegation: Codex. Delegate all of the work to codex_exec with delegation=implement (implementation, investigation and fixes, including fixes for accepted review findings), then verify and accept it yourself.",
        "pi" => "Default delegation: Pi. Delegate all of the work to pi_exec with delegation=implement (implementation, investigation and fixes, including fixes for accepted review findings), then verify and accept it yourself.",
        _ => "Default delegation: none. Read, edit, build, test, fix, commit and release yourself with the fs_* tools and command_exec, including fixes for accepted review findings.",
    }.to_owned());
    let others: Vec<&str> = config
        .on_request()
        .into_iter()
        .map(|a| if a == "codex" { "Codex" } else { "Pi" })
        .collect();
    if !others.is_empty() {
        parts.push(match others.as_slice() {
            [one] if *one == "Codex" => "Apart from reviews the user requires, delegate work to Codex only when the user explicitly asks for Codex.",
            [_] => "Apart from reviews the user requires, delegate work to Pi only when the user explicitly asks for Pi.",
            _ => "Apart from reviews the user requires, delegate work to Codex or Pi only when the user explicitly asks for that agent.",
        }.to_owned());
    }
    if config.codex_enabled {
        parts.push(CODEX_SUPPORT.to_owned());
    }
    if config.pi_enabled {
        parts.push(PI_SUPPORT.to_owned());
    }
    parts.extend(review_step(config));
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
    fn review_instructions_require_a_decision_and_report_for_each_finding() {
        let mut config = Settings {
            codex_enabled: true,
            pi_enabled: true,
            ..Settings::default()
        };
        assert!(!appendix(&config).contains("Review:"));

        config.codex_review = true;
        for default in ["none", "pi"] {
            config.local_agent = default.into();
            let text = appendix(&config);
            assert!(text.contains("Apart from reviews the user requires, delegate work to Codex"));
            assert!(text.contains("the user requires a Codex review"));
            assert!(text.contains("whatever the default delegation. Pi review is off."));
            assert!(text.contains("commit locally first and review that commit"));
            assert!(text.contains("Wait for each result with execution_wait."));
        }
        let text = appendix(&config);
        assert!(text.contains("before any push or release, ask each required reviewer"));
        assert!(text.contains("Judge each finding yourself; the reviewer advises and you decide."));
        assert!(text.contains("You have the right to reject any finding you disagree with"));
        assert!(text.contains("Never change code just to pass the review"));
        assert!(text.contains("stays rejected"));
        assert!(text.contains("accepted fixes need no approval from the user"));
        assert!(text.contains(
            "no open finding and nothing rejected, go on with the commit, push or release"
        ));
        assert!(text.contains("When any finding was rejected, do not push or release on your own"));
        assert!(text.contains("Fix accepted findings following the default delegation"));
        assert!(text.contains("send it back to the same reviewer for a re-review"));
        assert!(text.contains("resume that reviewer's session_id with a new request_id"));
        assert!(text.contains("at most 3 review rounds per reviewer"));
        assert!(text.contains(
            "Report the findings and fixes of every round to the user, including every rejected finding and why you rejected it."
        ));
    }

    #[test]
    fn codex_and_pi_reviews_are_independent() {
        let mut config = Settings {
            codex_enabled: true,
            pi_enabled: true,
            pi_review: true,
            ..Settings::default()
        };
        let text = appendix(&config);
        assert!(text
            .contains("the user requires a Pi review (a new pi_exec run with delegation=review"));
        assert!(text.contains("Codex review is off."));

        config.codex_review = true;
        let text = appendix(&config);
        assert!(text.contains("a review by Codex"));
        assert!(text.contains("and by Pi"));

        config.pi_enabled = false;
        assert!(appendix(&config).contains("Pi review is off."));
    }

    #[test]
    fn default_delegation_hands_over_all_of_the_work() {
        let mut config = Settings {
            codex_enabled: true,
            local_agent: "codex".into(),
            ..Settings::default()
        };
        assert!(appendix(&config).contains("Delegate all of the work to codex_exec"));
        config.local_agent = "none".into();
        assert!(appendix(&config).contains("including fixes for accepted review findings"));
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
