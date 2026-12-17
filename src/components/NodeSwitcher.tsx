import { useEffect, useRef, useState, type ReactNode } from 'react';
import { homeDir, join } from '@tauri-apps/api/path';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { ChevronsUpDown, FolderOpen, KeyRound, Laptop, Loader2, Pencil, Plus, Server, ShieldQuestion, Trash2 } from 'lucide-react';
import { toast } from 'sonner';
import { activeNode, desktop, forgetAcknowledgedUrl, native, switchNode } from '../lib/desktop';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Input } from './ui/input';
import { Label } from './ui/label';
import { SegmentedControl } from './ui/segmented-control';

type Auth = 'config' | 'password' | 'key';
interface Node {
  id: string; name: string; host: string; port?: number; user?: string; auth?: Auth; has_secret?: boolean; has_key?: boolean; key_path?: string; key_fingerprint?: string;
}
interface Probe { os: string; arch: string; version: string | null; cloudflared: boolean; latest: string }
interface Form {
  id: string; name: string; host: string; port: string; user: string; auth: Auth;
  /** A private key just pasted or read from a file; empty keeps the saved one. */
  key: string; secret: string; has_secret: boolean; has_key: boolean; key_fingerprint?: string;
}

const HOST_KEY = 'HOSTKEY:';
const message = (error: unknown) => String(error).replace(/^Error: /, '');
const authModes = [
  { value: 'password' as const, label: '密码' },
  { value: 'key' as const, label: '私钥' },
  { value: 'config' as const, label: 'SSH 配置', title: '使用 ~/.ssh/config、ssh-agent 和默认密钥' },
];
const blank: Form = { id: '', name: '', host: '', port: '', user: 'root', auth: 'password', key: '', secret: '', has_secret: false, has_key: false };

/** `user@host:port`, leaving out what SSH defaults to. */
export function nodeAddress(node: Node) {
  return `${node.user ? `${node.user}@` : ''}${node.host}${node.port && node.port !== 22 ? `:${node.port}` : ''}`;
}

export function NodeSwitcher() {
  const [nodes, setNodes] = useState<Node[]>([]);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (desktop) native<Node[]>('node_list').then(setNodes).catch(() => {});
  }, [open]);
  const current = nodes.find(node => node.id === activeNode);
  if (!desktop) return null;
  return <div className="px-3.5 pb-1 pt-2">
    <button type="button" className="sidebar-nav-item" data-node-switcher onClick={() => setOpen(true)}
      title="切换要管理的设备">
      <span className="sidebar-nav-icon" aria-hidden="true">{activeNode ? <Server size={15} /> : <Laptop size={15} />}</span>
      <span className="min-w-0 flex-1">
        <span className="block dash-truncate">{activeNode ? current?.name ?? '远程节点' : '本机'}</span>
        <span className="block dash-truncate text-[11px] text-muted-foreground">{activeNode ? current ? nodeAddress(current) : '' : '这台 Mac'}</span>
      </span>
      <ChevronsUpDown size={14} className="shrink-0 text-muted-foreground" />
    </button>
    {open && <NodesDialog nodes={nodes} setNodes={setNodes} onClose={() => setOpen(false)} />}
  </div>;
}

function NodesDialog({ nodes, setNodes, onClose }: { nodes: Node[]; setNodes: (nodes: Node[]) => void; onClose: () => void }) {
  const [busy, setBusy] = useState<string | null>(null);
  const [probes, setProbes] = useState<Record<string, Probe | string>>({});
  const [form, setForm] = useState<Form | null>(nodes.length ? null : blank);

  const probe = (node: Node) => native<Probe>('node_probe', { node })
    .then(result => setProbes(current => ({ ...current, [node.id]: result })))
    .catch(error => setProbes(current => ({
      ...current,
      [node.id]: message(error).startsWith(HOST_KEY) ? '主机指纹未确认，请编辑节点后重新连接' : message(error),
    })));
  useEffect(() => {
    for (const node of nodes) if (probes[node.id] === undefined) void probe(node);
  }, [nodes]); // eslint-disable-line react-hooks/exhaustive-deps
  // Every node needs cloudflared for its public address: add it once on its own when it is missing.
  const autoInstalled = useRef(new Set<string>());
  useEffect(() => {
    if (busy) return;
    const node = nodes.find(n => {
      const result = probes[n.id];
      return typeof result === 'object' && result.version && !result.cloudflared && !autoInstalled.current.has(n.id);
    });
    if (!node) return;
    autoInstalled.current.add(node.id);
    void install(node);
  }, [probes, busy]); // eslint-disable-line react-hooks/exhaustive-deps

  const install = async (node: Node) => {
    setBusy(node.id);
    try {
      const result = await native<{ version: string }>('node_install', { id: node.id });
      toast.success(`${node.name} 已安装 CloudMCP ${result.version}`);
      setProbes(current => ({ ...current, [node.id]: { ...(current[node.id] as Probe), version: result.version, cloudflared: true } }));
    } catch (error) {
      toast.error(message(error));
    } finally {
      setBusy(null);
    }
  };
  const installKey = async (node: Node) => {
    setBusy(node.id);
    try {
      const updated = await native<Node>('node_install_key', { id: node.id });
      setNodes(nodes.map(n => n.id === node.id ? updated : n));
      toast.success(`${node.name} 已改为密钥登录，已删除保存的密码`);
    } catch (error) {
      toast.error(message(error));
    } finally {
      setBusy(null);
    }
  };
  const remove = async (node: Node) => {
    try {
      await native('node_remove', { id: node.id });
      setNodes(nodes.filter(n => n.id !== node.id));
      forgetAcknowledgedUrl(node.id);
      if (activeNode === node.id) switchNode(null);
    } catch (error) {
      toast.error(message(error));
    }
  };
  const saved = (node: Node, result: Probe, isNew: boolean) => {
    setProbes(current => ({ ...current, [node.id]: result }));
    // The same node now reaching another machine has another tunnel; renaming it does not.
    const before = nodes.find(n => n.id === node.id);
    if (before && (before.host !== node.host || before.port !== node.port || before.user !== node.user)) {
      forgetAcknowledgedUrl(node.id);
    }
    setNodes(isNew ? [...nodes, node] : nodes.map(n => n.id === node.id ? node : n));
    setForm(null);
    if (isNew && !result.version) void install(node);
  };

  return <Dialog open onOpenChange={next => { if (!next && !busy) onClose(); }}>
    <DialogContent data-nodes-dialog className="max-h-[calc(100vh-3rem)] max-w-lg grid-cols-[minmax(0,1fr)] overflow-y-auto">
      <DialogHeader>
        <DialogTitle>设备</DialogTitle>
        <DialogDescription>在本机和远程 Linux 节点之间切换，所有页面作用于所选设备。远程节点通过 SSH 管理。</DialogDescription>
      </DialogHeader>
      <ul className="h1-group divide-y divide-border/60">
        <NodeRow icon={<Laptop size={15} />} name="本机" detail="这台 Mac" selected={!activeNode} onSelect={() => switchNode(null)} />
        {nodes.map(node => {
          const result = probes[node.id];
          const info = result === undefined ? '连接中…'
            : typeof result === 'string' ? result
            : !result.version ? `${result.arch} · 未安装 CloudMCP`
            : `${result.arch} · v${result.version}${result.cloudflared ? '' : ' · 缺少 cloudflared'}`;
          const ready = typeof result === 'object' && !!result.version;
          const outdated = typeof result === 'object' && result.version && result.version !== result.latest;
          return <NodeRow key={node.id} icon={<Server size={15} />} name={node.name} detail={`${nodeAddress(node)} · ${info}`}
            selected={activeNode === node.id} onSelect={ready ? () => switchNode(node.id) : undefined}
            actions={<>
              {typeof result === 'object' && (!result.version || outdated || !result.cloudflared) && <Button size="sm" variant="outline" disabled={!!busy}
                onClick={() => { void install(node); }}>
                {busy === node.id && <Loader2 className="animate-spin" />}{!result.version ? '安装' : outdated ? `升级到 v${result.latest}` : '安装 cloudflared'}
              </Button>}
              {node.auth === 'password' && typeof result === 'object' && <Button size="icon-sm" variant="ghost" disabled={!!busy}
                title="安装 CloudMCP 专用公钥，改为免密登录" aria-label={`为 ${node.name} 配置免密登录`}
                onClick={() => { void installKey(node); }}><KeyRound /></Button>}
              <Button size="icon-sm" variant="ghost" disabled={!!busy} aria-label={`编辑 ${node.name}`}
                onClick={() => setForm(toForm(node))}><Pencil /></Button>
              <Button size="icon-sm" variant="ghost-destructive" disabled={!!busy} aria-label={`移除 ${node.name}`}
                onClick={() => { void remove(node); }}><Trash2 /></Button>
            </>} />;
        })}
      </ul>
      {form
        ? <NodeForm key={form.id || 'new'} initial={form} busy={busy} setBusy={setBusy} onSaved={saved} onCancel={nodes.length ? () => setForm(null) : undefined} />
        : <div className="flex justify-end">
          <Button variant="outline" disabled={!!busy} onClick={() => setForm(blank)}><Plus />添加节点</Button>
        </div>}
    </DialogContent>
  </Dialog>;
}

function toForm(node: Node): Form {
  return {
    id: node.id, name: node.name, host: node.host, port: node.port ? String(node.port) : '', user: node.user ?? '',
    auth: node.auth ?? 'config', key: '', secret: '', has_secret: !!node.has_secret,
    has_key: !!(node.has_key || node.key_path), key_fingerprint: node.key_fingerprint,
  };
}

function NodeForm({ initial, busy, setBusy, onSaved, onCancel }: {
  initial: Form; busy: string | null; setBusy: (busy: string | null) => void;
  onSaved: (node: Node, probe: Probe, isNew: boolean) => void; onCancel?: () => void;
}) {
  const [form, setForm] = useState(initial);
  const [hosts, setHosts] = useState<string[]>([]);
  const [keyFile, setKeyFile] = useState<string | null>(null);
  const [hostKey, setHostKey] = useState<{ fingerprint: string; then: 'test' | 'save' } | null>(null);
  const [tested, setTested] = useState<string | null>(null);
  useEffect(() => {
    native<string[]>('ssh_hosts').then(setHosts).catch(() => {});
  }, []);
  const set = <K extends keyof Form>(key: K, value: Form[K]) => {
    setForm(current => ({ ...current, [key]: value }));
    setTested(null);
  };

  const editing = !!form.id;
  const direct = form.auth !== 'config';
  const port = form.port.trim() ? Number(form.port) : undefined;
  const invalid = !form.host.trim()
    || (port !== undefined && (!Number.isInteger(port) || port < 1 || port > 65535))
    || (form.auth === 'password' && !form.secret && !(form.has_secret && initial.auth === 'password'))
    || (form.auth === 'key' && !form.key.trim() && !(form.has_key && initial.auth === 'key'));

  const target = (fingerprint?: string) => ({
    id: form.id, name: form.name, host: form.host.trim(), port: direct ? port : undefined, user: direct ? form.user.trim() || undefined : undefined,
    auth: form.auth, key: form.auth === 'key' && form.key.trim() ? form.key : undefined,
    secret: direct && form.secret ? form.secret : undefined, host_key: fingerprint,
  });

  const run = async (action: 'test' | 'save', fingerprint?: string) => {
    setBusy('form');
    setHostKey(null);
    try {
      const probe = await native<Probe>('node_probe', { node: target(fingerprint) });
      if (probe.os !== 'Linux') throw new Error(`${form.host} 不是 Linux 主机（${probe.os || '未知系统'}）`);
      if (action === 'test') {
        setTested(`连接成功：${probe.arch}${probe.version ? ` · CloudMCP v${probe.version}` : ' · 未安装 CloudMCP'}`);
        return;
      }
      const node = await native<Node>('node_save', { node: target() });
      onSaved(node, probe, !editing);
    } catch (error) {
      const text = message(error);
      if (text.startsWith(HOST_KEY)) setHostKey({ fingerprint: text.slice(HOST_KEY.length).trim(), then: action });
      else toast.error(text);
    } finally {
      setBusy(null);
    }
  };
  const pickKey = async () => {
    const sshDir = await homeDir().then(home => join(home, '.ssh')).catch(() => undefined);
    const path = await openDialog({ title: '选择私钥文件', multiple: false, directory: false, defaultPath: sshDir })
      .catch(() => null);
    if (typeof path !== 'string') return;
    try {
      set('key', await native<string>('ssh_key_read', { path }));
      setKeyFile(path.split('/').pop() ?? path);
    } catch (error) {
      toast.error(message(error));
    }
  };

  const locked = !!busy;
  const secretKept = form.has_secret && initial.auth === form.auth;
  const keyKept = form.has_key && initial.auth === 'key' && !form.key.trim();
  return <form className="h1-group space-y-3 p-3" data-node-form
    onSubmit={event => { event.preventDefault(); if (!locked && !invalid) void run('save'); }}>
    <div className="flex items-center justify-between gap-3">
      <span className="text-sm font-medium">{editing ? `编辑 ${initial.name}` : '添加节点'}</span>
      <SegmentedControl label="登录方式" value={form.auth} options={authModes} disabled={locked} className="dash-segments"
        onChange={value => { set('auth', value); set('secret', ''); }} />
    </div>
    {direct
      ? <div className="grid grid-cols-[1fr_88px] gap-2">
        <Field id="node-host" label="主机 / IP">
          <Input id="node-host" placeholder="192.168.1.10 或 example.com" value={form.host} disabled={locked}
            autoCapitalize="off" autoCorrect="off" spellCheck={false} onChange={event => set('host', event.target.value)} />
        </Field>
        <Field id="node-port" label="端口">
          <Input id="node-port" inputMode="numeric" placeholder="22" value={form.port} disabled={locked}
            onChange={event => set('port', event.target.value.replace(/\D/g, '').slice(0, 5))} />
        </Field>
      </div>
      : <Field id="node-host" label="SSH 主机">
        <Input id="node-host" list="node-ssh-hosts" placeholder="~/.ssh/config 中的别名，或 user@host" value={form.host}
          disabled={locked} autoCapitalize="off" spellCheck={false} onChange={event => set('host', event.target.value)} />
        <datalist id="node-ssh-hosts">{hosts.map(h => <option key={h} value={h} />)}</datalist>
      </Field>}
    {direct && <Field id="node-user" label="用户名">
      <Input id="node-user" placeholder="root" value={form.user} disabled={locked} autoCapitalize="off" spellCheck={false}
        onChange={event => set('user', event.target.value)} />
    </Field>}
    {form.auth === 'key' && <Field id="node-key" label="私钥">
      <textarea id="node-key" rows={4} value={form.key} disabled={locked} spellCheck={false} autoComplete="off"
        autoCapitalize="off" autoCorrect="off" data-node-key
        className="block w-full resize-y rounded-md border border-input bg-transparent px-3 py-2 font-mono text-[11px] leading-snug shadow-xs outline-none placeholder:font-sans placeholder:text-xs placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-50"
        placeholder={keyKept ? '已保存，粘贴或选择新私钥可替换' : '粘贴私钥内容（-----BEGIN OPENSSH PRIVATE KEY----- …）'}
        onChange={event => { set('key', event.target.value); setKeyFile(null); }} />
      <div className="flex items-center justify-between gap-2">
        <span className="min-w-0 dash-truncate text-xs text-muted-foreground select-text">
          {form.key.trim() ? keyFile ? `已读取 ${keyFile}` : '' : keyKept ? `已保存 ${form.key_fingerprint ?? ''}` : ''}
        </span>
        <div className="flex shrink-0 gap-1">
          {form.key && <Button type="button" variant="ghost" size="sm" disabled={locked}
            onClick={() => { set('key', ''); setKeyFile(null); }}>清空</Button>}
          <Button type="button" variant="outline" size="sm" disabled={locked} onClick={() => { void pickKey(); }}>
            <FolderOpen />从文件读取
          </Button>
        </div>
      </div>
    </Field>}
    {direct && <Field id="node-secret" label={form.auth === 'password' ? '密码' : '私钥口令（没有可留空）'}>
      <Input id="node-secret" type="password" autoComplete="off" value={form.secret} disabled={locked}
        placeholder={secretKept ? '已保存，留空则不变' : ''} onChange={event => set('secret', event.target.value)} />
    </Field>}
    <Field id="node-name" label="名称（可选）">
      <Input id="node-name" maxLength={40} value={form.name} disabled={locked} onChange={event => set('name', event.target.value)} />
    </Field>
    {hostKey && <div className="space-y-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs leading-relaxed" data-host-key>
      <div className="flex items-center gap-1.5 font-medium"><ShieldQuestion size={14} />首次连接，请核对主机指纹</div>
      <p className="font-mono break-all select-text">{hostKey.fingerprint}</p>
      <p className="text-muted-foreground">可在服务器上执行 ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub 对照。确认后会写入 ~/.ssh/known_hosts。</p>
      <div className="flex justify-end gap-2">
        <Button type="button" size="sm" variant="ghost" onClick={() => setHostKey(null)}>取消</Button>
        <Button type="button" size="sm" onClick={() => { void run(hostKey.then, hostKey.fingerprint.split(' ').pop()); }}>信任并继续</Button>
      </div>
    </div>}
    {tested && <p className="text-xs text-emerald-600 dark:text-emerald-400" data-node-tested>{tested}</p>}
    <p className="text-xs leading-relaxed text-muted-foreground">
      {form.auth === 'password' ? '密码保存在本机 CloudMCP 数据目录（权限 600，与 ~/.ssh 相同）。添加后可一键安装专用公钥，改为免密登录。'
        : form.auth === 'key' ? '私钥和口令保存在本机 CloudMCP 数据目录（权限 600，与 ~/.ssh 相同），之后不再依赖原文件。'
        : '使用 ~/.ssh/config、ssh-agent 和默认密钥登录。'}
      {!editing && ' 会自动下载与本机相同版本的 CloudMCP 和 cloudflared（缺哪个装哪个），并以 systemd 用户服务常驻。'}
    </p>
    <div className="flex justify-end gap-2">
      {onCancel && <Button type="button" variant="ghost" disabled={locked} onClick={onCancel}>取消</Button>}
      <Button type="button" variant="outline" disabled={locked || invalid} onClick={() => { void run('test'); }}>
        {busy === 'form' && <Loader2 className="animate-spin" />}测试连接
      </Button>
      <Button type="submit" disabled={locked || invalid}>
        {editing ? '保存' : <><Plus />添加节点</>}
      </Button>
    </div>
  </form>;
}

function Field({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return <div className="space-y-1.5">
    <Label htmlFor={id}>{label}</Label>
    {children}
  </div>;
}

function NodeRow({ icon, name, detail, selected, onSelect, actions }: {
  icon: ReactNode; name: string; detail: string; selected: boolean; onSelect?: () => void; actions?: ReactNode;
}) {
  return <li className="flex items-center gap-2 px-2 py-1.5">
    <button type="button" className="sidebar-nav-item min-w-0 flex-1" data-selected={selected || undefined}
      disabled={!onSelect} onClick={onSelect}>
      <span className="sidebar-nav-icon" aria-hidden="true">{icon}</span>
      <span className="min-w-0 flex-1">
        <span className="block dash-truncate">{name}</span>
        <span className="block dash-truncate text-[11px] font-normal text-muted-foreground select-text">{detail}</span>
      </span>
    </button>
    {actions}
  </li>;
}
