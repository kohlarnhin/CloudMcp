import { useEffect, useState, type ReactNode } from 'react';
import { ChevronsUpDown, Laptop, Loader2, Plus, Server, Trash2 } from 'lucide-react';
import { toast } from 'sonner';
import { activeNode, desktop, native, switchNode } from '../lib/desktop';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Input } from './ui/input';
import { Label } from './ui/label';

interface Node { id: string; name: string; host: string }
interface Probe { os: string; arch: string; version: string | null; cloudflared: boolean; latest: string }

const message = (error: unknown) => String(error).replace(/^Error: /, '');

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
        <span className="block dash-truncate text-[11px] text-muted-foreground">{activeNode ? current?.host ?? '' : '这台 Mac'}</span>
      </span>
      <ChevronsUpDown size={14} className="shrink-0 text-muted-foreground" />
    </button>
    {open && <NodesDialog nodes={nodes} setNodes={setNodes} onClose={() => setOpen(false)} />}
  </div>;
}

function NodesDialog({ nodes, setNodes, onClose }: { nodes: Node[]; setNodes: (nodes: Node[]) => void; onClose: () => void }) {
  const [hosts, setHosts] = useState<string[]>([]);
  const [host, setHost] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const [probes, setProbes] = useState<Record<string, Probe | string>>({});

  useEffect(() => { native<string[]>('ssh_hosts').then(setHosts).catch(() => {}); }, []);
  useEffect(() => {
    for (const node of nodes) {
      if (probes[node.id] !== undefined) continue;
      native<Probe>('node_probe', { host: node.host })
        .then(probe => setProbes(current => ({ ...current, [node.id]: probe })))
        .catch(error => setProbes(current => ({ ...current, [node.id]: message(error) })));
    }
  }, [nodes]); // eslint-disable-line react-hooks/exhaustive-deps

  const install = async (node: Node) => {
    setBusy(node.id);
    try {
      const result = await native<{ version: string }>('node_install', { host: node.host });
      toast.success(`${node.name} 已安装 CloudMCP ${result.version}`);
      setProbes(current => ({ ...current, [node.id]: { ...(current[node.id] as Probe), version: result.version } }));
    } catch (error) {
      toast.error(message(error));
    } finally {
      setBusy(null);
    }
  };
  const add = async () => {
    setBusy('add');
    try {
      const probe = await native<Probe>('node_probe', { host });
      if (probe.os !== 'Linux') throw new Error(`${host} 不是 Linux 主机（${probe.os || '未知系统'}）`);
      const node = await native<Node>('node_save', { node: { id: '', name, host } });
      setProbes(current => ({ ...current, [node.id]: probe }));
      setNodes([...nodes, node]);
      setHost('');
      setName('');
      if (!probe.version) await install(node);
    } catch (error) {
      toast.error(message(error));
    } finally {
      setBusy(current => current === 'add' ? null : current);
    }
  };
  const remove = async (node: Node) => {
    try {
      await native('node_remove', { id: node.id });
      setNodes(nodes.filter(n => n.id !== node.id));
      if (activeNode === node.id) switchNode(null);
    } catch (error) {
      toast.error(message(error));
    }
  };

  return <Dialog open onOpenChange={next => { if (!next && !busy) onClose(); }}>
    <DialogContent data-nodes-dialog className="max-w-lg">
      <DialogHeader>
        <DialogTitle>设备</DialogTitle>
        <DialogDescription>在本机和远程 Linux 节点之间切换，所有页面作用于所选设备。远程节点通过 SSH 管理。</DialogDescription>
      </DialogHeader>
      <ul className="h1-group divide-y divide-border/60">
        <NodeRow icon={<Laptop size={15} />} name="本机" detail="这台 Mac" selected={!activeNode} onSelect={() => switchNode(null)} />
        {nodes.map(node => {
          const probe = probes[node.id];
          const info = probe === undefined ? '连接中…'
            : typeof probe === 'string' ? probe
            : !probe.version ? `${probe.arch} · 未安装 CloudMCP`
            : `${probe.arch} · v${probe.version}${probe.cloudflared ? '' : ' · 缺少 cloudflared'}`;
          const ready = typeof probe === 'object' && !!probe.version;
          const outdated = typeof probe === 'object' && probe.version && probe.version !== probe.latest;
          return <NodeRow key={node.id} icon={<Server size={15} />} name={node.name} detail={`${node.host} · ${info}`}
            selected={activeNode === node.id} onSelect={ready ? () => switchNode(node.id) : undefined}
            actions={<>
              {typeof probe === 'object' && (!probe.version || outdated) && <Button size="sm" variant="outline" disabled={!!busy}
                onClick={() => { void install(node); }}>
                {busy === node.id && <Loader2 className="animate-spin" />}{probe.version ? `升级到 v${probe.latest}` : '安装'}
              </Button>}
              <Button size="icon-sm" variant="ghost-destructive" disabled={!!busy} aria-label={`移除 ${node.name}`}
                onClick={() => { void remove(node); }}><Trash2 /></Button>
            </>} />;
        })}
      </ul>
      <form className="h1-group space-y-3 p-3" onSubmit={event => { event.preventDefault(); if (!busy && host.trim()) void add(); }}>
        <div className="space-y-1.5">
          <Label htmlFor="node-host">SSH 主机</Label>
          <Input id="node-host" list="node-ssh-hosts" placeholder="~/.ssh/config 中的别名，或 user@host" value={host}
            disabled={!!busy} onChange={event => setHost(event.target.value)} />
          <datalist id="node-ssh-hosts">{hosts.map(h => <option key={h} value={h} />)}</datalist>
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="node-name">名称（可选）</Label>
          <Input id="node-name" maxLength={40} value={name} disabled={!!busy} onChange={event => setName(event.target.value)} />
        </div>
        <p className="text-xs leading-relaxed text-muted-foreground">需要已配置 SSH 密钥登录（ssh-copy-id）。未安装时会自动下载与本机相同版本的 CloudMCP（x86_64 / arm64）和 cloudflared，并以 systemd 用户服务常驻。</p>
        <div className="flex justify-end">
          <Button type="submit" disabled={!!busy || !host.trim()}>
            {busy === 'add' ? <Loader2 className="animate-spin" /> : <Plus />}{busy === 'add' ? '连接中…' : '添加节点'}
          </Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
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
