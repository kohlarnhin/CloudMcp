import { useState, type ReactNode } from 'react';
import { Cloud, Loader2, LogOut, Play, Settings2, Square, TriangleAlert } from 'lucide-react';
import { toast } from 'sonner';
import type { SnapshotAction } from '../hooks/useSnapshot';
import { clientConfig, localEndpoint, publicEndpoint, tunnelTone } from '../lib/connection';
import { acknowledgedUrlKey, activeNode, native } from '../lib/desktop';
import { runningCount } from '../lib/executions';
import type { Snapshot } from '../types';
import { CopyButton } from './CopyButton';

/**
 * The address the user last copied or acknowledged on this device. Comparing one node's address with
 * another's reported a change that never happened, so each device keeps its own.
 */
const PUBLIC_URL_KEY = acknowledgedUrlKey(activeNode);
// Before addresses were kept per device, every device shared this key, so its value may belong to
// any of them. Drop it rather than guess: the next copy or acknowledgement sets the new baseline.
try { localStorage.removeItem('cloudmcp.connection.last-public-url'); } catch { /* Nothing to drop. */ }

function readPublicUrl() {
  try { return localStorage.getItem(PUBLIC_URL_KEY); }
  catch { return null; }
}

function serviceStatus(data: Snapshot, addressChanged: boolean) {
  if (!data.server_running) {
    return { title: '离线', tone: 'idle', reason: '本机服务未启动。' };
  }

  const tunnel = tunnelTone(data);
  if (!data.tunnel_running || tunnel !== 'running') {
    if (data.tunnel_running && data.tunnel_error) {
      return { title: '隧道重连中', tone: 'warning', reason: data.tunnel_error };
    }
    const reason = data.tunnel_running ? '正在等待隧道分配公网地址。' : '连接隧道后可使用公网地址。';
    return { title: '隧道未连接', tone: data.tunnel_error ? 'error' : 'idle', reason: data.tunnel_error ?? reason };
  }

  return { title: addressChanged ? '在线，地址已变化' : '在线', tone: addressChanged ? 'warning' : 'running' };
}

function hostOf(url: string) {
  try { return url ? new URL(url).host : ''; } catch { return ''; }
}

function Tile({ label, value, detail, tone, mono, onClick }: {
  label: string;
  value: string;
  detail: string;
  tone?: string;
  mono?: boolean;
  onClick?: () => void;
}) {
  const body = <>
    <span className="status-tile-label">{tone !== undefined && <span className="h1-status-dot" data-tone={tone || undefined} aria-hidden="true" />}{label}</span>
    <span className="status-tile-value">{value}</span>
    <span className={'status-tile-detail dash-truncate' + (mono ? ' font-mono' : '')} title={detail}>{detail}</span>
  </>;
  return onClick
    ? <button type="button" className="status-tile" onClick={onClick}>{body}</button>
    : <div className="status-tile">{body}</div>;
}

function InfoRow({ label, children, action }: { label: string; children: ReactNode; action?: ReactNode }) {
  return <div className="status-info-row">
    <span className="status-info-label">{label}</span>
    <span className="status-info-value">{children}</span>
    {action}
  </div>;
}

export function StatusPage({ data, busy, action, refresh, onOpenSettings, onOpenExecutions }: {
  data: Snapshot;
  busy: string | null;
  action: SnapshotAction;
  refresh: () => Promise<void>;
  onOpenSettings: () => void;
  onOpenExecutions: () => void;
}) {
  const [account, setAccount] = useState<'login' | 'logout' | null>(null);
  const [lastUrl, setLastUrl] = useState(readPublicUrl);
  const publicUrl = data.public_url;
  const addressChanged = Boolean(publicUrl && lastUrl && publicUrl !== lastUrl);
  const status = serviceStatus(data, addressChanged);
  const online = data.server_running && data.tunnel_running && tunnelTone(data) === 'running';
  const publicAddress = online ? publicEndpoint(publicUrl) : null;
  const running = runningCount(data.executions);
  const serverAction = data.server_running ? 'stop_server' : 'start_server';
  const tunnelAction = data.tunnel_running ? 'stop_tunnel' : 'start_tunnel';

  const rememberPublicUrl = () => {
    if (!publicUrl) return;
    setLastUrl(publicUrl);
    try { localStorage.setItem(PUBLIC_URL_KEY, publicUrl); } catch { /* Keep the acknowledgement for this view. */ }
  };

  const cloudflare = data.cloudflare;
  const named = data.settings.tunnel_mode === 'named';
  const host = named ? hostOf(data.settings.public_url) : hostOf(publicUrl ?? '');
  const signIn = async (kind: 'login' | 'logout') => {
    setAccount(kind);
    try {
      await native(kind === 'login' ? 'cloudflare_login' : 'cloudflare_logout');
      if (kind === 'login') toast.success('已登录 Cloudflare');
      await refresh();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setAccount(null);
    }
  };

  return <>
    <section className="status-overview" aria-labelledby="status-title">
      <header className="dash-page-heading">
        <div className="min-w-0">
          <div className="status-identity" role="status">
            <span className="h1-status-dot status-light" data-tone={status.tone} aria-hidden="true" />
            <h1 id="status-title">{status.title}</h1>
          </div>
          {status.reason && <p className="dash-page-description status-reason select-text" data-tone={status.tone}>{status.reason}</p>}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {data.server_running && <button type="button" className="h1-button" disabled={!!busy}
            onClick={() => { void action(tunnelAction); }} data-service-action={tunnelAction}>
            {busy === tunnelAction && <Loader2 size={13} className="animate-spin" aria-hidden="true" />}
            {data.tunnel_running ? '断开隧道' : '连接隧道'}
          </button>}
          <button type="button" className={`h1-button${data.server_running ? '' : ' h1-button-primary'}`} disabled={!!busy}
            onClick={() => { void action(serverAction); }} data-service-action={serverAction}>
            {busy === serverAction ? <Loader2 size={14} className="animate-spin" aria-hidden="true" />
              : data.server_running ? <Square size={10} fill="currentColor" aria-hidden="true" /> : <Play size={12} fill="currentColor" aria-hidden="true" />}
            {data.server_running ? '停止服务' : '启动服务'}
          </button>
        </div>
      </header>
    </section>

    <div className="status-tiles" aria-label="服务概览">
      <Tile label="本机服务" tone={data.server_running ? 'running' : ''} value={data.server_running ? '运行中' : '已停止'}
        detail={localEndpoint(data.settings.port)} mono />
      <Tile label="隧道" tone={online ? 'running' : data.tunnel_running ? 'warning' : ''}
        value={online ? '已连接' : data.tunnel_running ? '连接中' : '未连接'} detail={named ? '固定域名' : '临时地址'} />
      {data.settings.disk_mode
        ? <Tile label="授权目录" value="整盘" detail={data.settings.disk_excludes.length ? `排除 ${data.settings.disk_excludes.length} 个目录` : '没有排除目录'} />
        : <Tile label="授权目录" value={`${data.scopes.length} 个`} detail={data.scopes.map(scope => scope.name).join('、') || '还没有授权目录'} />}
      <Tile label="运行中任务" tone={running ? 'working' : ''} value={`${running} 个`}
        detail={running ? 'Agent 正在工作' : '查看执行记录'} onClick={onOpenExecutions} />
    </div>

    <section className="h1-group status-card" aria-labelledby="public-address-title">
      <div className="status-card-head">
        <h2 id="public-address-title">公网地址</h2>
        <CopyButton text={publicAddress ?? undefined} disabled={!publicAddress} onCopied={rememberPublicUrl} />
      </div>
      {publicAddress ? <code className="status-address" data-public-address>{publicAddress}</code>
        : <p className="settings-help">{data.server_running ? '连接隧道后显示' : '启动服务并连接隧道后显示'}</p>}
      <div className="status-card-foot">
        <p className="settings-help">把配置粘贴到 MCP 客户端即可连接。</p>
        <div className="flex shrink-0 items-center gap-2">
          <CopyButton button label="只复制令牌"
            resolve={() => native<string>('get_token')} />
          <CopyButton button className="h1-button-primary" label="复制配置与令牌" disabled={!publicUrl || !online}
            resolve={async () => clientConfig(publicUrl, await native<string>('get_token'))} onCopied={rememberPublicUrl} />
        </div>
      </div>
    </section>

    {addressChanged && <div className="status-reminder" data-address-reminder>
      <TriangleAlert size={16} aria-hidden="true" />
      <p role="status">记得在 MCP 客户端里更新连接地址</p>
      <button type="button" className="h1-button" onClick={rememberPublicUrl}>已更新</button>
    </div>}

    <section className="h1-group status-card" aria-labelledby="cloudflare-title" data-status-cloudflare>
      <div className="status-card-head">
        <h2 id="cloudflare-title" className="flex items-center gap-2"><Cloud size={15} aria-hidden="true" />Cloudflare</h2>
        <button type="button" className="h1-tag" onClick={onOpenSettings} data-open-settings><Settings2 size={12} aria-hidden="true" />隧道设置</button>
      </div>
      <InfoRow label="账号" action={cloudflare.logged_in
        ? <button type="button" className="h1-tag" disabled={!!account} onClick={() => { void signIn('logout'); }} data-cloudflare-logout>
          {account === 'logout' ? <Loader2 size={12} className="animate-spin" aria-hidden="true" /> : <LogOut size={12} aria-hidden="true" />}退出登录
        </button>
        : <button type="button" className="h1-button" disabled={!!account} onClick={() => { void signIn('login'); }} data-cloudflare-login>
          {account === 'login' ? <Loader2 size={13} className="animate-spin" aria-hidden="true" /> : <Cloud size={13} aria-hidden="true" />}
          {account === 'login' ? '等待授权…' : '登录'}
        </button>}>
        <span className="h1-status-dot" data-tone={cloudflare.logged_in ? 'running' : undefined} aria-hidden="true" />
        {account === 'login' ? '已在浏览器打开授权页' : cloudflare.logged_in ? '已登录' : '未登录'}
      </InfoRow>
      <InfoRow label="方式">{named ? '固定域名' : '临时地址（每次连接都会变化）'}</InfoRow>
      <InfoRow label="域名">
        {host ? <code className="dash-truncate" title={host}>{host}</code>
          : <span className="text-muted-foreground">{named ? '未配置' : '连接隧道后分配'}</span>}
      </InfoRow>
      {named && <InfoRow label="隧道">
        {data.settings.tunnel_name ? <code className="dash-truncate" title={data.settings.tunnel_name}>{data.settings.tunnel_name}</code> : <span className="text-muted-foreground">未配置</span>}
        {cloudflare.managed_tunnel && <span className="dash-kind">自动配置</span>}
      </InfoRow>}
    </section>
  </>;
}
