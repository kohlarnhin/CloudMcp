import { Accessibility, Bot, Download, ExternalLink, Folder, HardDrive, Loader2, Monitor, RefreshCw, ShieldCheck, type LucideIcon } from 'lucide-react';
import { activeNode } from '../lib/desktop';
import { usePermissions, type Permission, type PermissionStatus } from '../hooks/usePermissions';
import { Alert, AlertDescription } from './ui/alert';
import { Badge } from './ui/badge';
import Button from './ui/button';

interface PermissionRow {
  id: Permission;
  name: string;
  description: string;
  icon: LucideIcon;
}

const PERMISSIONS: PermissionRow[] = [
  { id: 'fullDiskAccess', name: '完全磁盘访问', description: '读写受保护目录，开启后文件夹权限自动通过', icon: HardDrive },
  { id: 'screenCapture', name: '屏幕录制', description: '截图与界面识别，开启后需重启 CloudMCP', icon: Monitor },
  { id: 'accessibility', name: '辅助功能', description: '检查并操作其他应用的界面，模拟键盘与点击', icon: Accessibility },
  { id: 'automation', name: '自动化 · System Events', description: '控制 System Events、终端等应用，按目标应用分别授权', icon: Bot },
  { id: 'desktop', name: '桌面', description: '读取桌面文件夹中的文件', icon: Folder },
  { id: 'documents', name: '文稿', description: '读取文稿文件夹中的文件', icon: Folder },
  { id: 'downloads', name: '下载', description: '读取下载文件夹中的文件', icon: Download },
];

const STATUS: Record<PermissionStatus, { label: string; variant: 'success' | 'destructive' | 'outline' }> = {
  granted: { label: '已授权', variant: 'success' },
  denied: { label: '未授权', variant: 'destructive' },
  unknown: { label: '未知 · 需检测', variant: 'outline' },
};

/** macOS privacy permissions of this Mac's CloudMCP, which commands from remote agents inherit. */
export function PermissionsPage() {
  const permissions = usePermissions(true);
  const disabled = !permissions.isReady || permissions.isActing;
  return <>
    <header className="dash-page-heading">
      <div>
        <h1>系统权限</h1>
        <p className="dash-page-description">CloudMCP 直接运行的命令（command_exec）继承这些权限，仍受沙箱和授权目录限制；经 Codex Portal 后台执行的 Codex 以 Codex Portal 的权限为准。应用使用固定证书签名，更新后无需重新授权。</p>
      </div>
      {!permissions.unsupported && <button type="button" className="h1-button" disabled={permissions.isChecking || permissions.isActing}
        onClick={permissions.recheckAll} data-permissions-recheck>
        <RefreshCw size={14} className={permissions.isChecking ? 'animate-spin' : ''} aria-hidden="true" />重新检测
      </button>}
    </header>
    {activeNode && <Alert className="mb-4"><ShieldCheck /><AlertDescription>系统权限只针对这台 Mac，远程 Linux 节点不需要。</AlertDescription></Alert>}
    {permissions.unsupported
      ? <p className="settings-help">系统权限管理仅在 macOS 上可用。</p>
      : <section className="dash-section" aria-labelledby="permissions-macos">
        <h2 className="h1-group-title dash-section-title" id="permissions-macos">macOS</h2>
        {permissions.error && <Alert variant="destructive" className="mb-3"><AlertDescription role="alert">{permissions.error}</AlertDescription></Alert>}
        <div className="h1-group" aria-busy={permissions.isChecking}>
          {PERMISSIONS.map(({ id, name, description, icon: Icon }) => {
            const status = permissions.getStatus(id);
            const restart = id === 'screenCapture' && permissions.screenCaptureNeedsRestart;
            const chip = restart && status === 'granted' ? { label: '需重启', variant: 'warning' as const } : STATUS[status];
            // A refused Apple Events prompt is not asked again, so Settings is the only way back.
            const canRequest = id !== 'fullDiskAccess' && status !== 'granted' && !(id === 'automation' && status === 'denied');
            return <div key={id} className="h1-list-row" data-permission={id}>
              <div className="flex min-w-0 items-center gap-3">
                <Icon size={16} strokeWidth={1.8} className="shrink-0 text-muted-foreground" aria-hidden="true" />
                <div className="min-w-0">
                  <p className="text-sm font-medium">{name}</p>
                  <p className="settings-help">{description}</p>
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {!permissions.isReady ? <Loader2 className="size-4 animate-spin text-muted-foreground" /> : <Badge variant={chip.variant}>{chip.label}</Badge>}
                {restart && <button type="button" className="h1-tag" disabled={disabled} title={status === 'granted' ? '重启后授权生效' : '在系统设置中授权后重启即可'}
                  onClick={() => { if (window.confirm('重启会中断 MCP 服务和正在运行的命令，确定重启 CloudMCP？')) void permissions.restart(); }}>重启生效</button>}
                {restart && status === 'granted' ? null : canRequest
                  ? <button type="button" className="h1-tag" disabled={disabled} aria-label={`请求授权（${name}）`}
                    onClick={() => void permissions.act(id, 'request')}>{status === 'denied' ? '前往授权' : '请求授权'}</button>
                  : status !== 'granted' && <button type="button" className="h1-tag" disabled={disabled}
                    onClick={() => void permissions.act(id, 'settings')}>前往授权</button>}
                <Button type="button" variant="ghost" size="icon-sm" title="打开系统设置" aria-label={`打开系统设置（${name}）`}
                  disabled={disabled} onClick={() => void permissions.act(id, 'settings')}><ExternalLink /></Button>
              </div>
            </div>;
          })}
        </div>
      </section>}
  </>;
}
