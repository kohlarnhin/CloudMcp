import type { Scope, Share, ShareLevel } from '../types.ts';

export const levelLabels: Record<ShareLevel, string> = {
  read: '只读',
  write: '读写',
};

/** The choices for one directory in the share dialog; `none` leaves it out of the share. */
export type GrantChoice = ShareLevel | 'none';
export const grantChoices: Array<{ value: GrantChoice; label: string; title: string }> = [
  { value: 'none', label: '不开放', title: '对方看不到这个目录' },
  { value: 'read', label: '只读', title: '浏览、读取、搜索文件' },
  { value: 'write', label: '读写', title: '还可以新建、修改、重命名文件；删除需另外勾选' },
];

/** The level of a directory already in the share. */
export const levelChoices = grantChoices.filter(
  (c): c is { value: ShareLevel; label: string; title: string } => c.value !== 'none');

export type ShareState = 'active' | 'disabled' | 'expired' | 'paused';
/** Disk mode pauses every share that would otherwise work. */
export function shareState(share: Pick<Share, 'enabled' | 'expired'>, diskMode = false): ShareState {
  if (!share.enabled) return 'disabled';
  if (share.expired) return 'expired';
  return diskMode ? 'paused' : 'active';
}
export const shareStateLabels: Record<ShareState, string> = {
  active: '可用',
  disabled: '已停用',
  expired: '已过期',
  paused: '整盘模式下暂停',
};

/** Each granted directory with its level, in the directory list's order. */
export function grantList(share: Pick<Share, 'grants'>, scopes: Scope[]) {
  return scopes.flatMap(scope => {
    const grant = share.grants.find(g => g.scope_id === scope.id);
    if (!grant) return [];
    const risky = grant.level === 'write' && grant.risky;
    return [{ id: scope.id, name: scope.name, level: levelLabels[grant.level] + (risky ? '·危险操作' : ''), label: levelLabels[grant.level], write: grant.level === 'write', risky }];
  });
}

/** One line naming each granted directory and its level, in the directory list's order. */
export function grantSummary(share: Pick<Share, 'grants'>, scopes: Scope[]) {
  const parts = grantList(share, scopes).map(g => `${g.name} ${g.level}`);
  return parts.length ? parts.join(' · ') : '未开放目录';
}

export const expiryChoices = [
  { value: 'keep', label: '不变' },
  { value: 'never', label: '永不过期' },
  { value: '1', label: '1 天' },
  { value: '7', label: '7 天' },
  { value: '30', label: '30 天' },
] as const;
export type ExpiryChoice = (typeof expiryChoices)[number]['value'];

/** The expires_at to save for a choice; `keep` keeps the current value. */
export function expiresAt(choice: ExpiryChoice, current: string | null, now = Date.now()): string | null {
  if (choice === 'keep') return current;
  if (choice === 'never') return null;
  return new Date(now + Number(choice) * 86_400_000).toISOString();
}
