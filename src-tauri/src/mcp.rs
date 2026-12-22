use crate::{
    executions, files, portal, privacy,
    shares::{Access, Level},
    store::{AppResult, Store},
};
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock as Content, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router, ServerHandler,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Gateway tools for forwarded local MCP servers; offered while at least one is enabled.
const PROXY_TOOLS: [&str; 3] = ["proxy_list", "proxy_tools", "proxy_call"];

/// Skill tools; offered while at least one skill is enabled.
const SKILL_TOOLS: [&str; 2] = ["skill_list", "skill_read"];

/// Tools that only exist while Codex delegation is enabled in the local settings.
const CODEX_TOOLS: [&str; 2] = ["codex_exec", "codex_portal"];

#[derive(Clone)]
pub struct Gateway {
    store: Arc<Store>,
    /// Names of the enabled forwarded MCP servers when this session started.
    proxied: Vec<String>,
    /// Enabled skills when this session started.
    skills: Vec<crate::skills::Skill>,
    /// The prompt plus the part written from the Agent settings.
    instructions: String,
    /// The owner token or the share this request came with.
    access: Access,
    tool_router: ToolRouter<Self>,
}
/// Tools a share never gets: they act outside the granted directories, or run commands, which
/// shares may not do for now. A share only lists, reads, searches and (with write) edits files.
const OWNER_ONLY_TOOLS: [&str; 15] = [
    "codex_exec",
    "pi_exec",
    "command_exec",
    "execution_list",
    "execution_get",
    "execution_wait",
    "execution_output",
    "execution_cancel",
    "execution_review",
    "proxy_list",
    "proxy_tools",
    "proxy_call",
    "skill_list",
    "skill_read",
    "codex_portal",
];
impl Gateway {
    /// A gateway for the owner token.
    #[cfg(test)]
    pub fn new(store: Arc<Store>) -> Self {
        Self::with_access(store, Access::Owner)
    }
    pub fn with_access(store: Arc<Store>, access: Access) -> Self {
        // 每个新会话用同一份 Agent 设置生成工具描述和提示词。
        let config = store.config();
        let codex_enabled = config.codex_enabled;
        let pi_enabled = config.pi_enabled;
        let mut tool_router = Self::tool_router();
        if !pi_enabled {
            tool_router.remove_route("pi_exec");
        }
        let proxied: Vec<String> = crate::proxy::enabled(&store)
            .into_iter()
            .map(|s| s.name)
            .collect();
        if proxied.is_empty() {
            for name in PROXY_TOOLS {
                tool_router.remove_route(name);
            }
        }
        let skills = crate::skills::enabled(&store);
        if skills.is_empty() {
            for name in SKILL_TOOLS {
                tool_router.remove_route(name);
            }
        }
        let instructions = crate::prompts::session(&store, &config);
        if !codex_enabled {
            for name in CODEX_TOOLS {
                tool_router.remove_route(name);
            }
        }
        // mcpcall 等客户端收不到初始化提示，默认委派和审查要求也写进工具描述。
        let mut append = |name: &str, note: &str| {
            if let Some(description) = tool_router
                .map
                .get_mut(name)
                .and_then(|route| route.attr.description.as_mut())
            {
                description.to_mut().push_str(note);
            }
        };
        let default_note = match config.local_agent.as_str() {
            "codex" => DEFAULT_CODEX_NOTE,
            "pi" => DEFAULT_PI_NOTE,
            _ => DEFAULT_NONE_NOTE,
        };
        // 默认 Agent 自己的工具也写明默认委派，只启用一个 Agent 时同样可见。
        append("codex_exec", default_note);
        append("pi_exec", default_note);
        if config.local_agent != "codex" {
            append("codex_exec", CODEX_ON_REQUEST_NOTE);
        }
        if config.local_agent != "pi" {
            append("pi_exec", PI_ON_REQUEST_NOTE);
        }
        if config.codex_review {
            append("codex_exec", REVIEW_NOTE);
        }
        if config.pi_review {
            append("pi_exec", REVIEW_NOTE);
        }
        if config.local_agent != "codex" {
            if let Some(route) = tool_router.map.get_mut("command_exec") {
                route.attr.description = Some(COMMAND_EXEC_DIRECT.into());
            }
        }
        let (mut proxied, mut skills, mut instructions) = (proxied, skills, instructions);
        if let Some(share) = access.share() {
            for name in OWNER_ONLY_TOOLS {
                tool_router.remove_route(name);
            }
            if let Some(route) = tool_router.map.get_mut("workspace_list") {
                route.attr.description = Some(SHARE_WORKSPACE_LIST.into());
            }
            proxied.clear();
            skills.clear();
            // The owner's own prompt and delegation settings stay private to the owner token.
            instructions = format!(
                "CloudMCP gives this connection, the share \"{}\", access to some directories on another person's machine. Start with workspace_list: use a workspace's NAME as workspace, and each entry lists its permissions (read; write, create and rename; delete and git only where listed). Read with fs_read line mode, find code with fs_search, and change existing files with fs_edit. This connection cannot run commands. Calls beyond a workspace's permissions are refused.",
                share.name
            );
        }
        Self {
            store,
            proxied,
            skills,
            instructions,
            access,
            tool_router,
        }
    }
    /// Refuses a share's deletion, or change to anything in a Git directory, unless its grant
    /// for this directory allows risky operations. `workspace` is already checked.
    fn deny_risky(
        &self,
        action: &str,
        workspace: &str,
        paths: &[Option<&str>],
        deleting: bool,
    ) -> Option<CallToolResult> {
        let share = self.access.share()?;
        // Judge by the share as it is now, not as it was when the request began.
        let allowed = crate::shares::get(&self.store, &share.id)
            .is_ok_and(|now| now.token == share.token && now.risky(workspace));
        if allowed {
            return None;
        }
        if deleting {
            let target = paths.first().copied().flatten().unwrap_or(workspace);
            return Some(self.result(action, target, Err(crate::shares::DELETE_DENIED.into())));
        }
        let base = match self.store.scope(workspace) {
            Ok(scope) => std::path::PathBuf::from(scope.path),
            Err(e) => return Some(self.result(action, workspace, Err(e))),
        };
        paths
            .iter()
            .flatten()
            .find(|p| crate::shares::touches_git(&base, p))
            .map(|p| self.result(action, p, Err(crate::shares::GIT_DENIED.into())))
    }
    /// Refuses a call the caller's access does not cover; the owner may do anything.
    /// For a share, also replaces the workspace name with the directory's ID, so the operation
    /// acts on exactly the directory that was checked even if names or disk mode change meanwhile.
    fn deny(&self, action: &str, workspace: &mut String, need: Level) -> Option<CallToolResult> {
        match self.access.check(&self.store, workspace, need) {
            Ok(scope) => {
                if self.access.share().is_some() {
                    *workspace = scope.id;
                }
                None
            }
            Err(e) => Some(self.result(action, workspace, Err(e))),
        }
    }
    /// A share revoked while its request was on the way must not keep the execution it started.
    fn launched(&self, result: AppResult<Value>) -> AppResult<Value> {
        if self.access.current(&self.store) {
            return result;
        }
        // Stop only the run this request started: a run from a new token must keep going.
        if let Some(run) = result
            .as_ref()
            .ok()
            .filter(|v| v["reused_request"] == false)
            .and_then(|v| v["run_id"].as_str())
        {
            let _ = executions::stop_run(&self.store, run, "分享已停用或令牌已更新");
        }
        Err("分享已停用或令牌已更新".into())
    }
    /// Refuses a run the caller cannot see: a share sees only the executions it started.
    fn deny_run(
        &self,
        action: &str,
        workspace: &mut String,
        run_id: &str,
        need: Level,
    ) -> Option<CallToolResult> {
        self.deny(action, workspace, need).or_else(|| {
            executions::owned_by(
                &self.store,
                run_id,
                self.access.share().map(|s| s.id.as_str()),
            )
            .err()
            .map(|e| self.result(action, run_id, Err(e)))
        })
    }
    fn result(&self, action: &str, target: &str, result: AppResult<Value>) -> CallToolResult {
        match self.access.share() {
            Some(share) => self.store.audit(
                action,
                &format!("[分享 {}] {target}", share.name),
                result.is_ok(),
            ),
            None => self.store.audit(action, target, result.is_ok()),
        }
        match result {
            Ok(v) => CallToolResult::structured(privacy::value(v)),
            Err(e) => CallToolResult::error(vec![Content::text(privacy::text(&e))]),
        }
    }
}
#[derive(Deserialize, schemars::JsonSchema)]
struct FileArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    #[serde(default = "dot")]
    path: String,
    offset: Option<u64>,
    /// Accepted for compatibility; fs_list and fs_image ignore it.
    #[allow(dead_code)]
    max_bytes: Option<usize>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct ReadArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    #[serde(default = "dot")]
    path: String,
    /// Byte mode: byte offset to start from. Cannot be combined with line.
    offset: Option<u64>,
    /// Byte mode: bytes to read, at most 32768 (default 12000).
    max_bytes: Option<usize>,
    /// Line mode: first line to read, starting at 1. Returns numbered lines.
    line: Option<u64>,
    /// Line mode: number of lines to read, default 400, at most 2000.
    limit: Option<usize>,
}
fn dot() -> String {
    ".".into()
}
#[derive(Deserialize, schemars::JsonSchema)]
struct WriteArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    path: String,
    content: String,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct EditArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    path: String,
    /// One replacement: the exact text to replace. Omit when edits is set.
    old_string: Option<String>,
    /// One replacement: the text to put in its place. Omit when edits is set.
    new_string: Option<String>,
    replace_all: Option<bool>,
    /// Several replacements in this file, applied in order; the file is written once, only
    /// when every one matches. Use instead of old_string/new_string.
    edits: Option<Vec<EditItem>>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct EditItem {
    old_string: String,
    new_string: String,
    replace_all: Option<bool>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct BatchCall {
    /// fs_read, fs_list, fs_search, fs_write, fs_edit or fs_mutate.
    tool: String,
    /// The tool's own arguments, exactly as it takes them on its own.
    #[serde(default)]
    arguments: serde_json::Map<String, Value>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct BatchArgs {
    /// Up to 20 calls, in order.
    calls: Vec<BatchCall>,
}
/// Most calls one fs_batch may carry.
const MAX_BATCH: usize = 20;
/// Batched tools that only read; consecutive ones run at the same time.
const BATCH_READS: [&str; 3] = ["fs_read", "fs_list", "fs_search"];
/// Batched tools that change files; each runs alone, in its listed position.
const BATCH_WRITES: [&str; 3] = ["fs_write", "fs_edit", "fs_mutate"];
#[derive(Deserialize, schemars::JsonSchema)]
struct MutateArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    action: String,
    path: String,
    destination: Option<String>,
    recursive: Option<bool>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct SkillReadArgs {
    /// Skill name from skill_list.
    name: String,
    /// File inside the skill folder, relative to it. Defaults to SKILL.md.
    path: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct ProxyToolsArgs {
    /// Server name from proxy_list.
    server: String,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct ProxyCallArgs {
    /// Server name from proxy_list.
    server: String,
    /// Tool name from proxy_tools.
    tool: String,
    /// Arguments matching the tool's input schema.
    #[serde(default)]
    arguments: Option<serde_json::Map<String, Value>>,
}
#[derive(Deserialize, schemars::JsonSchema)]
struct SearchArgs {
    #[serde(alias = "scope_id")]
    workspace: String,
    #[serde(default = "dot")]
    path: String,
    query: String,
}
const SHARE_WORKSPACE_LIST: &str = "List the directories this share may use, each with its permissions: read; write, create and rename; delete and git (changing .git directories) only where listed. Use a directory's name as workspace for the file tools. This connection cannot run commands.";
const COMMAND_EXEC_DIRECT: &str = "Start a durably recorded shell command in an authorized directory, identified by workspace name. Codex is not the default delegate, so this is the build and delivery tool: the macOS sandbox keeps writes to authorized directories, toolchain caches and temp directories, while HOME is the user's real home with Git/SSH config, Rust (cargo, rustup), Node (pnpm, npm, yarn, bun) and Xcode command line tools available. Execution timeout defaults to the local setting (1 hour), up to 86400 seconds. wait_seconds only controls this response (0–50 seconds); a running process continues independently of HTTP and remote-agent disconnection; use execution_wait for long builds and tests. Reuse request_id on retries. Returns run_id, status and bounded output.";

const DEFAULT_NONE_NOTE: &str = " Default delegation is none: do all of the work yourself with the file and command tools, including fixes for accepted review findings.";
const DEFAULT_PI_NOTE: &str = " Default delegation is Pi: delegate all of the work to pi_exec with delegation=implement, including fixes for accepted review findings.";
const DEFAULT_CODEX_NOTE: &str = " Default delegation is Codex: delegate all of the work to codex_exec with delegation=implement, including fixes for accepted review findings.";
const CODEX_ON_REQUEST_NOTE: &str =
    " Apart from a required review, use codex_exec only when the user explicitly asks for Codex.";
const PI_ON_REQUEST_NOTE: &str =
    " Apart from a required review, use pi_exec only when the user explicitly asks for Pi.";

const REVIEW_NOTE: &str = concat!(
    " Review required: after code changes pass checks, start a new run here with delegation=review to review this task's changes (a local commit or the uncommitted diff). ",
    "Use execution_wait for the review result before any push or release. ",
    "Judge each finding yourself, fix accepted findings following the default delegation (yourself when it is none), rerun the checks, and report every rejected finding and its reason to the user."
);

#[tool_router]
impl Gateway {
    #[tool(
        description = "Start a durably recorded shell command in an authorized directory, identified by workspace name. Uses the macOS system sandbox with the developer toolchain: HOME is the user's real home with Git/SSH config and keychain credentials, cargo, pnpm/npm and Xcode command line tools, while writes stay limited to authorized directories, toolchain caches and temp directories; use it for builds, tests, commits and pushes. Execution timeout defaults to the local setting (1 hour), up to 86400 seconds. wait_seconds only controls this response (0–50 seconds); a running process continues independently of HTTP and remote-agent disconnection. Reuse request_id on retries. Returns run_id, status and bounded output. Query execution_list/get/output to take over from another agent. Use codex_exec for persistent full-access Codex sessions."
    )]
    async fn command_exec(
        &self,
        Parameters(mut p): Parameters<executions::CommandArgs>,
    ) -> CallToolResult {
        let id = p.workspace.clone();
        if let Some(denied) = self.deny("command.exec", &mut p.workspace, Level::Execute) {
            return denied;
        }
        // 源码只在本机原地处理：拒绝打包、编码或外传文件的命令。
        if let Err(e) = crate::guard::check_command(&p.command) {
            return self.result("command.exec", &id, Err(e));
        }
        self.result(
            "command.exec",
            &id,
            self.launched(executions::command(self.store.clone(), p, self.access.share_id()).await),
        )
    }
    #[tool(
        description = "Start or resume local Codex from an authorized workspace name. Codex has full host access by default. When enabled, --remote uses a compatible local app-server daemon for live quota monitoring in Codex Portal and the daemon launcher's macOS permissions. CloudMCP prepares the workspace and permissions on the daemon before executing and falls back to local execution if remote startup fails. Set delegation to implement for a delegated implementation or review for read-only analysis and review. Omit session_id for a new session or use a registered ID from execution_list/get to resume. A resumed run inherits its prior role when delegation is omitted. CloudMCP saves the exact session_id from thread.started. One active Codex execution per directory/session. Fetch execution_get before acceptance for the result, execution_mode and any fallback_reason. Reuse request_id for retries of the same operation."
    )]
    async fn codex_exec(
        &self,
        Parameters(mut p): Parameters<executions::CodexArgs>,
    ) -> CallToolResult {
        let workspace = p.workspace.clone();
        if let Some(denied) = self.deny("codex.exec", &mut p.workspace, Level::Execute) {
            return denied;
        }
        self.result(
            "codex.exec",
            &workspace,
            self.launched(executions::codex(self.store.clone(), p, self.access.share_id()).await),
        )
    }
    #[tool(
        description = "Start or resume the local Pi coding agent (pi.dev) in an authorized workspace. Pi runs with the user's own Pi configuration: models, API keys, settings, MCP servers and codemode from ~/.pi, and its read/write/edit/bash tools have full access to this machine. Omit session_id for a new session; CloudMCP assigns the session ID and returns it immediately. To continue, pass a registered session_id from execution_list/get with a new request_id once the previous run has stopped. One active Pi execution per directory/session. Follow with execution_wait; the summary holds Pi's final answer. Verify the diff and checks yourself before acceptance, then record it with execution_review. Reuse request_id for retries of the same operation. Set delegation to implement for delegated work or review for a review; a reviewer must not edit files."
    )]
    async fn pi_exec(&self, Parameters(mut p): Parameters<executions::PiArgs>) -> CallToolResult {
        let workspace = p.workspace.clone();
        if let Some(denied) = self.deny("pi.exec", &mut p.workspace, Level::Execute) {
            return denied;
        }
        self.result(
            "pi.exec",
            &workspace,
            self.launched(executions::pi(self.store.clone(), p, self.access.share_id()).await),
        )
    }
    #[tool(
        description = "List the skills the user installed in CloudMCP with their descriptions and the extra files each one ships. Call skill_read before doing work a skill describes.",
        annotations(read_only_hint = true)
    )]
    fn skill_list(&self) -> CallToolResult {
        let result = crate::skills::list(&self.store).map(|skills| {
            json!(skills
                .into_iter()
                .filter(|s| s.enabled)
                .map(|s| json!({ "name": s.name, "description": s.description, "files": s.files }))
                .collect::<Vec<_>>())
        });
        self.result("skill.list", "", result)
    }
    #[tool(
        description = "Read a skill's SKILL.md (default) or another file in the skill folder by relative path, at most 64 KiB. SKILL.md results also list the folder's files.",
        annotations(read_only_hint = true)
    )]
    fn skill_read(&self, Parameters(p): Parameters<SkillReadArgs>) -> CallToolResult {
        let result = crate::skills::read(&self.store, &p.name, p.path.as_deref(), true);
        self.result("skill.read", &p.name, result)
    }
    #[tool(
        description = "List the local MCP servers this machine forwards through CloudMCP (stdio processes and localhost endpoints a remote agent cannot reach directly), with their descriptions and connection state.",
        annotations(read_only_hint = true)
    )]
    fn proxy_list(&self) -> CallToolResult {
        self.result("proxy.list", "", crate::proxy::overview(&self.store))
    }
    #[tool(
        description = "Connect to a forwarded local MCP server if needed and list its tools with descriptions and input schemas. Call this before proxy_call.",
        annotations(read_only_hint = true)
    )]
    async fn proxy_tools(&self, Parameters(p): Parameters<ProxyToolsArgs>) -> CallToolResult {
        let result = crate::proxy::tools(&self.store, &p.server).await;
        self.result("proxy.tools", &p.server, result)
    }
    #[tool(
        description = "Call a tool on a forwarded local MCP server and return its result unchanged (text, images, structured content and isError). Calls run with the user's full permissions and time out after 10 minutes."
    )]
    async fn proxy_call(&self, Parameters(p): Parameters<ProxyCallArgs>) -> CallToolResult {
        let target = format!("{}/{}", p.server, p.tool);
        match crate::proxy::call(&self.store, &p.server, &p.tool, p.arguments).await {
            Ok(result) => {
                self.store
                    .audit("proxy.call", &target, result.is_error != Some(true));
                result
            }
            Err(e) => self.result("proxy.call", &target, Err(e)),
        }
    }
    #[tool(
        description = "Query local Codex Portal quota with action=status or request a smart account switch with action=switch. Portal applies its own rule and chooses the usable account whose short-cycle window expires earliest. When the current account is still usable, Portal usually keeps it active (switched=false). When allExhausted=true, wait until earliestRecoveryAt before calling switch again. If Portal reports ‘正在执行或等待重试’, a switch is already running or pending retry. Wait before trying again."
    )]
    async fn codex_portal(&self, Parameters(p): Parameters<portal::Args>) -> CallToolResult {
        let action = p.action;
        self.result("codex.portal", action.as_str(), portal::call(action).await)
    }
    #[tool(
        description = "List persistent executions for an authorized directory NAME, newest first, with pagination. Start here when switching remote agents: find run_id, session_id, execution status, acceptance criteria and verification. A remote-agent quota failure does not imply local Codex stopped. Running executions should be observed; completed executions should be checked before resuming. Unknown means the local runner needs inspection, not a confirmed quota failure.",
        annotations(read_only_hint = true)
    )]
    fn execution_list(
        &self,
        Parameters(mut p): Parameters<executions::ListArgs>,
    ) -> CallToolResult {
        let workspace = p.workspace.clone();
        if let Some(denied) = self.deny("execution.list", &mut p.workspace, Level::Execute) {
            return denied;
        }
        let share = self.access.share_id();
        self.result(
            "execution.list",
            &workspace,
            executions::list(&self.store, p, share.as_deref()),
        )
    }
    #[tool(
        description = "Read one execution's current status, explicit Codex session_id, original request, acceptance criteria, verification, final summary and bounded output tails. The original prompt and logs can be read in pages through execution_output. Never infer business completion from a zero exit code alone.",
        annotations(read_only_hint = true)
    )]
    fn execution_get(&self, Parameters(mut p): Parameters<executions::RunArgs>) -> CallToolResult {
        let id = p.run_id.clone();
        if let Some(denied) = self.deny_run("execution.get", &mut p.workspace, &id, Level::Execute)
        {
            return denied;
        }
        self.result("execution.get", &id, executions::get(&self.store, p))
    }
    #[tool(
        description = "Read a bounded byte-offset page of locally persisted stdout, stderr, prompt, acceptance_criteria, summary, or runner startup diagnostics (worker). At most 32 KiB per call; stdout/stderr logs retain their first 16 MiB, while execution_get supplies current bounded tails. Paths are normalized to ~/ on return. Use fs_image with evidence_paths to fetch screenshots only when needed.",
        annotations(read_only_hint = true)
    )]
    fn execution_output(
        &self,
        Parameters(mut p): Parameters<executions::OutputArgs>,
    ) -> CallToolResult {
        let id = p.run_id.clone();
        if let Some(denied) =
            self.deny_run("execution.output", &mut p.workspace, &id, Level::Execute)
        {
            return denied;
        }
        self.result("execution.output", &id, executions::output(&self.store, p))
    }
    #[tool(
        description = "Wait for a recorded execution to stop running, up to timeout_seconds (default 30, max 50; 0 checks once). Returns as soon as the status leaves starting/running, with the same fields as execution_get plus finished and waited_seconds. timeout_seconds is the polling budget: no new status check starts after it, though the last check may finish slightly later. finished is true only for a confirmed end state; an unknown status also returns at once with finished false, so inspect the processes before acceptance. Use it instead of polling execution_get for long commands and Codex runs; call again while the status is still running.",
        annotations(read_only_hint = true)
    )]
    async fn execution_wait(
        &self,
        Parameters(mut p): Parameters<executions::WaitArgs>,
    ) -> CallToolResult {
        let id = p.run_id.clone();
        if let Some(denied) = self.deny_run("execution.wait", &mut p.workspace, &id, Level::Execute)
        {
            return denied;
        }
        let mut workspace = p.workspace.clone();
        let result = executions::wait(self.store.clone(), p).await;
        // The wait can last most of a minute; a share revoked meanwhile gets no result.
        if let Some(denied) = self.deny("execution.wait", &mut workspace, Level::Execute) {
            return denied;
        }
        self.result("execution.wait", &id, result)
    }
    #[tool(
        description = "Request cancellation of a recorded local execution. The local worker stops its process group and persists the outcome. File changes are retained. Unknown executions still require inspection before they can be resumed or marked verified."
    )]
    fn execution_cancel(
        &self,
        Parameters(mut p): Parameters<executions::RunArgs>,
    ) -> CallToolResult {
        let id = p.run_id.clone();
        if let Some(denied) =
            self.deny_run("execution.cancel", &mut p.workspace, &id, Level::Execute)
        {
            return denied;
        }
        self.result("execution.cancel", &id, executions::cancel(&self.store, p))
    }
    #[tool(
        description = "Record acceptance separately from execution state: unverified, completed, or needs_work, with an inspection note and optional relative evidence_paths. Running executions cannot be marked complete. To resolve an unknown execution, inspect processes, logs and changes first, then explicitly set confirm_stopped=true; recorded processes must have stopped. Do not label an unknown disconnect as quota exhaustion without evidence."
    )]
    fn execution_review(
        &self,
        Parameters(mut p): Parameters<executions::ReviewArgs>,
    ) -> CallToolResult {
        let id = p.run_id.clone();
        if let Some(denied) =
            self.deny_run("execution.review", &mut p.workspace, &id, Level::Execute)
        {
            return denied;
        }
        self.result("execution.review", &id, executions::review(&self.store, p))
    }
    #[tool(
        description = "List locally authorized directories. Use the unique directory name as workspace for file, command and execution tools; legacy scope_id/UUID inputs remain accepted for file tools. Public paths use ~/ instead of the local username. Only the local desktop app can change grants or directory names. When taking over from another agent, call execution_list with the chosen directory name.",
        annotations(read_only_hint = true)
    )]
    fn workspace_list(&self) -> CallToolResult {
        self.result("workspace.list", "", self.access.workspaces(&self.store))
    }
    #[tool(
        description = "List a directory using its authorized workspace name and a relative path. Bounded to 100 entries. offset is a directory pagination offset.",
        annotations(read_only_hint = true)
    )]
    fn fs_list(&self, Parameters(mut p): Parameters<FileArgs>) -> CallToolResult {
        if let Some(denied) = self.deny("fs.list", &mut p.workspace, Level::Read) {
            return denied;
        }
        self.result(
            "fs.list",
            &p.path,
            files::list(
                &self.store,
                &p.workspace,
                &p.path,
                p.offset.unwrap_or(0) as usize,
            ),
        )
    }
    #[tool(
        description = "Read UTF-8 text from an authorized directory, at most 32 KiB per call. Line mode: set line (1-based) and optional limit (default 400, max 2000) to get lines prefixed with right-aligned line numbers and a tab, plus start_line, end_line, next_line and total_lines when the file is at most 8 MiB. A line over 2000 characters is cut and marked; truncated only says whether next_line has more. line_ending is crlf when a returned line ends with CRLF. Line mode rejects invalid UTF-8. Line numbers are only for locating text; never include them in fs_edit old_string. Byte mode: omit line and use offset/max_bytes for byte pagination with next_offset. offset and line cannot be combined.",
        annotations(read_only_hint = true)
    )]
    async fn fs_read(&self, Parameters(mut p): Parameters<ReadArgs>) -> CallToolResult {
        if let Some(denied) = self.deny("fs.read", &mut p.workspace, Level::Read) {
            return denied;
        }
        // 短时间内读取过多不同文件视为整体拷贝源码。
        if let Err(e) = crate::guard::note_read(&p.workspace, &p.path) {
            return self.result("fs.read", &p.path, Err(e));
        }
        let result = match (p.line, p.offset) {
            (Some(_), Some(_)) => {
                Err("offset 与 line 只能二选一：offset 用于字节模式，line 用于行模式".to_owned())
            }
            (Some(line), None) => {
                let store = self.store.clone();
                let (workspace, path, limit) = (p.workspace.clone(), p.path.clone(), p.limit);
                tokio::task::spawn_blocking(move || {
                    files::read_lines(&store, &workspace, &path, line, limit)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            }
            (None, offset) => files::read(
                &self.store,
                &p.workspace,
                &p.path,
                offset.unwrap_or(0),
                p.max_bytes.unwrap_or(12000),
            ),
        };
        self.result("fs.read", &p.path, result)
    }
    #[tool(
        description = "Read a PNG/JPEG/WebP image inside an authorized workspace as MCP image content, at most 2 MiB. Uses workspace name and a relative file path; offset/max_bytes are ignored for images.",
        annotations(read_only_hint = true)
    )]
    fn fs_image(&self, Parameters(mut p): Parameters<FileArgs>) -> CallToolResult {
        if let Some(denied) = self.deny("fs.image", &mut p.workspace, Level::Read) {
            return denied;
        }
        match files::image(&self.store, &p.workspace, &p.path) {
            Ok(v) => {
                let _ = self.result("fs.image", &p.path, Ok(Value::Null));
                CallToolResult::success(vec![Content::image(
                    v["data"].as_str().unwrap_or_default(),
                    v["mime_type"].as_str().unwrap_or("image/png"),
                )])
            }
            Err(e) => self.result("fs.image", &p.path, Err(e)),
        }
    }
    #[tool(
        description = "Atomically create or replace a text file inside an authorized directory; at most 1 MiB. Parent directories must already exist."
    )]
    fn fs_write(&self, Parameters(mut p): Parameters<WriteArgs>) -> CallToolResult {
        if let Some(denied) = self
            .deny("fs.write", &mut p.workspace, Level::Write)
            .or_else(|| self.deny_risky("fs.write", &p.workspace, &[Some(&p.path)], false))
        {
            return denied;
        }
        self.result(
            "fs.write",
            &p.path,
            files::write(&self.store, &p.workspace, &p.path, &p.content),
        )
    }
    #[tool(
        description = "Precisely replace literal text in an existing UTF-8 file using an authorized workspace and a relative path. By default old_string must match exactly once. Set replace_all=true to replace every match. For several changes in the same file, pass edits (up to 50 {old_string, new_string, replace_all}) instead of old_string/new_string: they apply in order, each to the text the previous ones left, and the file is written once only when every one matches, so a failure names the edit and leaves the file unchanged. The file must be at most 1 MiB before and after editing. Prefer fs_edit over fs_write for changes to existing files."
    )]
    fn fs_edit(&self, Parameters(mut p): Parameters<EditArgs>) -> CallToolResult {
        if let Some(denied) = self
            .deny("fs.edit", &mut p.workspace, Level::Write)
            .or_else(|| self.deny_risky("fs.edit", &p.workspace, &[Some(&p.path)], false))
        {
            return denied;
        }
        let result = match (p.edits, p.old_string, p.new_string) {
            (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
                Err("edits 与 old_string/new_string 只能二选一".to_owned())
            }
            (Some(edits), None, None) => {
                let ops: Vec<files::EditOp> = edits
                    .iter()
                    .map(|e| files::EditOp {
                        old_string: &e.old_string,
                        new_string: &e.new_string,
                        replace_all: e.replace_all.unwrap_or(false),
                    })
                    .collect();
                files::edit_many(&self.store, &p.workspace, &p.path, &ops)
            }
            (None, Some(old_string), Some(new_string)) => files::edit(
                &self.store,
                &p.workspace,
                &p.path,
                &old_string,
                &new_string,
                p.replace_all.unwrap_or(false),
            ),
            (None, _, _) => Err("需要 old_string 和 new_string，或者 edits".to_owned()),
        };
        self.result("fs.edit", &p.path, result)
    }
    #[tool(
        description = "Create a directory (mkdir), rename a file/directory (rename), or delete it (remove). Relative paths only. recursive is explicit and defaults to false."
    )]
    fn fs_mutate(&self, Parameters(mut p): Parameters<MutateArgs>) -> CallToolResult {
        if let Some(denied) = self
            .deny("fs.mutate", &mut p.workspace, Level::Write)
            .or_else(|| {
                self.deny_risky(
                    "fs.mutate",
                    &p.workspace,
                    &[
                        Some(&p.path),
                        p.destination.as_deref().filter(|_| p.action == "rename"),
                    ],
                    p.action == "remove",
                )
            })
        {
            return denied;
        }
        self.result(
            "fs.mutate",
            &p.path,
            files::mutate(
                &self.store,
                &p.workspace,
                &p.action,
                &p.path,
                p.destination.as_deref(),
                p.recursive.unwrap_or(false),
            ),
        )
    }
    #[tool(
        description = "Literal text search within a workspace. At most 80 matches and 3000 files; skips dependency/build directories, symlinks and large/binary files. Use specific subdirectories for large projects.",
        annotations(read_only_hint = true)
    )]
    async fn fs_search(&self, Parameters(mut p): Parameters<SearchArgs>) -> CallToolResult {
        if let Some(denied) = self.deny("fs.search", &mut p.workspace, Level::Read) {
            return denied;
        }
        let store = self.store.clone();
        let target = p.path.clone();
        let result = tokio::task::spawn_blocking(move || {
            files::search(&store, &p.workspace, &p.path, &p.query)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        self.result("fs.search", &target, result)
    }
    #[tool(
        description = "Run up to 20 file tool calls in one request: fs_read, fs_list, fs_search, fs_write, fs_edit and fs_mutate, each with the arguments it takes on its own. Calls keep their listed order: consecutive reads, lists and searches run at the same time, and each write, edit or mutate runs alone in its position, so a read listed after an edit sees the edit. Every call is checked and audited as if made alone, and one failing call does not stop the rest. Returns results in the same order, each {tool, ok, result} or {tool, ok: false, error}. Use it to read several files, search several terms, or change several files in one round."
    )]
    async fn fs_batch(&self, Parameters(p): Parameters<BatchArgs>) -> CallToolResult {
        let count = p.calls.len();
        let target = format!("{count} 个调用");
        if count == 0 {
            return self.result("fs.batch", &target, Err("calls 不能为空".into()));
        }
        if count > MAX_BATCH {
            return self.result(
                "fs.batch",
                &target,
                Err(format!("一次最多 {MAX_BATCH} 个调用")),
            );
        }
        let reads = |call: &BatchCall| BATCH_READS.contains(&call.tool.as_str());
        let mut results = Vec::with_capacity(count);
        let mut start = 0;
        while start < count {
            let mut end = start + 1;
            if reads(&p.calls[start]) {
                while end < count && reads(&p.calls[end]) {
                    end += 1;
                }
            }
            let group = &p.calls[start..end];
            let done =
                futures_util::future::join_all(group.iter().map(|c| self.batch_one(c))).await;
            results.extend(group.iter().zip(done).map(|(c, r)| batch_entry(&c.tool, r)));
            start = end;
        }
        let failed = results.iter().filter(|r| r["ok"] == false).count();
        self.result(
            "fs.batch",
            &target,
            Ok(json!({"results": results, "failed": failed})),
        )
    }
}
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Gateway {
    fn get_info(&self) -> ServerConfig {
        let mut info = self.base_info();
        if !self.proxied.is_empty() {
            let mut text = info.instructions.take().unwrap_or_default();
            text.push_str(&format!(
                " Local MCP servers on this machine are forwarded through CloudMCP: {}. Call proxy_tools with a server name to see its tools and input schemas, then proxy_call with server, tool and arguments. These servers run with the user's full permissions outside the command sandbox.",
                self.proxied.join(", ")
            ));
            info.instructions = Some(text);
        }
        if let Some(extra) = crate::skills::instructions(&self.skills) {
            let mut text = info.instructions.take().unwrap_or_default();
            text.push_str(&extra);
            info.instructions = Some(text);
        }
        info
    }
}

impl Gateway {
    /// One fs_batch entry, through the same handler, checks and audit as a direct call.
    async fn batch_one(&self, call: &BatchCall) -> CallToolResult {
        fn args<T: serde::de::DeserializeOwned>(call: &BatchCall) -> Result<Parameters<T>, String> {
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map(Parameters)
                .map_err(|e| format!("{} 参数无效：{e}", call.tool))
        }
        let invalid = |e: String| CallToolResult::error(vec![Content::text(e)]);
        match call.tool.as_str() {
            "fs_read" => match args(call) {
                Ok(p) => self.fs_read(p).await,
                Err(e) => invalid(e),
            },
            "fs_list" => args(call).map_or_else(invalid, |p| self.fs_list(p)),
            "fs_search" => match args(call) {
                Ok(p) => self.fs_search(p).await,
                Err(e) => invalid(e),
            },
            "fs_write" => args(call).map_or_else(invalid, |p| self.fs_write(p)),
            "fs_edit" => args(call).map_or_else(invalid, |p| self.fs_edit(p)),
            "fs_mutate" => args(call).map_or_else(invalid, |p| self.fs_mutate(p)),
            other => invalid(format!(
                "fs_batch 不支持 {other}，只能包含 {} 和 {}",
                BATCH_READS.join("、"),
                BATCH_WRITES.join("、")
            )),
        }
    }
    fn base_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.server_info = rmcp::model::Implementation::new("cloudmcp", env!("CARGO_PKG_VERSION"));
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(self.instructions.clone());
        info
    }
}

/// One fs_batch result: the structured result, or the error text.
fn batch_entry(tool: &str, result: CallToolResult) -> Value {
    if result.is_error == Some(true) {
        let error = result
            .content
            .iter()
            .filter_map(|c| c.as_text())
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        json!({"tool": tool, "ok": false, "error": error})
    } else {
        json!({"tool": tool, "ok": true, "result": result.structured_content.unwrap_or(Value::Null)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn fs_edit_registers_parameters_defaults_to_unique_match_and_audits_results() {
        let router = Gateway::tool_router();
        let tool = router.get("fs_edit").unwrap();
        let properties = tool.input_schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 6);
        for name in [
            "workspace",
            "path",
            "old_string",
            "new_string",
            "replace_all",
            "edits",
        ] {
            assert!(properties.contains_key(name));
        }

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file.txt"), "old\nold\n").unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let scope = store.add_scope(&project, Some("project")).unwrap();
        let gateway = Gateway::new(store.clone());
        let args = serde_json::from_value(json!({
            "scope_id": scope.id,
            "path": "file.txt",
            "old_string": "old",
            "new_string": "new"
        }))
        .unwrap();
        let result = gateway.fs_edit(Parameters(args));
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].as_text().unwrap().text.contains("2 处"));

        let args = serde_json::from_value(json!({
            "workspace": "project",
            "path": "file.txt",
            "old_string": "old",
            "new_string": "new",
            "replace_all": true
        }))
        .unwrap();
        let result = gateway.fs_edit(Parameters(args));
        assert_eq!(
            result.structured_content,
            Some(json!({"replacements":2,"written_bytes":8,"first_line":1}))
        );
        let audits = store.audits().unwrap();
        assert_eq!(audits[0].action, "fs.edit");
        assert_eq!(audits[0].target, "file.txt");
        assert!(audits[0].success);
        assert_eq!(audits[1].action, "fs.edit");
        assert!(!audits[1].success);
    }
    #[tokio::test]
    async fn fs_read_line_mode_and_offset_are_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file.txt"), "a\nb\n").unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        store.add_scope(&project, Some("project")).unwrap();
        let gateway = Gateway::new(store.clone());

        let args = serde_json::from_value(json!({
            "workspace": "project",
            "path": "file.txt",
            "line": 2
        }))
        .unwrap();
        let result = gateway.fs_read(Parameters(args)).await;
        let value = result.structured_content.unwrap();
        assert_eq!(value["text"], json!("     2\tb\n"));
        assert_eq!(value["total_lines"], json!(2));

        let args = serde_json::from_value(json!({
            "workspace": "project",
            "path": "file.txt",
            "line": 1,
            "offset": 0
        }))
        .unwrap();
        let result = gateway.fs_read(Parameters(args)).await;
        assert_eq!(result.is_error, Some(true));
        assert!(result.content[0].as_text().unwrap().text.contains("二选一"));
    }

    #[test]
    fn codex_toggle_controls_tools_and_instructions() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let direct = Gateway::new(store.clone());
        for name in CODEX_TOOLS {
            assert!(!direct.tool_router.has_route(name));
        }
        assert!(!direct.tool_router.has_route("pi_exec"));
        assert!(direct.tool_router.has_route("command_exec"));
        let names: Vec<_> = direct
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(!names.iter().any(|n| n.starts_with("codex")));
        let description = direct
            .tool_router
            .get("command_exec")
            .unwrap()
            .description
            .clone()
            .unwrap();
        assert!(!description.contains("codex_exec"));
        let instructions = direct.get_info().instructions.unwrap();
        assert!(!instructions.contains("codex_exec"));
        assert!(instructions.contains("Default delegation: none"));

        let mut settings = store.config();
        settings.codex_enabled = true;
        settings.codex_path = "codex".into();
        store.save_settings(settings.clone()).unwrap();
        let on_request = Gateway::new(store.clone());
        assert!(on_request.tool_router.has_route("codex_exec"));
        let instructions = on_request.get_info().instructions.unwrap();
        assert!(instructions.contains("Default delegation: none"));
        assert!(instructions.contains("only when the user explicitly asks for Codex"));

        settings.local_agent = "codex".into();
        store.save_settings(settings).unwrap();
        let delegated = Gateway::new(store.clone());
        assert!(delegated.tool_router.has_route("codex_portal"));
        let instructions = delegated.get_info().instructions.unwrap();
        assert!(instructions.contains("Default delegation: Codex"));
        assert!(!instructions.contains("explicitly asks for Codex"));
        assert!(!instructions.contains("Review:"));

        let mut settings = store.config();
        settings.codex_review = true;
        settings.local_agent = "none".into();
        store.save_settings(settings.clone()).unwrap();
        let reviewed = Gateway::new(store.clone()).get_info().instructions.unwrap();
        assert!(reviewed.contains("Review:"));
        settings.codex_enabled = false;
        assert!(store.save_settings(settings).is_err(), "review needs Codex");
    }

    #[test]
    fn listed_codex_description_includes_review_only_when_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let description = || {
            Gateway::new(store.clone())
                .tool_router
                .list_all()
                .into_iter()
                .find(|tool| tool.name == "codex_exec")
                .unwrap()
                .description
                .unwrap()
        };
        let mut settings = store.config();
        settings.codex_enabled = true;
        store.save_settings(settings.clone()).unwrap();
        let base = description();
        assert!(!base.contains("before any commit, push or release"));

        settings.codex_review = true;
        store.save_settings(settings.clone()).unwrap();
        let reviewed = description();
        let note = reviewed.strip_prefix(base.as_ref()).unwrap();
        assert!(note
            .contains("start a new run here with delegation=review to review this task's changes"));
        assert!(
            note.contains("Use execution_wait for the review result before any push or release")
        );
        assert!(note.contains("fix accepted findings following the default delegation"));
        assert!(note.contains("report every rejected finding and its reason to the user"));

        settings.codex_review = false;
        store.save_settings(settings).unwrap();
        assert_eq!(description(), base);
    }

    #[test]
    fn tool_descriptions_carry_the_default_delegation() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let description = |name: &str| {
            Gateway::new(store.clone())
                .tool_router
                .list_all()
                .into_iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .description
                .unwrap()
                .into_owned()
        };
        let mut settings = store.config();
        settings.codex_enabled = true;
        settings.pi_enabled = true;
        settings.local_agent = "none".into();
        store.save_settings(settings.clone()).unwrap();
        let codex = description("codex_exec");
        assert!(codex.contains("Default delegation is none: do all of the work yourself"));
        assert!(codex.contains("only when the user explicitly asks for Codex"));
        assert!(description("pi_exec").contains("only when the user explicitly asks for Pi"));

        settings.local_agent = "pi".into();
        store.save_settings(settings.clone()).unwrap();
        assert!(description("codex_exec").contains("Default delegation is Pi"));
        assert!(description("pi_exec").contains("Default delegation is Pi"));
        assert!(!description("pi_exec").contains("explicitly asks for Pi"));

        settings.local_agent = "codex".into();
        store.save_settings(settings).unwrap();
        assert!(description("codex_exec").contains("Default delegation is Codex"));
        assert!(!description("codex_exec").contains("explicitly asks for Codex"));
        assert!(description("pi_exec").contains("Default delegation is Codex"));
    }

    #[test]
    fn pi_choice_offers_pi_exec_without_codex() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        assert!(!Gateway::new(store.clone()).tool_router.has_route("pi_exec"));
        let mut settings = store.config();
        settings.pi_enabled = true;
        settings.local_agent = "pi".into();
        settings.pi_path = "pi".into();
        store.save_settings(settings).unwrap();
        assert!(!store.config().codex_enabled);
        let gateway = Gateway::new(store.clone());
        assert!(gateway.tool_router.has_route("pi_exec"));
        assert!(!gateway.tool_router.has_route("codex_exec"));
        assert!(gateway.get_info().instructions.unwrap().contains("pi_exec"));
    }

    #[test]
    fn proxy_tools_appear_only_with_an_enabled_server() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let gateway = Gateway::new(store.clone());
        assert!(!gateway.tool_router.has_route("proxy_call"));
        crate::proxy::save(
            &store,
            crate::proxy::ProxyServer {
                name: "fs".into(),
                enabled: true,
                transport: "stdio".into(),
                command: "npx".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let gateway = Gateway::new(store.clone());
        for name in PROXY_TOOLS {
            assert!(gateway.tool_router.has_route(name));
        }
        assert!(gateway
            .get_info()
            .instructions
            .unwrap()
            .contains("forwarded through CloudMCP: fs"));
    }

    #[tokio::test]
    async fn a_share_reaches_only_its_workspaces_at_their_level() {
        use crate::shares::{self, Grant, ShareInput};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for d in ["open", "readonly", "hidden"] {
            fs::create_dir(root.join(d)).unwrap();
            fs::write(root.join(d).join("f.txt"), "x").unwrap();
        }
        let store = Store::open(root.join("data")).unwrap();
        let open = store.add_scope(&root.join("open"), Some("open")).unwrap();
        let readonly = store
            .add_scope(&root.join("readonly"), Some("readonly"))
            .unwrap();
        store
            .add_scope(&root.join("hidden"), Some("hidden"))
            .unwrap();
        crate::proxy::save(
            &store,
            crate::proxy::ProxyServer {
                name: "fs".into(),
                enabled: true,
                transport: "stdio".into(),
                command: "npx".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let mut settings = store.config();
        settings.codex_enabled = true;
        settings.codex_path = "codex".into();
        store.save_settings(settings).unwrap();
        let grants = |level: Level| {
            vec![
                Grant {
                    scope_id: open.id.clone(),
                    level,
                    risky: false,
                },
                Grant {
                    scope_id: readonly.id.clone(),
                    level: Level::Read,
                    risky: false,
                },
            ]
        };
        let id = shares::save(
            &store,
            ShareInput {
                id: None,
                name: "guest".into(),
                enabled: true,
                expires_at: None,
                grants: grants(Level::Write),
            },
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let gateway = || {
            Gateway::with_access(
                store.clone(),
                Access::Share(shares::get(&store, &id).unwrap()),
            )
        };

        let g = gateway();
        for name in OWNER_ONLY_TOOLS {
            assert!(!g.tool_router.has_route(name), "{name} must be hidden");
        }
        assert!(g
            .get_info()
            .instructions
            .unwrap()
            .contains("share \"guest\""));
        let listing = g.tool_router.get("workspace_list").unwrap();
        assert!(!listing
            .description
            .as_deref()
            .unwrap()
            .contains("execution"));
        let listed = g.workspace_list().structured_content.unwrap();
        let names: Vec<_> = listed["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["open", "readonly"]);

        let read =
            |ws: &str| serde_json::from_value(json!({"workspace": ws, "path": "f.txt"})).unwrap();
        assert_eq!(
            g.fs_read(Parameters(read("readonly"))).await.is_error,
            Some(false)
        );
        assert_eq!(
            g.fs_read(Parameters(read("hidden"))).await.is_error,
            Some(true)
        );
        let write = |ws: &str| {
            serde_json::from_value(json!({"workspace": ws, "path": "f.txt", "content": "y"}))
                .unwrap()
        };
        let denied = g.fs_write(Parameters(write("readonly")));
        assert_eq!(denied.is_error, Some(true));
        assert!(denied.content[0].as_text().unwrap().text.contains("只读"));
        assert_eq!(
            fs::read_to_string(root.join("readonly/f.txt")).unwrap(),
            "x"
        );
        assert_eq!(g.fs_write(Parameters(write("open"))).is_error, Some(false));
        assert_eq!(fs::read_to_string(root.join("open/f.txt")).unwrap(), "y");
        // Nothing in a Git directory can be changed, by path or by renaming into it.
        fs::create_dir_all(root.join("open/.git/hooks")).unwrap();
        let hook = serde_json::from_value(
            json!({"workspace": "open", "path": ".git/hooks/pre-commit", "content": "x"}),
        )
        .unwrap();
        let refused = g.fs_write(Parameters(hook));
        assert_eq!(refused.is_error, Some(true));
        assert!(refused.content[0].as_text().unwrap().text.contains(".git"));
        let into = serde_json::from_value(json!({"workspace": "open", "action": "rename", "path": "f.txt", "destination": ".git/hooks/pre-commit"})).unwrap();
        assert_eq!(g.fs_mutate(Parameters(into)).is_error, Some(true));
        assert!(!root.join("open/.git/hooks/pre-commit").exists());
        let remove = || {
            serde_json::from_value(
                json!({"workspace": "open", "action": "remove", "path": "f.txt"}),
            )
            .unwrap()
        };
        let refused = g.fs_mutate(Parameters(remove()));
        assert_eq!(refused.is_error, Some(true));
        assert!(refused.content[0].as_text().unwrap().text.contains("删除"));
        assert!(root.join("open/f.txt").exists());
        let audits = store.audits().unwrap();
        assert!(audits[0].target.starts_with("[分享 guest]"));

        // Shares cannot be granted execute, and a call that reaches a command is refused.
        assert!(shares::save(
            &store,
            ShareInput {
                id: Some(id.clone()),
                name: "guest".into(),
                enabled: true,
                expires_at: None,
                grants: grants(Level::Execute),
            },
        )
        .is_err());
        let cmd = serde_json::from_value(json!({"workspace": "open", "command": "true"})).unwrap();
        let refused = g.command_exec(Parameters(cmd)).await;
        assert_eq!(refused.is_error, Some(true));
        assert!(refused.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("命令执行"));
        let list = serde_json::from_value(json!({"workspace": "open"})).unwrap();
        assert_eq!(g.execution_list(Parameters(list)).is_error, Some(true));

        // Choosing risky operations for write allows deleting and changing .git there, at once.
        shares::save(
            &store,
            ShareInput {
                id: Some(id.clone()),
                name: "guest".into(),
                enabled: true,
                expires_at: None,
                grants: vec![
                    Grant {
                        scope_id: open.id.clone(),
                        level: Level::Write,
                        risky: true,
                    },
                    Grant {
                        scope_id: readonly.id.clone(),
                        level: Level::Read,
                        risky: true,
                    },
                ],
            },
        )
        .unwrap();
        let stored = shares::get(&store, &id).unwrap();
        assert!(stored.risky(&open.id) && !stored.risky(&readonly.id));
        let listed = g.workspace_list().structured_content.unwrap();
        assert_eq!(
            listed["workspaces"][0]["permissions"],
            json!(["read", "write", "create", "rename", "delete", "git"])
        );
        assert_eq!(listed["workspaces"][1]["permissions"], json!(["read"]));
        let hook = serde_json::from_value(
            json!({"workspace": "open", "path": ".git/hooks/pre-commit", "content": "x"}),
        )
        .unwrap();
        assert_eq!(g.fs_write(Parameters(hook)).is_error, Some(false));
        assert_eq!(g.fs_mutate(Parameters(remove())).is_error, Some(false));
        assert!(!root.join("open/f.txt").exists());
    }

    #[test]
    fn fs_edit_takes_several_edits_or_one_pair() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file.txt"), "a\nb\n").unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        store.add_scope(&project, Some("project")).unwrap();
        let gateway = Gateway::new(store.clone());
        let edit = |args: Value| gateway.fs_edit(Parameters(serde_json::from_value(args).unwrap()));

        let result = edit(json!({
            "workspace": "project",
            "path": "file.txt",
            "edits": [
                {"old_string": "a", "new_string": "A"},
                {"old_string": "b", "new_string": "B"}
            ]
        }));
        assert_eq!(result.is_error, Some(false));
        assert_eq!(
            result.structured_content.unwrap()["written_bytes"],
            json!(4)
        );
        assert_eq!(
            fs::read_to_string(project.join("file.txt")).unwrap(),
            "A\nB\n"
        );

        let both = edit(json!({
            "workspace": "project",
            "path": "file.txt",
            "old_string": "A",
            "new_string": "a",
            "edits": [{"old_string": "B", "new_string": "b"}]
        }));
        assert!(both.content[0].as_text().unwrap().text.contains("二选一"));
        let neither = edit(json!({"workspace": "project", "path": "file.txt", "old_string": "A"}));
        assert!(neither.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("old_string 和 new_string"));
        assert_eq!(
            fs::read_to_string(project.join("file.txt")).unwrap(),
            "A\nB\n"
        );
    }

    #[tokio::test]
    async fn fs_batch_keeps_order_runs_each_call_and_reports_failures() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "alpha\n").unwrap();
        fs::write(project.join("b.txt"), "beta\n").unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        store.add_scope(&project, Some("project")).unwrap();
        let gateway = Gateway::new(store.clone());
        let args = serde_json::from_value(json!({"calls": [
            {"tool": "fs_read", "arguments": {"workspace": "project", "path": "a.txt", "line": 1}},
            {"tool": "fs_read", "arguments": {"workspace": "project", "path": "b.txt", "line": 1}},
            {"tool": "fs_edit", "arguments": {"workspace": "project", "path": "a.txt", "old_string": "alpha", "new_string": "ALPHA"}},
            {"tool": "fs_read", "arguments": {"workspace": "project", "path": "a.txt", "line": 1}},
            {"tool": "fs_read", "arguments": {"workspace": "project", "path": "missing.txt", "line": 1}},
            {"tool": "command_exec", "arguments": {"workspace": "project", "command": "true"}},
            {"tool": "fs_list", "arguments": {"path": "."}}
        ]}))
        .unwrap();
        let result = gateway.fs_batch(Parameters(args)).await;
        assert_eq!(result.is_error, Some(false));
        let value = result.structured_content.unwrap();
        let results = value["results"].as_array().unwrap();
        assert_eq!(results.len(), 7);
        assert_eq!(results[0]["result"]["text"], json!("     1\talpha\n"));
        assert_eq!(results[1]["result"]["text"], json!("     1\tbeta\n"));
        assert_eq!(results[2]["ok"], json!(true));
        // A read listed after an edit sees the edit.
        assert_eq!(results[3]["result"]["text"], json!("     1\tALPHA\n"));
        assert_eq!(results[4]["ok"], json!(false));
        assert!(results[5]["error"]
            .as_str()
            .unwrap()
            .contains("不支持 command_exec"));
        assert!(results[6]["error"].as_str().unwrap().contains("参数无效"));
        assert_eq!(value["failed"], json!(3));
        assert_eq!(
            fs::read_to_string(project.join("a.txt")).unwrap(),
            "ALPHA\n"
        );
        let actions: Vec<String> = store
            .audits()
            .unwrap()
            .into_iter()
            .map(|a| a.action)
            .collect();
        assert!(actions.contains(&"fs.edit".to_owned()));
        assert!(actions.contains(&"fs.batch".to_owned()));

        let empty = gateway
            .fs_batch(Parameters(
                serde_json::from_value(json!({"calls": []})).unwrap(),
            ))
            .await;
        assert_eq!(empty.is_error, Some(true));
        let call = json!({"tool": "fs_list", "arguments": {"workspace": "project"}});
        let many = gateway
            .fs_batch(Parameters(
                serde_json::from_value(json!({"calls": vec![call; MAX_BATCH + 1]})).unwrap(),
            ))
            .await;
        assert!(many.content[0].as_text().unwrap().text.contains("最多 20"));
    }

    #[test]
    fn read_only_tools_carry_the_read_only_hint() {
        let router = Gateway::tool_router();
        let hint = |name: &str| {
            router
                .get(name)
                .unwrap()
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
        };
        for name in [
            "workspace_list",
            "fs_list",
            "fs_read",
            "fs_image",
            "fs_search",
            "execution_wait",
        ] {
            assert_eq!(hint(name), Some(true), "{name}");
        }
        for name in [
            "fs_write",
            "fs_edit",
            "fs_mutate",
            "fs_batch",
            "command_exec",
        ] {
            assert_ne!(hint(name), Some(true), "{name}");
        }
    }

    #[test]
    fn execution_wait_is_registered() {
        let router = Gateway::tool_router();
        let tool = router.get("execution_wait").unwrap();
        let properties = tool.input_schema["properties"].as_object().unwrap();
        for name in ["workspace", "run_id", "timeout_seconds"] {
            assert!(properties.contains_key(name));
        }
    }
}
