export interface Scope {
  id: string;
  name: string;
  path: string;
  created_at: string;
}

export type ShareLevel = 'read' | 'write';

export interface ShareGrant {
  scope_id: string;
  level: ShareLevel;
  /** With write: also delete, and change .git directories. */
  risky?: boolean;
}

/** Another token for the same endpoint that sees only its granted directories. */
export interface Share {
  id: string;
  name: string;
  enabled: boolean;
  expires_at: string | null;
  expired: boolean;
  created_at: string;
  grants: ShareGrant[];
}

export interface Settings {
  port: number;
  cloudflared_path: string;
  tunnel_mode: 'quick' | 'named';
  tunnel_name: string;
  public_url: string;
  result_chars: number;
  command_timeout_seconds: number;
  auto_start: boolean;
  local_agent: 'none' | 'codex' | 'pi';
  codex_enabled: boolean;
  codex_path: string;
  codex_remote: boolean;
  codex_review: boolean;
  pi_review: boolean;
  pi_enabled: boolean;
  pi_path: string;
  disk_mode: boolean;
  disk_excludes: string[];
}

export type ExecutionStatus = 'starting' | 'running' | 'succeeded' | 'failed' | 'cancelled' | 'timed_out' | 'unknown' | 'interrupted';
export type ExecutionVerification = 'unverified' | 'completed' | 'needs_work';
export type ExecutionKind = 'shell' | 'codex' | 'pi';

export interface Execution {
  run_id: string;
  workspace: string;
  request_id: string;
  kind: ExecutionKind;
  status: ExecutionStatus;
  session_id: string | null;
  verification: ExecutionVerification;
  created_at: string;
  updated_at: string;
  heartbeat_at: string;
  ended_at: string | null;
  timeout_seconds: number;
  summary: string;
  request_brief: string;
  acceptance_criteria: string;
  verification_note: string;
  evidence_paths: string[];
  error: string | null;
  full_access: boolean;
  command?: string;
  prompt?: string;
  stdout?: string;
  stderr?: string;
  cancel_requested?: boolean;
}

export interface Audit {
  id: number;
  time: string;
  action: string;
  target: string;
  success: boolean;
}

export interface Snapshot {
  settings: Settings;
  scopes: Scope[];
  shares: Share[];
  audit: Audit[];
  executions: Execution[];
  server_running: boolean;
  tunnel_running: boolean;
  public_url: string | null;
  tunnel_error: string | null;
  data_dir: string;
  platform: string;
  cloudflare: { logged_in: boolean; managed_tunnel: boolean };
}

export interface Dependency {
  name: string;
  path: string;
  available: boolean;
  version: string;
}

export interface PortalAccount {
  name: string;
  usable: boolean;
  shortRemainingPercent: number;
  shortResetsAt: string | null;
  longRemainingPercent: number;
  longResetsAt: string | null;
}

/** Codex Portal 本地 IPC `status` 的返回值（只读）。 */
export interface PortalStatus {
  current: PortalAccount | null;
  next: PortalAccount | null;
  allExhausted: boolean;
  earliestRecoveryAt: string | null;
}

export interface ProxyServer {
  name: string;
  enabled: boolean;
  transport: 'stdio' | 'http';
  command: string;
  args: string[];
  env: Record<string, string>;
  cwd: string;
  url: string;
  headers: Record<string, string>;
  description: string;
  source: string;
  connected?: boolean;
}

export interface ImportSource {
  source: string;
  path: string;
  servers: ProxyServer[];
  skipped: string[];
  error: string | null;
}

export interface Skill {
  name: string;
  description: string;
  enabled: boolean;
  files: string[];
}
export interface SkillCandidate {
  name: string;
  description: string;
  path: string;
}
export interface SkillSource {
  source: string;
  path: string;
  skills: SkillCandidate[];
}
export interface PromptsOverview {
  default: string;
  custom: string | null;
  /** Written by CloudMCP from the Agent settings and sent after the prompt. */
  appendix: string;
}
