import { ChevronRight, Loader2 } from 'lucide-react';
import type { AppUpdateController } from '../hooks/useAppUpdate';
import { desktop, preview } from '../lib/desktop';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { ReleaseNotes } from './ReleaseNotes';

function publishDate(value?: string) {
  if (!value) return null;
  const date = new Date(value.replace(' ', 'T').replace(/\.\d+ /, ' '));
  return Number.isNaN(date.getTime()) ? null : date.toLocaleString('zh-CN', { dateStyle: 'medium', timeStyle: 'short' });
}

/** Shows what a new version changes, like Codex Portal's update dialog, then installs it. */
export function UpdateDialog({ controller }: { controller: AppUpdateController }) {
  const { state, open, closeDialog, installUpdate } = controller;
  if (!open || (state.status !== 'available' && state.status !== 'installing')) return null;
  const { update } = state;
  const installing = state.status === 'installing';
  const progress = installing ? state.progress : null;
  const error = state.status === 'available' ? state.error : undefined;
  const date = publishDate(update.date);
  const label = installing
    ? progress === 100 ? '正在安装…' : `正在下载${progress === null ? '…' : ` ${progress}%`}`
    : error ? '重新尝试' : '安装并重启';

  return <Dialog open onOpenChange={value => { if (!value) closeDialog(); }}>
    <DialogContent className="proxy-dialog flex max-w-[500px] flex-col gap-4 p-6" hideClose={installing} data-update-dialog>
      <DialogHeader>
        <DialogTitle>发现新版本</DialogTitle>
        <DialogDescription>CloudMCP v{update.version} 已准备就绪</DialogDescription>
      </DialogHeader>
      <div className="proxy-dialog-body space-y-4">
        <div className="update-versions">
          <div><span>当前版本</span><strong className="text-muted-foreground">v{update.currentVersion}</strong></div>
          <ChevronRight size={16} className="text-[var(--h1-label)]" aria-hidden="true" />
          <div><span>最新版本</span><strong>v{update.version}</strong></div>
        </div>
        <div>
          <div className="mb-2 flex items-center justify-between px-1">
            <h3 className="text-[13px] font-medium">更新内容</h3>
            {date && <span className="proxy-hint">{date}</span>}
          </div>
          <div className="update-notes" data-update-notes>
            {update.body?.trim() ? <ReleaseNotes text={update.body} />
              : <p className="text-sm text-muted-foreground">本次更新包含功能优化与问题修复。</p>}
          </div>
        </div>
        {installing && <div className="update-progress">
          <div className="h-[5px] overflow-hidden rounded-full bg-[var(--h1-hover)]">
            <div role="progressbar" aria-label="更新下载进度" aria-valuemin={0} aria-valuemax={100} aria-valuenow={progress ?? undefined}
              className={`h-full rounded-full bg-primary transition-all duration-300 ${progress === null ? 'w-1/3 animate-pulse' : ''}`}
              style={progress === null ? undefined : { width: `${progress}%` }} />
          </div>
          <p className="proxy-hint mt-2">安装完成后应用会自动重启，请不要关闭 CloudMCP。</p>
        </div>}
        {!installing && <p className="proxy-hint px-1">安装后应用会重启，断开当前 MCP 连接并停止正在运行的执行。</p>}
        {error && <p className="update-error" role="alert">{error}</p>}
      </div>
      <div className="proxy-dialog-footer">
        {!installing && <Button type="button" variant="outline" size="sm" onClick={closeDialog}>稍后提醒</Button>}
        <Button type="button" size="sm" className="min-w-[96px]" disabled={installing || (!desktop && !preview)} onClick={() => { void installUpdate(); }} data-update-install>
          {installing && <Loader2 className="animate-spin" />}{label}
        </Button>
      </div>
    </DialogContent>
  </Dialog>;
}

export function AppUpdateRow({ controller }: { controller: AppUpdateController }) {
  const { state, checkForUpdate, openDialog } = controller;
  const busy = state.status === 'checking';

  return <div className="h1-list-row">
    <div className="min-w-0">
      <p className="text-sm font-medium">CloudMCP <span className="ml-1 tabular-nums text-muted-foreground">v{__APP_VERSION__}</span></p>
      <div role="status">
        {state.status === 'available' && <p className="settings-help">可升级到 v{state.update.version}</p>}
        {state.status === 'installing' && <p className="settings-help">正在安装 v{state.update.version}…</p>}
        {state.status === 'installed' && <p className="settings-help">更新已安装，重启后生效。</p>}
      </div>
    </div>
    {(state.status === 'available' || state.status === 'installing') &&
      <button type="button" className="h1-button h1-button-primary" onClick={openDialog} data-update-open>查看更新</button>}
    {desktop && (state.status === 'idle' || state.status === 'checking') &&
      <button type="button" className="h1-button" disabled={busy} onClick={() => { void checkForUpdate(); }}>
        {busy && <Loader2 size={13} className="animate-spin" aria-hidden="true" />}{busy ? '正在检查' : '检查更新'}
      </button>}
  </div>;
}
