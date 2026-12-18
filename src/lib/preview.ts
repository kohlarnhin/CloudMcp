import type { Audit, Dependency, Execution, PortalStatus, ProxyServer, Scope, Share, Snapshot } from '../types';

const publicUrl = 'https://preview.cloudmcp.invalid';
const scopes: Scope[] = [
  {
    id: 'cloudmcp',
    name: 'CloudMCP',
    path: '~/Projects/cloudmcp',
    created_at: '2026-11-16T09:10:00+08:00',
  },
  {
    id: 'docs',
    name: '文档站点',
    path: '~/Projects/docs-site',
    created_at: '2026-11-16T09:30:00+08:00',
  },
  {
    id: 'design-system',
    name: '跨端组件库与设计规范 · Cross-platform Design System and Component Library',
    path: '~/Projects/client-workspaces/platform/frontend/packages/shared-components/design-system',
    created_at: '2026-11-17T10:25:00+08:00',
  },
  { id: 'apphub', name: 'apphub', path: '~/Software/apphub', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
  { id: 'pilot-admin', name: 'pilot-admin', path: '~/Software/pilot-admin', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
  { id: 'tedia-agent', name: 'tedia-agent', path: '~/Software/tedia-agent', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
  { id: 'codex-portal', name: 'codex-portal', path: '~/Software/codex-portal', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
  { id: 'pilot-app', name: 'pilot-app', path: '~/Software/pilot-app', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
  { id: 'partner-hub', name: 'partner-hub', path: '~/Software/partner-hub', created_at: 'Wed 2026-11-18 6:06 PM CST (UTC+08:00)' },
];

function execution(
  number: number,
  scope: Scope,
  status: Execution['status'],
  time: string,
  fields: Partial<Execution>,
): Execution {
  const active = status === 'starting' || status === 'running' || status === 'unknown';
  return {
    run_id: `ac9da71${number}-5d31-4d7d-a7e3-4fcfa209f9c3`,
    workspace: scope.name,
    request_id: `local-workspace-${number}`,
    kind: 'shell',
    status,
    session_id: null,
    verification: 'unverified',
    created_at: time,
    updated_at: time,
    heartbeat_at: time,
    ended_at: active ? null : time,
    timeout_seconds: 3600,
    summary: '',
    request_brief: '',
    acceptance_criteria: '',
    verification_note: '',
    evidence_paths: [],
    error: null,
    full_access: false,
    ...fields,
  };
}

const [app, docs, design] = scopes;
const shares: Share[] = [
  { id: 'share-wang', name: '小王的电脑', enabled: true, expires_at: null, expired: false, created_at: 'Mon 2026-12-07 10:00 AM CST (UTC+08:00)',
    grants: [{ scope_id: app.id, level: 'write', risky: true }, { scope_id: docs.id, level: 'read' }] },
  { id: 'share-ci', name: '构建机', enabled: true, expires_at: '2026-12-17T02:00:00Z', expired: false, created_at: 'Tue 2026-12-08 9:00 AM CST (UTC+08:00)',
    grants: [{ scope_id: design.id, level: 'read' }] },
  { id: 'share-old', name: '临时协作', enabled: false, expires_at: null, expired: false, created_at: 'Tue 2026-12-01 9:00 AM CST (UTC+08:00)', grants: [] },
];
const runs = [
  execution(8, app, 'succeeded', '2026-11-18T14:37:00+08:00', {
    kind: 'codex',
    session_id: '019a9a38-715e-721b-92c0-d91df4ec103a',
    verification: 'completed',
    full_access: true,
    prompt: '整理设置页的表单，核对连接方式和端口字段的帮助文字。',
    request_brief: '整理设置页表单',
    acceptance_criteria: '两种隧道模式的字段可正确切换，现有配置可继续使用，构建通过。',
    summary: '已整理设置页的表单布局，并通过类型检查与构建。',
    verification_note: '已检查 1160 × 800 和 900 × 640 窗口尺寸。',
    evidence_paths: ['artifacts/settings-preview.png', 'artifacts/build.log'],
    stdout: '$ pnpm build\n\n> cloudmcp@0.3.0 build\n> tsc -b && vite build\n\n✓ 1927 modules transformed.\n✓ built in 1.34s',
    stderr: '构建环境提示：已使用本机缓存。',
  }),
  execution(7, docs, 'running', '2026-11-18T14:25:00+08:00', {
    command: 'pnpm build',
    request_brief: '生成文档站点',
    stdout: '正在生成静态页面…',
  }),
  execution(6, design, 'starting', '2026-11-18T14:16:00+08:00', {
    kind: 'codex',
    full_access: true,
    prompt: '核对按钮与徽标的样式示例。',
    request_brief: '核对组件库的按钮与徽标示例',
  }),
  execution(5, app, 'failed', '2026-11-18T13:54:00+08:00', {
    command: 'pnpm test',
    verification: 'needs_work',
    summary: '设置页交互测试有一项断言失败。',
    verification_note: '复查长期隧道模式下的帮助文字。',
    error: '命令退出，状态码 1。',
    stderr: 'AssertionError: tunnel mode description',
  }),
  execution(4, docs, 'timed_out', '2026-11-18T13:28:00+08:00', {
    command: 'pnpm lint',
    timeout_seconds: 30,
    summary: '文档检查超过执行时限。',
  }),
  execution(3, design, 'unknown', '2026-11-18T11:42:00+08:00', {
    command: 'pnpm build',
    summary: '构建任务的心跳已超时。',
  }),
  execution(2, app, 'cancelled', '2026-11-18T11:03:00+08:00', {
    command: 'pnpm build',
    summary: '旧构建任务已停止。',
  }),
  execution(1, docs, 'interrupted', '2026-11-18T10:11:00+08:00', {
    command: 'pnpm lint',
    summary: '工作站重启后已核实文档检查进程停止。',
  }),
];

const audit: Audit[] = [
  { id: 10, time: runs[0].created_at, action: 'execution.review', target: app.name, success: true },
  { id: 9, time: runs[1].created_at, action: 'execution.start', target: docs.name, success: true },
  { id: 8, time: runs[2].created_at, action: 'codex.exec', target: design.name, success: true },
  { id: 7, time: runs[3].created_at, action: 'execution.end', target: app.name, success: false },
  { id: 6, time: runs[4].created_at, action: 'execution.end', target: docs.name, success: false },
  { id: 5, time: runs[5].created_at, action: 'fs.list', target: design.path, success: true },
  { id: 4, time: runs[6].created_at, action: 'execution.cancel', target: app.name, success: true },
  { id: 3, time: runs[7].created_at, action: 'fs.read', target: `${docs.path}/drafts/setup.md`, success: false },
  { id: 2, time: '2026-11-18T09:31:00+08:00', action: 'tunnel.start', target: publicUrl, success: true },
  { id: 1, time: '2026-11-18T09:30:00+08:00', action: 'server.start', target: '127.0.0.1:8787', success: true },
];

const snapshot: Snapshot = {
  settings: {
    port: 8787,
    cloudflared_path: 'cloudflared',
    tunnel_mode: 'named',
    tunnel_name: 'cloudmcp-workstation',
    public_url: publicUrl,
    result_chars: 6000,
    command_timeout_seconds: 3600,
    auto_start: false,
    disk_mode: false,
    disk_excludes: [],
    local_agent: 'codex',
    codex_enabled: true,
    codex_path: 'codex',
    codex_remote: true,
    codex_review: false,
    pi_review: false,
    pi_enabled: true,
    pi_path: 'pi',
  },
  scopes,
  shares,
  audit,
  executions: runs.map(({ command, prompt, stdout, stderr, ...run }) => run),
  server_running: true,
  tunnel_running: true,
  public_url: publicUrl,
  tunnel_error: null,
  data_dir: '~/Library/Application Support/dev.cloudmcp.desktop',
  platform: 'macos',
  cloudflare: { logged_in: false, managed_tunnel: false },
};

const dependencies: Dependency[] = [
  { name: 'cloudflared', path: '/opt/homebrew/bin/cloudflared', available: true, version: 'cloudflared version 2026.10.0' },
  { name: 'codex', path: '/opt/homebrew/bin/codex', available: true, version: 'codex-cli 0.92.0' },
];

function previewPortal(): PortalStatus {
  const at = (minutes: number) => new Date(Date.now() + minutes * 60_000).toISOString();
  return {
    current: { name: 'work@example.com', usable: true, shortRemainingPercent: 42, shortResetsAt: at(134), longRemainingPercent: 71, longResetsAt: at(60 * 24 * 3) },
    next: { name: 'side@example.com', usable: true, shortRemainingPercent: 88, shortResetsAt: at(212), longRemainingPercent: 15, longResetsAt: at(60 * 30) },
    allExhausted: false,
    earliestRecoveryAt: null,
  };
}

const proxyServers: ProxyServer[] = [
  { name: 'filesystem', enabled: true, transport: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', '~/Projects'], env: {}, cwd: '', url: '', headers: {}, description: '读写 ~/Projects 下的文件', source: 'Pi', connected: true },
  { name: 'chrome-devtools', enabled: true, transport: 'stdio', command: '/Users/me/.local/share/mise/installs/node/22.11.0/bin/node', args: ['/Users/me/Software/tools/chrome-devtools-mcp/build/src/index.js', '--isolated', '--headless', '--executablePath=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'], env: { DEBUG: '0' }, cwd: '', url: '', headers: {}, description: '', source: 'Claude Code' },
  { name: 'figma-local', enabled: false, transport: 'http', command: '', args: [], env: {}, cwd: '', url: 'http://127.0.0.1:3845/mcp', headers: {}, description: '', source: '' },
];


const previewSkills: Array<{ name: string; description: string; enabled: boolean; files: string[]; content: string }> = [
  { name: 'release-notes', description: '根据 git log 和合并的 PR 生成中文发布说明，按新功能、修复、破坏性变更分组。', enabled: true, files: ['scripts/changes.sh', 'template.md'],
    content: '---\nname: release-notes\ndescription: 根据 git log 和合并的 PR 生成中文发布说明。\n---\n\n# Release notes\n' },
  { name: 'tauri-release', description: '发布 CloudMCP：同步 package.json、tauri.conf.json、Cargo.toml、Cargo.lock 的版本号，提交到 main 后推送同名标签触发 GitHub macOS Release。', enabled: true, files: [],
    content: '---\nname: tauri-release\ndescription: 发布 CloudMCP。\n---\n' },
  { name: 'webapp-testing', description: 'Use Playwright to screenshot and verify local web apps, including very long descriptions that should be clamped to two lines in the list instead of pushing the layout sideways.', enabled: false, files: ['scripts/with_server.py'],
    content: '---\nname: webapp-testing\ndescription: Playwright testing.\n---\n' },
];
let previewPrompt: string | null = null;
const previewDefault = 'CloudMCP exposes local filesystem tools and persistent background commands to remote agents. Start with workspace_list and use the authorized directory NAME as workspace. Prefer fs_edit when modifying existing files; read with fs_read line mode to locate the text first, and fs_search to find code. Put several replacements in one file into a single fs_edit with edits, and run independent reads, searches and edits together in one fs_batch call instead of one call each. command_exec runs with the developer toolchain…';
function previewAppendix() {
  const s = snapshot.settings;
  const parts = [{ none: 'Default delegation: none. Read, edit, build, test, fix, commit and release yourself with the fs_* tools and command_exec, including fixes for accepted review findings.',
    codex: 'Default delegation: Codex. Delegate all of the work to codex_exec with delegation=implement (implementation, investigation and fixes, including fixes for accepted review findings), then verify and accept it yourself.',
    pi: 'Default delegation: Pi. Delegate all of the work to pi_exec with delegation=implement (implementation, investigation and fixes, including fixes for accepted review findings), then verify and accept it yourself.' }[s.local_agent]];
  const others = [s.codex_enabled && s.local_agent !== 'codex' && 'Codex', s.pi_enabled && s.local_agent !== 'pi' && 'Pi'].filter(Boolean);
  if (others.length) parts.push(`Apart from reviews the user requires, delegate work to ${others.join(' or ')} only when the user explicitly asks for that agent.`);
  if (s.codex_enabled) parts.push('Codex: the local Codex agent is available through codex_exec…');
  if (s.pi_enabled) parts.push('Pi: the local Pi agent is available through pi_exec…');
  const reviewers = [s.codex_enabled && s.codex_review && 'Codex', s.pi_enabled && s.pi_review && 'Pi'].filter(Boolean);
  if (reviewers.length) parts.push(`Review: the user requires a review by ${reviewers.join(' and ')} before delivery…`);
  return parts.join('\n\n');
}
const frontName = (text: string) => /^---[\s\S]*?^name:\s*(.+)$/m.exec(text)?.[1]?.trim().replace(/^["']|["']$/g, '').toLowerCase().replace(/[^a-z0-9._-]+/g, '-') ?? '';
const frontDescription = (text: string) => /^description:\s*(.+)$/m.exec(text)?.[1]?.trim() ?? '';

export function previewNative(command: string, args?: Record<string, unknown>) {
  switch (command) {
    case 'snapshot':
      return { ...snapshot, settings: { ...snapshot.settings }, cloudflare: { ...snapshot.cloudflare } };
    case 'share_save': {
      const { id, ...input } = args?.share as Share & { id?: string };
      const existing = id ? shares.find(share => share.id === id) : undefined;
      const saved = { ...existing, ...input, id: existing?.id ?? 'share-' + Date.now(), created_at: existing?.created_at ?? new Date().toISOString(), expired: false } as Share;
      if (existing) Object.assign(existing, saved);
      else shares.push(saved);
      return saved;
    }
    case 'share_remove':
      shares.splice(shares.findIndex(share => share.id === args?.id), 1);
      return null;
    case 'share_token':
    case 'share_rotate':
      return 'preview-share-token';
    case 'save_settings':
      Object.assign(snapshot.settings, args?.settings);
      return null;
    case 'save_disk':
      snapshot.settings.disk_mode = Boolean(args?.enabled);
      snapshot.settings.disk_excludes = (args?.excludes as string[] | undefined) ?? [];
      return null;
    case 'save_auto_start':
      snapshot.settings.auto_start = Boolean(args?.enabled);
      return null;
    case 'save_agents':
      Object.assign(snapshot.settings, args?.agents);
      return null;
    case 'stop_server':
      Object.assign(snapshot, { server_running: false, tunnel_running: false, public_url: null });
      return null;
    case 'cloudflare_login':
      return new Promise(resolve => setTimeout(() => { snapshot.cloudflare.logged_in = true; resolve(null); }, 1200));
    case 'cloudflare_logout':
      snapshot.cloudflare = { logged_in: false, managed_tunnel: false };
      return null;
    case 'cloudflare_setup': {
      const hostname = String(args?.hostname ?? '').trim().toLowerCase();
      Object.assign(snapshot.settings, { tunnel_mode: 'named', tunnel_name: 'cloudmcp-' + hostname.replaceAll('.', '-'), public_url: 'https://' + hostname });
      snapshot.cloudflare.managed_tunnel = true;
      return { hostname };
    }
    case 'skill_list':
      return previewSkills.map(({ content: _content, ...skill }) => ({ ...skill }));
    case 'skill_read':
      return { content: previewSkills.find(s => s.name === args?.name)?.content ?? '' };
    case 'skill_toggle': {
      const skill = previewSkills.find(s => s.name === args?.name);
      if (skill) skill.enabled = Boolean(args?.enabled);
      return null;
    }
    case 'skill_save': {
      const content = String(args?.content ?? '');
      const existing = previewSkills.find(s => s.name === (args?.original ?? args?.name));
      if (existing) Object.assign(existing, { name: args?.name, content, description: frontDescription(content) });
      else previewSkills.push({ name: String(args?.name), content, description: frontDescription(content), enabled: true, files: [] });
      previewSkills.sort((a, b) => a.name.localeCompare(b.name));
      return args?.name;
    }
    case 'skill_remove':
      previewSkills.splice(previewSkills.findIndex(s => s.name === args?.name), 1);
      return null;
    case 'skill_parse': {
      const text = String(args?.text ?? '');
      return { name: frontName(text), description: frontDescription(text) };
    }
    case 'skill_import_sources':
      return [
        { source: 'Claude Code', path: '/Users/me/.claude/skills', skills: [
          { name: 'frontend-design', description: 'Create distinctive, production-grade frontend interfaces with high design quality.', path: '/Users/me/.claude/skills/frontend-design' },
          { name: 'webapp-testing', description: 'Toolkit for interacting with and testing local web applications using Playwright, with a description long enough to be truncated at the end of the row.', path: '/Users/me/.claude/skills/webapp-testing' },
          { name: 'pdf', description: 'Extract text and tables from PDFs, fill forms, merge and split documents.', path: '/Users/me/.claude/skills/pdf' },
        ] },
        { source: 'Codex', path: '/Users/me/.codex/skills', skills: [
          { name: 'codex-delegate', description: '把实施委派给本机 Codex 并验收。', path: '/Users/me/.codex/skills/codex-delegate' },
        ] },
      ];
    case 'skill_scan':
      return [{ name: 'my-skill', description: '从文件夹选择的 Skill。', path: String(args?.path) + '/my-skill' }];
    case 'skill_import': {
      const paths = (args?.paths as string[]) ?? [];
      const added = paths.map(path => {
        const base = path.split('/').pop() ?? 'skill';
        let name = base; let n = 2;
        while (previewSkills.some(s => s.name === name)) name = `${base}-${n++}`;
        previewSkills.push({ name, description: '导入的 Skill。', enabled: true, files: [], content: `---\nname: ${name}\ndescription: 导入的 Skill。\n---\n` });
        return name;
      });
      return added;
    }
    case 'prompts_get':
      return { default: previewDefault, custom: previewPrompt, appendix: previewAppendix() };
    case 'prompts_save': {
      const text = (args?.text as string | null)?.trim() || null;
      previewPrompt = text && text !== previewDefault ? text : null;
      return null;
    }
    case 'proxy_list':
      return proxyServers.map(server => ({ ...server }));
    case 'proxy_toggle': {
      const server = proxyServers.find(s => s.name === args?.name);
      if (server) server.enabled = Boolean(args?.enabled);
      return null;
    }
    case 'proxy_save': {
      const next = args?.server as ProxyServer;
      const index = proxyServers.findIndex(s => s.name === (args?.original ?? next.name));
      if (index >= 0) proxyServers[index] = next; else proxyServers.push(next);
      return null;
    }
    case 'proxy_remove':
      proxyServers.splice(proxyServers.findIndex(s => s.name === args?.name), 1);
      return null;
    case 'proxy_test':
      return new Promise(resolve => setTimeout(() => resolve({ server: args?.name, tools: ['read_file', 'write_file', 'list_directory'] }), 600));
    case 'proxy_import_sources':
      return [{ source: 'Pi', path: '~/.pi/agent/mcp.json', skipped: ['legacy（SSE 传输不支持）'], error: null, servers: [
        { name: 'github', enabled: true, transport: 'http', command: '', args: [], env: {}, cwd: '', url: 'https://api.githubcopilot.com/mcp/', headers: { Authorization: 'Bearer ${GITHUB_TOKEN}' }, description: '', source: 'Pi' },
        { name: 'filesystem', enabled: true, transport: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', '~/Projects'], env: {}, cwd: '', url: '', headers: {}, description: '', source: 'Pi' },
      ] }, { source: 'Claude Code', path: '/Users/me/.claude.json', skipped: [], error: null, servers: [
        { name: 'chrome-devtools', enabled: true, transport: 'stdio', command: '/Users/me/.local/share/mise/installs/node/22.11.0/bin/node', args: ['/Users/me/Software/tools/chrome-devtools-mcp/build/src/index.js', '--isolated', '--headless'], env: {}, cwd: '', url: '', headers: {}, description: '', source: 'Claude Code' },
      ] }, { source: 'Cursor', path: '~/.cursor/mcp.json', skipped: [], error: null, servers: [] }];
    case 'proxy_parse': {
      try {
        const value = JSON.parse(String(args?.text ?? ''));
        const entries = value.mcpServers ?? value.servers ?? value;
        const servers = Object.entries(entries as Record<string, Record<string, unknown>>).map(([name, entry]) => ({
          name, enabled: true, transport: entry.command ? 'stdio' : 'http', command: String(entry.command ?? ''),
          args: (entry.args as string[]) ?? [], env: {}, cwd: '', url: String(entry.url ?? ''), headers: {}, description: '', source: 'JSON',
        }));
        return { source: 'JSON', path: '', servers, skipped: [], error: servers.length ? null : '没有找到 MCP 服务器配置。' };
      } catch (error) {
        return { source: 'JSON', path: '', servers: [], skipped: [], error: `JSON 格式不正确：${String(error)}` };
      }
    }
    case 'proxy_import': {
      const servers = args?.servers as ProxyServer[];
      proxyServers.push(...servers);
      return servers.map(s => s.name);
    }
    case 'start_server':
      snapshot.server_running = true;
      return null;
    case 'execution_detail': {
      const run = runs.find(({ workspace, run_id }) => workspace === args?.workspace && run_id === args?.runId);
      if (!run) throw new Error('找不到执行记录');
      return run;
    }
    case 'dependencies':
      return dependencies;
    case 'portal_status':
      return previewPortal();
    case 'get_token':
      return 'cloudmcp-preview-token';
    default:
      throw new Error('预览模式不执行本机操作');
  }
}
