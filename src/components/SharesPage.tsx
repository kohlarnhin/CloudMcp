import { useRef, useState } from 'react';
import { Ellipsis, Info, KeyRound, TriangleAlert, Pencil, Plus, Share2, Trash2 } from 'lucide-react';
import { DropdownMenu } from 'radix-ui';
import { toast } from 'sonner';
import type { SnapshotAction } from '../hooks/useSnapshot';
import { clientConfig } from '../lib/connection';
import { native } from '../lib/desktop';
import { dateTime } from '../lib/format';
import { grantList, grantSummary, shareState, shareStateLabels } from '../lib/shares';
import type { Share, Snapshot } from '../types';
import { CopyButton } from './CopyButton';
import { ShareDialog } from './ShareDialog';
import { Alert, AlertDescription } from './ui/alert';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Empty, EmptyTitle } from './ui/empty';

type Dialogs =
  | { kind: 'create' }
  | { kind: 'edit' | 'rotate' | 'remove'; share: Share };

const stateTone = { active: 'running', disabled: undefined, expired: 'error', paused: undefined } as const;

function ConfirmDialog({ title, description, confirm, destructive, onConfirm, onClose }: {
  title: string;
  description: string;
  confirm: string;
  destructive?: boolean;
  onConfirm: () => Promise<boolean>;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  return <Dialog open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <DialogContent hideClose={busy} data-share-confirm>
      <DialogHeader>
        <DialogTitle className="pr-8">{title}</DialogTitle>
        <DialogDescription className="leading-relaxed">{description}</DialogDescription>
      </DialogHeader>
      <div className="flex justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={onClose}>取消</Button>
        <Button variant={destructive ? 'destructive' : 'default'} disabled={busy} onClick={() => {
          setBusy(true);
          void onConfirm().then(done => { if (done) onClose(); }).finally(() => setBusy(false));
        }}>{confirm}</Button>
      </div>
    </DialogContent>
  </Dialog>;
}

function ShareMenu({ share, onChoose }: { share: Share; onChoose: (kind: 'edit' | 'rotate' | 'remove') => void }) {
  const opening = useRef(false);
  const choose = (kind: 'edit' | 'rotate' | 'remove') => {
    opening.current = true;
    onChoose(kind);
  };
  return <DropdownMenu.Root modal={false}>
    <DropdownMenu.Trigger asChild>
      <Button type="button" variant="ghost" size="icon" aria-label={`管理分享 ${share.name}`}>
        <Ellipsis aria-hidden="true" />
      </Button>
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal>
      <DropdownMenu.Content className="h1-dialog directory-menu" align="end" sideOffset={4} collisionPadding={12}
        onCloseAutoFocus={event => { if (opening.current) event.preventDefault(); opening.current = false; }}>
        <DropdownMenu.Item className="directory-menu-item" onSelect={() => choose('edit')}>
          <Pencil size={14} aria-hidden="true" />编辑
        </DropdownMenu.Item>
        <DropdownMenu.Item className="directory-menu-item" onSelect={() => choose('rotate')}>
          <KeyRound size={14} aria-hidden="true" />更新令牌
        </DropdownMenu.Item>
        <DropdownMenu.Item className="directory-menu-item text-destructive" onSelect={() => choose('remove')}>
          <Trash2 size={14} aria-hidden="true" />删除
        </DropdownMenu.Item>
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>;
}

export function SharesPage({ data, action, onOpenDirectories }: {
  data: Snapshot;
  action: SnapshotAction;
  onOpenDirectories: () => void;
}) {
  const [dialog, setDialog] = useState<Dialogs | null>(null);
  const shares = data.shares ?? [];
  const publicUrl = data.public_url;
  const create = <Button type="button" size="sm" onClick={() => setDialog({ kind: 'create' })} disabled={!data.scopes.length}>
    <Plus aria-hidden="true" />新建分享
  </Button>;

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>分享给别人</h1>
        <p className="dash-page-description">同一个地址，每个分享一个令牌，只开放你选的目录和权限</p>
      </div>
      {shares.length > 0 && create}
    </header>

    {data.settings.disk_mode && <Alert data-share-disk>
      <AlertDescription>整盘模式下分享暂停使用，关闭整盘后恢复。</AlertDescription>
    </Alert>}

    {shares.length ? <ul className="h1-group directory-list" aria-label="分享">
      {shares.map(share => {
        const state = shareState(share, data.settings.disk_mode);
        const grants = grantList(share, data.scopes);
        return <li key={share.id} className="share-row" data-share={share.id} data-share-state={state}>
          <div className="share-who">
            <div className="directory-name">
              <span className="h1-status-dot" data-tone={stateTone[state]} role="img" aria-label={shareStateLabels[state]} />
              <span className="dash-truncate" title={share.name}>{share.name}</span>
            </div>
            <div className="share-meta dash-truncate">
              {state === 'active' ? '' : shareStateLabels[state] + ' · '}{share.expires_at ? `${dateTime(share.expires_at)} 到期` : '永不过期'}
            </div>
          </div>
          <div className="share-grants" title={grantSummary(share, data.scopes)}>
            {grants.length ? grants.map(g => <span key={g.id} className="share-chip" data-level={g.risky ? 'risky' : g.write ? 'write' : 'read'}>
              <span className="dash-truncate">{g.name}</span><em title={g.risky ? '可以删除文件、修改 .git' : undefined}>{g.risky && <TriangleAlert aria-hidden="true" />}{g.label}</em>
            </span>) : <span className="share-meta">未开放目录</span>}
          </div>
          <div className="flex items-center gap-1">
            <CopyButton label="复制配置" disabled={state !== 'active' || !publicUrl}
              resolve={async () => clientConfig(publicUrl, await native<string>('share_token', { id: share.id }), 'cloudmcp-' + share.name)} />
            <ShareMenu share={share} onChoose={kind => setDialog({ kind, share })} />
          </div>
        </li>;
      })}
    </ul> : <Empty data-shares-empty>
      <Share2 className="size-7 text-muted-foreground" aria-hidden="true" />
      <EmptyTitle>{data.scopes.length ? '还没有分享' : '先添加授权目录，再分享给别人'}</EmptyTitle>
      {data.scopes.length ? create : <Button type="button" size="sm" variant="outline" onClick={onOpenDirectories}>去添加目录</Button>}
    </Empty>}

    <p className="share-note">
      <Info aria-hidden="true" />
      <span>分享只能读写你开放的目录：不能运行命令，也用不了 MCP 转发、Skill、Codex、Pi 和 Portal。读写目录默认不能删除文件和改 .git。</span>
    </p>

    {(dialog?.kind === 'create' || dialog?.kind === 'edit') && <ShareDialog
      share={dialog.kind === 'edit' ? dialog.share : undefined} scopes={data.scopes} publicUrl={publicUrl} diskMode={data.settings.disk_mode}
      onSaved={async () => { await action('snapshot'); }} onClose={() => setDialog(null)} />}
    {dialog?.kind === 'rotate' && <ConfirmDialog title={`更新「${dialog.share.name}」的令牌？`}
      description="旧令牌立即失效。更新后把新的连接配置发给对方。" confirm="更新令牌"
      onConfirm={async () => {
        const done = await action('share_rotate', { id: dialog.share.id });
        if (done) toast.success('令牌已更新，请重新复制配置');
        return done;
      }} onClose={() => setDialog(null)} />}
    {dialog?.kind === 'remove' && <ConfirmDialog title={`删除分享「${dialog.share.name}」？`}
      description="对方会立即断开。目录和已有文件改动不受影响。" confirm="删除分享" destructive
      onConfirm={() => action('share_remove', { id: dialog.share.id })} onClose={() => setDialog(null)} />}
  </>;
}
