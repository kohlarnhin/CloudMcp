import { useState } from 'react';
import { Loader2, Search, TriangleAlert } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import { clientConfig } from '../lib/connection';
import { expiresAt, expiryChoices, levelChoices, type ExpiryChoice, type GrantChoice } from '../lib/shares';
import { shortPath } from '../lib/format';
import type { Scope, Share, ShareLevel } from '../types';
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
  const [query, setQuery] = useState('');
  const expiries = share ? expiryChoices : expiryChoices.filter(c => c.value !== 'keep');
  const picked = Object.values(grants).filter(level => level !== 'none').length;
  // A filter only earns its place once the list no longer fits at a glance.
  const searchable = scopes.length > 6;
  const needle = searchable ? query.trim().toLowerCase() : '';
  const visible = needle ? scopes.filter(s => (s.name + ' ' + s.path).toLowerCase().includes(needle)) : scopes;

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
    <DialogContent hideClose={saving} data-share-dialog={share ? 'edit' : 'create'} className="share-dialog flex flex-col bg-[var(--h1-workspace)] backdrop-blur-none sm:max-w-xl">
      <DialogHeader>
        <DialogTitle>{share ? '编辑分享' : '新建分享'}</DialogTitle>
        <DialogDescription>对方用这个分享的令牌连接同一个地址，只能看到你勾选的目录。</DialogDescription>
      </DialogHeader>
      <form className="share-form" onSubmit={event => { event.preventDefault(); if (!saving) void save(); }}>
        <div className="share-basics">
          <div className="share-field">
            <Label htmlFor="share-name">名称</Label>
            <Input id="share-name" autoFocus required maxLength={40} placeholder="例如：小王的电脑" value={name} disabled={saving}
              onChange={event => setName(event.target.value)} />
          </div>
          <div className="share-field">
            <span id="share-expiry" className="text-sm font-medium">有效期</span>
            <SegmentedControl labelledBy="share-expiry" value={expiry} disabled={saving} className="dash-segments"
              options={expiries.map(c => ({ value: c.value, label: c.label }))} onChange={setExpiry} />
          </div>
          {share && <label className="share-enabled">
            <span>启用<span className="share-hint">停用期间对方无法连接，令牌不变</span></span>
            <Switch checked={enabled} disabled={saving} onCheckedChange={setEnabled} aria-label="启用分享" />
          </label>}
        </div>

        <section className="share-grants-section" aria-labelledby="share-grants">
          <div className="share-grants-head">
            <h2 id="share-grants" className="text-sm font-medium">开放的目录</h2>
            <span className="share-hint" data-share-picked>{picked ? `已选 ${picked} 个` : '未选目录'}</span>
            {searchable && <div className="share-search">
              <Search aria-hidden="true" />
              <input type="search" placeholder="筛选" aria-label="筛选目录" value={query} disabled={saving}
                onChange={event => setQuery(event.target.value)}
                onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.preventDefault(); }} />
            </div>}
          </div>
          <ul className="h1-group share-grant-list">
            {visible.map(scope => {
              const level = grants[scope.id] ?? 'none';
              const on = level !== 'none';
              return <li key={scope.id} className="share-grant-row" data-share-grant={scope.id} data-on={on || undefined}>
                <label className="share-grant-pick">
                  <input type="checkbox" className="size-4 shrink-0 accent-[hsl(var(--primary))]" checked={on} disabled={saving}
                    onChange={event => setGrants(current => ({ ...current, [scope.id]: event.target.checked ? 'read' : 'none' }))} />
                  <span className="min-w-0">
                    <span className="dash-truncate block text-[13px] font-medium" title={scope.name}>{scope.name}</span>
                    <code className="dash-truncate block text-[11.5px] text-muted-foreground" title={scope.path}>{shortPath(scope.path)}</code>
                  </span>
                </label>
                {on && <SegmentedControl label={`${scope.name} 的权限`} value={level as ShareLevel} disabled={saving} className="dash-segments"
                  options={levelChoices} onChange={next => setGrants(current => ({ ...current, [scope.id]: next }))} />}
                {level === 'write' && <label className="share-grant-risky" data-share-risky={scope.id}
                  title="删除文件和目录、修改 .git。.git 里的钩子会在你下次使用 Git 时运行。">
                  <input type="checkbox" checked={!!risky[scope.id]} disabled={saving} aria-describedby={`share-risky-${scope.id}`}
                    onChange={event => setRisky(current => ({ ...current, [scope.id]: event.target.checked }))} />
                  <TriangleAlert aria-hidden="true" />
                  <span>允许删除和修改 .git</span>
                  <span id={`share-risky-${scope.id}`} className="sr-only">可以删除文件和目录、修改 .git；.git 里的钩子会在你下次使用 Git 时运行。</span>
                </label>}
              </li>;
            })}
            {!visible.length && <li className="share-grant-empty">没有匹配「{query.trim()}」的目录</li>}
          </ul>
        </section>

        <div className="share-footer">
          <Button type="button" variant="outline" disabled={saving} onClick={onClose}>取消</Button>
          <Button type="submit" disabled={saving || !name.trim()}>{saving && <Loader2 className="animate-spin" />}{share ? '保存' : '创建分享'}</Button>
        </div>
      </form>
    </DialogContent>
  </Dialog>;
}
