import { useState } from 'react';
import { Loader2 } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import { clientConfig } from '../lib/connection';
import { expiresAt, expiryChoices, grantChoices, type ExpiryChoice, type GrantChoice } from '../lib/shares';
import { shortPath } from '../lib/format';
import type { Scope, Share } from '../types';
import { CopyButton } from './CopyButton';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Input } from './ui/input';
import { Label } from './ui/label';
import { SegmentedControl } from './ui/segmented-control';
import { Switch } from './ui/switch';

/** Creates a share, or edits one when `share` is given. A new share ends on its connection config. */
export function ShareDialog({ share, scopes, publicUrl, diskMode, onSaved, onClose }: {
  share?: Share;
  scopes: Scope[];
  publicUrl: string | null;
  diskMode: boolean;
  onSaved: () => Promise<void> | void;
  onClose: () => void;
}) {
  const [name, setName] = useState(share?.name ?? '');
  const [enabled, setEnabled] = useState(share?.enabled ?? true);
  const [expiry, setExpiry] = useState<ExpiryChoice>(share ? 'keep' : 'never');
  const [grants, setGrants] = useState<Record<string, GrantChoice>>(() =>
    Object.fromEntries(scopes.map(scope => [scope.id, share?.grants.find(g => g.scope_id === scope.id)?.level ?? 'none'])));
  const [risky, setRisky] = useState<Record<string, boolean>>(() =>
    Object.fromEntries(scopes.map(scope => [scope.id, !!share?.grants.find(g => g.scope_id === scope.id)?.risky])));
  const [saving, setSaving] = useState(false);
  const [created, setCreated] = useState<Share | null>(null);
  const expiries = share ? expiryChoices : expiryChoices.filter(c => c.value !== 'keep');

  const save = async () => {
    setSaving(true);
    try {
      const saved = await native<Share>('share_save', {
        share: {
          id: share?.id,
          name: name.trim(),
          enabled,
          expires_at: expiresAt(expiry, share?.expires_at ?? null),
          grants: Object.entries(grants).filter(([, level]) => level !== 'none').map(([scope_id, level]) => ({ scope_id, level, risky: level === 'write' && risky[scope_id] })),
        },
      });
      await onSaved();
      if (share) {
        toast.success('分享已保存');
        onClose();
      } else {
        setCreated(saved);
      }
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  if (created) {
    return <Dialog open onOpenChange={open => { if (!open) onClose(); }}>
      <DialogContent data-share-dialog="created">
        <DialogHeader>
          <DialogTitle>分享「{created.name}」已创建</DialogTitle>
          <DialogDescription className="leading-relaxed">
            把连接配置发给对方，加到他的 MCP 客户端即可。地址和你的一样，令牌是这个分享专用的，随时可以在这里停用或更新。
          </DialogDescription>
        </DialogHeader>
        {diskMode && <p className="text-xs text-muted-foreground">本机处于整盘模式，分享暂停使用，关闭整盘后才能复制配置。</p>}
        {!created.grants.length && <p className="text-xs text-muted-foreground">这个分享还没有开放目录，对方连接后什么也看不到。可以稍后在「编辑」里添加。</p>}
        {!publicUrl && <p className="text-xs text-muted-foreground">隧道还没连接，配置里的地址是占位符，连接后再复制一次。</p>}
        <div className="flex justify-end gap-2">
          <Button type="button" variant="outline" onClick={onClose}>完成</Button>
          <CopyButton button className="h1-button-primary" label="复制连接配置" disabled={diskMode}
            resolve={async () => clientConfig(publicUrl, await native<string>('share_token', { id: created.id }), 'cloudmcp-' + created.name)} />
        </div>
      </DialogContent>
    </Dialog>;
  }

  return <Dialog open onOpenChange={open => { if (!open && !saving) onClose(); }}>
    <DialogContent hideClose={saving} data-share-dialog={share ? 'edit' : 'create'} className="share-dialog sm:max-w-xl">
      <DialogHeader>
        <DialogTitle>{share ? '编辑分享' : '新建分享'}</DialogTitle>
        <DialogDescription>对方用这个分享的令牌连接同一个地址，只能看到你开放的目录。</DialogDescription>
      </DialogHeader>
      <form className="space-y-4" onSubmit={event => { event.preventDefault(); if (!saving) void save(); }}>
        <div className="h1-group space-y-3 p-3">
          <div className="space-y-2">
            <Label htmlFor="share-name">名称</Label>
            <Input id="share-name" autoFocus required maxLength={40} placeholder="例如：小王的电脑" value={name} disabled={saving}
              onChange={event => setName(event.target.value)} />
          </div>
          <div className="flex flex-wrap items-center justify-between gap-3">
            <span id="share-expiry" className="text-sm font-medium">有效期</span>
            <SegmentedControl labelledBy="share-expiry" value={expiry} disabled={saving}
              options={expiries.map(c => ({ value: c.value, label: c.label }))} onChange={setExpiry} />
          </div>
          {share && <label className="flex items-center justify-between gap-3 text-sm font-medium">
            启用
            <Switch checked={enabled} disabled={saving} onCheckedChange={setEnabled} aria-label="启用分享" />
          </label>}
        </div>

        <section className="space-y-2" aria-labelledby="share-grants">
          <h2 id="share-grants" className="px-1 text-sm font-medium">目录与权限</h2>
          <ul className="h1-group share-grant-list">
            {scopes.map(scope => <li key={scope.id} className="share-grant-row" data-share-grant={scope.id}>
              <div className="min-w-0">
                <div className="dash-truncate text-sm font-medium" title={scope.name}>{scope.name}</div>
                <code className="dash-truncate block text-xs text-muted-foreground" title={scope.path}>{shortPath(scope.path)}</code>
              </div>
              <SegmentedControl label={`${scope.name} 的权限`} value={grants[scope.id]} disabled={saving}
                options={grantChoices} onChange={level => setGrants(current => ({ ...current, [scope.id]: level }))} />
              {grants[scope.id] === 'write' && <label className="share-grant-risky" data-share-risky={scope.id}>
                <input type="checkbox" checked={risky[scope.id]} disabled={saving}
                  onChange={event => setRisky(current => ({ ...current, [scope.id]: event.target.checked }))} />
                <span>允许危险操作：删除文件和目录，修改 .git（其中的钩子会在你使用 Git 时运行）</span>
              </label>}
            </li>)}
          </ul>
        </section>

        <div className="flex justify-end gap-2">
          <Button type="button" variant="outline" disabled={saving} onClick={onClose}>取消</Button>
          <Button type="submit" disabled={saving || !name.trim()}>{saving && <Loader2 className="animate-spin" />}{share ? '保存' : '创建分享'}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}
