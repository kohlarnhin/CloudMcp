import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react';
import { Download, Loader2, Pencil, Plug, Plus, RefreshCw, Trash2, X } from 'lucide-react';
import { toast } from 'sonner';
import { desktop, native, preview } from '../lib/desktop';
import { emptyProxyServer } from '../lib/proxy';
import type { ImportSource, ProxyServer } from '../types';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Empty, EmptyDescription, EmptyTitle } from './ui/empty';
import { Input } from './ui/input';
import { SegmentedControl } from './ui/segmented-control';
import { Switch } from './ui/switch';

const transports = [
  { value: 'stdio', label: 'STDIO（命令行进程）' },
  { value: 'http', label: 'HTTP（远程 URL）' },
] as const;
const textarea = 'proxy-field block w-full resize-none select-text px-3 py-2 font-mono text-xs leading-5 outline-none placeholder:text-[var(--h1-label)]';

const targetOf = (server: ProxyServer) => server.transport === 'stdio' ? [server.command, ...server.args].join(' ') : server.url;

/** A field in the codex-portal style: label on top with an optional hint on the right. */
export function Field({ id, label, hint, required, action, children }: {
  id?: string;
  label: string;
  hint?: string;
  required?: boolean;
  action?: ReactNode;
  children: ReactNode;
}) {
  return <div>
    <div className="mb-1.5 flex items-center justify-between gap-3">
      <label htmlFor={id} className="text-[13px] font-medium text-foreground">
        {label}{required && <span className="ml-0.5 text-destructive">*</span>}
      </label>
      {action ?? (hint && <span className="proxy-hint">{hint}</span>)}
    </div>
    {children}
  </div>;
}

type Pair = { id: number; key: string; value: string };
let pairId = 0;
const toPairs = (entries: Record<string, string>): Pair[] => Object.entries(entries).map(([key, value]) => ({ id: ++pairId, key, value }));
const fromPairs = (pairs: Pair[]) => Object.fromEntries(pairs.filter(p => p.key.trim()).map(p => [p.key.trim(), p.value.trim()]));

/** KEY | VALUE rows with add and remove, like codex-portal's environment editor. */
function PairsEditor({ label, keyPlaceholder, valuePlaceholder, pairs, disabled, onChange }: {
  label: string;
  keyPlaceholder: string;
  valuePlaceholder: string;
  pairs: Pair[];
  disabled: boolean;
  onChange: (pairs: Pair[]) => void;
}) {
  const edit = (id: number, patch: Partial<Pair>) => onChange(pairs.map(p => p.id === id ? { ...p, ...patch } : p));
  return <Field label={label} action={<button type="button" className="h1-tag" disabled={disabled}
    onClick={() => onChange([...pairs, { id: ++pairId, key: '', value: '' }])}><Plus size={11} strokeWidth={2.5} aria-hidden="true" />添加</button>}>
    <div className="space-y-1.5">
      {pairs.length === 0 && <div className="proxy-pairs-empty">暂无{label}</div>}
      {pairs.map(pair => <div key={pair.id} className="proxy-field flex items-center overflow-hidden">
        <input aria-label={`${label}名`} value={pair.key} disabled={disabled} placeholder={keyPlaceholder}
          className="w-2/5 min-w-0 bg-transparent px-2.5 py-1.5 font-mono text-xs font-medium outline-none placeholder:text-[var(--h1-label)]"
          onChange={event => edit(pair.id, { key: event.target.value })} />
        <span className="h-4 w-px shrink-0 bg-[var(--h1-line)]" aria-hidden="true" />
        <input aria-label={`${label}值`} value={pair.value} disabled={disabled} placeholder={valuePlaceholder}
          className="min-w-0 flex-1 bg-transparent px-2.5 py-1.5 font-mono text-xs outline-none placeholder:text-[var(--h1-label)]"
          onChange={event => edit(pair.id, { value: event.target.value })} />
        <button type="button" aria-label="删除" disabled={disabled} className="px-2.5 py-1.5 text-[var(--h1-label)] hover:text-destructive"
          onClick={() => onChange(pairs.filter(p => p.id !== pair.id))}><X size={13} aria-hidden="true" /></button>
      </div>)}
    </div>
  </Field>;
}

function EditorDialog({ initial, onClose, onSaved }: {
  initial: ProxyServer | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [server, setServer] = useState<ProxyServer>(initial ?? emptyProxyServer());
  const [args, setArgs] = useState((initial?.args ?? []).join('\n'));
  const [env, setEnv] = useState(() => toPairs(initial?.env ?? {}));
  const [headers, setHeaders] = useState(() => toPairs(initial?.headers ?? {}));
  const [saving, setSaving] = useState(false);
  const set = <K extends keyof ProxyServer>(key: K, value: ProxyServer[K]) => setServer(current => ({ ...current, [key]: value }));
  const stdio = server.transport === 'stdio';

  const save = async () => {
    setSaving(true);
    try {
      const next: ProxyServer = {
        ...server,
        args: args.split('\n').map(line => line.trim()).filter(Boolean),
        env: fromPairs(env),
        headers: fromPairs(headers),
      };
      await native('proxy_save', { server: next, original: initial?.name ?? null });
      toast.success(initial ? '已保存' : '已添加');
      onSaved();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  return <Dialog open onOpenChange={open => { if (!open && !saving) onClose(); }}>
    <DialogContent className="proxy-dialog flex max-w-[500px] flex-col gap-4 p-6" hideClose={saving} data-proxy-editor>
      <DialogHeader>
        <DialogTitle>{initial ? '编辑 MCP 服务器' : '新增 MCP 服务器'}</DialogTitle>
        <DialogDescription>值里可用 {'${变量}'} 引用登录 shell 的环境变量，以 ! 开头表示取命令输出。</DialogDescription>
      </DialogHeader>
      <form id="proxy-editor-form" className="proxy-dialog-body space-y-4" onSubmit={event => { event.preventDefault(); if (!saving) void save(); }}>
        <Field id="proxy-name" label="服务器名称" hint="远端用它指定服务器" required>
          <Input id="proxy-name" required autoFocus={!initial} value={server.name} maxLength={48} disabled={saving} placeholder="例如 context7、filesystem"
            onChange={event => set('name', event.target.value)} className="proxy-field font-mono text-xs" />
        </Field>
        <Field label="通信协议">
          <SegmentedControl label="通信协议" value={server.transport} options={transports} disabled={saving}
            className="proxy-transport" onChange={value => set('transport', value)} />
        </Field>
        {stdio ? <>
          <Field id="proxy-command" label="执行命令" hint="可执行文件或脚本" required>
            <Input id="proxy-command" required value={server.command} disabled={saving} placeholder="例如 npx 或 /usr/local/bin/node"
              onChange={event => set('command', event.target.value)} className="proxy-field font-mono text-xs" />
          </Field>
          <Field id="proxy-args" label="命令参数" hint="每行一个参数">
            <textarea id="proxy-args" className={textarea} value={args} disabled={saving} rows={3}
              placeholder={'-y\n@upstash/context7-mcp@latest'} onChange={event => setArgs(event.target.value)} />
          </Field>
          <PairsEditor label="环境变量" keyPlaceholder="KEY" valuePlaceholder="VALUE 或 ${VAR}" pairs={env} disabled={saving} onChange={setEnv} />
          <Field id="proxy-cwd" label="工作目录" hint="留空为主目录">
            <Input id="proxy-cwd" value={server.cwd} disabled={saving} placeholder="~"
              onChange={event => set('cwd', event.target.value)} className="proxy-field font-mono text-xs" />
          </Field>
        </> : <>
          <Field id="proxy-url" label="服务 URL" hint="Streamable HTTP，不支持 SSE" required>
            <Input id="proxy-url" required type="url" value={server.url} disabled={saving} placeholder="https://example.com/mcp"
              onChange={event => set('url', event.target.value)} className="proxy-field font-mono text-xs" />
          </Field>
          <PairsEditor label="请求头" keyPlaceholder="Name" valuePlaceholder="Bearer ${TOKEN}" pairs={headers} disabled={saving} onChange={setHeaders} />
        </>}
        <Field id="proxy-description" label="说明" hint="远端选择服务器时会看到">
          <Input id="proxy-description" value={server.description} maxLength={300} disabled={saving} placeholder="一句话说明用途"
            onChange={event => set('description', event.target.value)} className="proxy-field text-xs" />
        </Field>
      </form>
      <div className="proxy-dialog-footer">
        <Button type="button" variant="outline" size="sm" disabled={saving} onClick={onClose}>取消</Button>
        <Button type="submit" size="sm" form="proxy-editor-form" disabled={saving} className="min-w-[84px]">{saving && <Loader2 className="animate-spin" />}{initial ? '保存配置' : '添加'}</Button>
      </div>
    </DialogContent>
  </Dialog>;
}

/** A selectable server in the import list; long commands and paths are cut with an ellipsis. */
function ImportRow({ server, checked, renamed, onToggle }: {
  server: ProxyServer;
  checked: boolean;
  renamed: boolean;
  onToggle: () => void;
}) {
  const target = targetOf(server);
  return <label className="proxy-import-row" data-import-server={server.name}>
    <input type="checkbox" className="size-4 shrink-0 accent-[hsl(var(--primary))]" checked={checked} onChange={onToggle} />
    <span className="min-w-0 flex-1">
      <span className="flex min-w-0 items-center gap-2">
        <span className="dash-truncate text-sm font-medium">{server.name}</span>
        <span className="dash-kind">{server.transport === 'stdio' ? 'stdio' : 'HTTP'}</span>
        {renamed && <span className="dash-kind" title="已有同名服务器，导入后会加数字后缀">重名</span>}
      </span>
      <span className="proxy-row-target dash-truncate block font-mono" title={target}>{target}</span>
    </span>
  </label>;
}

function ImportList({ servers, skipped, error, selected, existing, onToggle, onToggleAll, empty }: {
  servers: ProxyServer[];
  skipped: string[];
  error: string | null;
  selected: Set<string>;
  existing: Set<string>;
  onToggle: (name: string) => void;
  onToggleAll: (all: boolean) => void;
  empty: string;
}) {
  const all = servers.length > 0 && servers.every(server => selected.has(server.name));
  return <div className="proxy-import-list">
    {servers.length > 1 && <label className="proxy-import-row proxy-import-all">
      <input type="checkbox" className="size-4 shrink-0 accent-[hsl(var(--primary))]" checked={all} onChange={() => onToggleAll(!all)} />
      <span className="text-xs text-muted-foreground">全选 {servers.length} 个</span>
    </label>}
    {error && <p className="proxy-import-note text-destructive">{error}</p>}
    {!error && servers.length === 0 && <p className="proxy-import-note">{empty}</p>}
    {servers.map(server => <ImportRow key={server.name} server={server} checked={selected.has(server.name)}
      renamed={existing.has(server.name)} onToggle={() => onToggle(server.name)} />)}
    {skipped.length > 0 && <p className="proxy-import-note">已跳过：{skipped.join('、')}</p>}
  </div>;
}

const importModes = [
  { value: 'client', label: '从客户端' },
  { value: 'json', label: '粘贴配置' },
] as const;
const jsonExample = `{
  "mcpServers": {
    "context7": {
      "command": "npx",
      "args": ["-y", "@upstash/context7-mcp"]
    }
  }
}`;

function ImportDialog({ existing, onClose, onImported }: {
  existing: ProxyServer[];
  onClose: () => void;
  onImported: () => void;
}) {
  const names = useMemo(() => new Set(existing.map(server => server.name)), [existing]);
  const [mode, setMode] = useState<'client' | 'json'>('client');
  const [sources, setSources] = useState<ImportSource[] | null>(null);
  const [source, setSource] = useState('');
  const [picked, setPicked] = useState<Record<string, Set<string>>>({});
  const [text, setText] = useState('');
  const [parsed, setParsed] = useState<ImportSource | null>(null);
  const [importing, setImporting] = useState(false);

  useEffect(() => {
    native<ImportSource[]>('proxy_import_sources').then(found => {
      setSources(found);
      setSource(found.find(s => s.servers.length > 0)?.source ?? found[0]?.source ?? '');
      setPicked(Object.fromEntries(found.map(s => [s.source, new Set(s.servers.filter(server => !names.has(server.name)).map(server => server.name))])));
      if (!found.some(s => s.servers.length > 0)) setMode('json');
    }).catch(error => { toast.error(String(error)); setSources([]); setMode('json'); });
  }, [names]);

  useEffect(() => {
    if (!text.trim()) { setParsed(null); return; }
    const timer = setTimeout(() => {
      native<ImportSource>('proxy_parse', { text }).then(result => {
        setParsed(result);
        setPicked(current => ({ ...current, JSON: new Set(result.servers.map(server => server.name)) }));
      }).catch(error => setParsed({ source: 'JSON', path: '', servers: [], skipped: [], error: String(error) }));
    }, 250);
    return () => clearTimeout(timer);
  }, [text]);

  const key = mode === 'json' ? 'JSON' : source;
  const current = mode === 'json' ? parsed : sources?.find(s => s.source === source) ?? null;
  const selected = picked[key] ?? new Set<string>();
  const update = (change: (set: Set<string>) => void) => setPicked(all => {
    const next = new Set(all[key] ?? []);
    change(next);
    return { ...all, [key]: next };
  });
  const chosen = mode === 'json'
    ? (parsed?.servers ?? []).filter(server => selected.has(server.name))
    : (sources ?? []).flatMap(s => s.servers.filter(server => picked[s.source]?.has(server.name)));

  const run = async () => {
    setImporting(true);
    try {
      const added = await native<string[]>('proxy_import', { servers: chosen });
      toast.success(`已导入 ${added.length} 个服务器`);
      onImported();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setImporting(false);
    }
  };

  return <Dialog open onOpenChange={open => { if (!open && !importing) onClose(); }}>
    <DialogContent className="proxy-dialog flex max-w-[560px] flex-col gap-4 p-6" hideClose={importing} data-proxy-import>
      <DialogHeader>
        <DialogTitle>导入 MCP 服务器</DialogTitle>
        <DialogDescription>从本机其他客户端的配置导入，或直接粘贴 JSON。同名服务器导入后会加数字后缀。</DialogDescription>
      </DialogHeader>
      <div className="proxy-dialog-body space-y-4">
        <SegmentedControl label="导入方式" value={mode} options={importModes} disabled={importing}
          className="dash-segments w-fit" onChange={value => setMode(value)} />

        {mode === 'client' ? (!sources
          ? <p className="flex items-center gap-2 py-6 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />正在读取配置…</p>
          : sources.length === 0
            ? <p className="py-6 text-sm text-muted-foreground">没有在本机找到 Pi、Claude Desktop、Claude Code、Cursor 或 Codex 的 MCP 配置，可以改用粘贴配置。</p>
            : <div className="space-y-3">
              <div className="flex flex-wrap gap-1.5" role="tablist" aria-label="导入来源">
                {sources.map(s => {
                  const count = picked[s.source]?.size ?? 0;
                  return <button key={s.source} type="button" role="tab" aria-selected={s.source === source}
                    className="proxy-source" data-import-source={s.source} onClick={() => setSource(s.source)}>
                    {s.source}<span className="proxy-source-count">{count ? `${count}/${s.servers.length}` : s.servers.length}</span>
                  </button>;
                })}
              </div>
              {current && <>
                <p className="settings-help dash-truncate px-1 font-mono" title={current.path}>{current.path}</p>
                <ImportList servers={current.servers} skipped={current.skipped} error={current.error} selected={selected} existing={names}
                  empty="这个客户端里没有可导入的服务器。"
                  onToggle={name => update(set => { if (set.has(name)) set.delete(name); else set.add(name); })}
                  onToggleAll={all => update(set => { set.clear(); if (all) current.servers.forEach(server => set.add(server.name)); })} />
              </>}
            </div>)
          : <div className="space-y-3">
            <textarea aria-label="MCP 配置" className={textarea + ' min-h-[180px] resize-y'} value={text} spellCheck={false} disabled={importing}
              placeholder={jsonExample} onChange={event => setText(event.target.value)} data-import-json />
            <p className="settings-help px-1">支持 Claude、Cursor 的 mcpServers，VS Code 的 servers，单个服务器对象，以及 Codex 的 [mcp_servers.*] TOML。</p>
            {parsed && <ImportList servers={parsed.servers} skipped={parsed.skipped} error={parsed.error} selected={selected} existing={names}
              empty="没有识别到服务器。"
              onToggle={name => update(set => { if (set.has(name)) set.delete(name); else set.add(name); })}
              onToggleAll={all => update(set => { set.clear(); if (all) parsed.servers.forEach(server => set.add(server.name)); })} />}
          </div>}
      </div>
      <div className="proxy-dialog-footer">
        <Button type="button" variant="outline" size="sm" disabled={importing} onClick={onClose}>取消</Button>
        <Button type="button" size="sm" className="min-w-[84px]" disabled={importing || chosen.length === 0} onClick={() => { void run(); }} data-proxy-import-run>
          {importing && <Loader2 className="animate-spin" />}{chosen.length ? `导入 ${chosen.length} 个` : '导入'}
        </Button>
      </div>
    </DialogContent>
  </Dialog>;
}

export function McpPage() {
  const [servers, setServers] = useState<ProxyServer[] | null>(null);
  const [editing, setEditing] = useState<ProxyServer | null | 'new'>(null);
  const [importing, setImporting] = useState(false);
  const [testing, setTesting] = useState<string | null>(null);
  const [tools, setTools] = useState<Record<string, string[]>>({});

  const refresh = useCallback(async () => {
    if (!desktop && !preview) { setServers([]); return; }
    try {
      setServers(await native<ProxyServer[]>('proxy_list'));
    } catch (error) {
      toast.error(String(error));
      setServers([]);
    }
  }, []);
  useEffect(() => { void refresh(); }, [refresh]);

  const toggle = async (server: ProxyServer, enabled: boolean) => {
    try {
      await native('proxy_toggle', { name: server.name, enabled });
      await refresh();
    } catch (error) {
      toast.error(String(error));
    }
  };
  const test = async (server: ProxyServer) => {
    setTesting(server.name);
    try {
      const result = await native<{ tools: string[] }>('proxy_test', { name: server.name });
      setTools(current => ({ ...current, [server.name]: result.tools }));
      toast.success(`${server.name} 连接成功，${result.tools.length} 个工具`);
      await refresh();
    } catch (error) {
      toast.error(`${server.name}：${String(error)}`);
    } finally {
      setTesting(null);
    }
  };
  const remove = async (server: ProxyServer) => {
    if (!window.confirm(`删除 MCP 服务器「${server.name}」？`)) return;
    try {
      await native('proxy_remove', { name: server.name });
      await refresh();
    } catch (error) {
      toast.error(String(error));
    }
  };
  const actions = <div className="flex items-center gap-2">
    <button type="button" className="h1-button" onClick={() => setImporting(true)} data-proxy-import-open>
      <Download size={13} aria-hidden="true" />导入
    </button>
    <button type="button" className="h1-button h1-button-primary" onClick={() => setEditing('new')} data-proxy-add>
      <Plus size={13} aria-hidden="true" />新增
    </button>
  </div>;

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>MCP 转发</h1>
        <p className="dash-page-description">把本机的 MCP 服务器转给远端 Agent，通过 proxy_list、proxy_tools、proxy_call 调用；远端新建会话后生效。</p>
      </div>
      {actions}
    </header>

    {servers === null ? <p className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />读取中…</p>
      : servers.length === 0 ? <Empty data-proxy-empty>
        <Plug className="size-7 text-muted-foreground" aria-hidden="true" />
        <EmptyTitle>还没有转发的 MCP 服务器</EmptyTitle>
        <EmptyDescription>可以手动新增，或从 Pi、Claude、Cursor、Codex 的配置导入。</EmptyDescription>
      </Empty>
        : <ul className="item-grid" aria-label="MCP 服务器">
          {servers.map(server => {
            const target = targetOf(server);
            const toolNames = Object.hasOwn(tools, server.name) ? tools[server.name] : undefined;
            return <li key={server.name} className="item-card" data-proxy-server={server.name} data-enabled={server.enabled}>
              <div className="item-card-head">
                <span className="h1-status-dot" data-tone={server.connected ? 'running' : undefined}
                  title={server.connected ? '已连接' : '未连接'} aria-hidden="true" />
                <span className="item-card-title dash-truncate" title={server.name}>{server.name}</span>
                <Switch checked={server.enabled} aria-label={`启用 ${server.name}`} onCheckedChange={value => { void toggle(server, value); }} />
              </div>
              <div className="item-card-tags">
                <span className="dash-kind">{server.transport === 'stdio' ? 'stdio' : 'HTTP'}</span>
                {server.source && <span className="dash-kind">{server.source}</span>}
                {toolNames && <span className="dash-kind">{toolNames.length} 个工具</span>}
              </div>
              <code className="item-card-code dash-truncate" title={target}>{target}</code>
              {server.description && <p className="item-card-desc" title={server.description}>{server.description}</p>}
              {toolNames && toolNames.length > 0 && <p className="item-card-desc" data-tools>工具：{toolNames.join('、')}</p>}
              <div className="item-card-foot">
                <button type="button" className="h1-tag" disabled={testing === server.name} onClick={() => { void test(server); }} data-proxy-test>
                  {testing === server.name ? <Loader2 size={12} className="animate-spin" aria-hidden="true" /> : <RefreshCw size={12} aria-hidden="true" />}测试
                </button>
                <span className="flex-1" />
                <Button type="button" variant="ghost" size="icon-sm" aria-label={`编辑 ${server.name}`} onClick={() => setEditing(server)}><Pencil /></Button>
                <Button type="button" variant="ghost" size="icon-sm" aria-label={`删除 ${server.name}`} onClick={() => { void remove(server); }}><Trash2 /></Button>
              </div>
            </li>;
          })}
        </ul>}

    <p className="directory-legend">转发的服务器以你的完整权限运行，不在命令沙箱内；stdio 服务器在首次调用时启动，闲置 10 分钟后关闭。</p>

    {editing && <EditorDialog initial={editing === 'new' ? null : editing} onClose={() => setEditing(null)}
      onSaved={() => { setEditing(null); void refresh(); }} />}
    {importing && servers && <ImportDialog existing={servers} onClose={() => setImporting(false)}
      onImported={() => { setImporting(false); void refresh(); }} />}
  </>;
}
