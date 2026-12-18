import { useRef, useState } from 'react';
import { Ellipsis, FolderKey, HardDrive, Pencil, Plus, Trash2, X } from 'lucide-react';
import { toast } from 'sonner';
import { DropdownMenu } from 'radix-ui';
import type { SnapshotAction } from '../hooks/useSnapshot';
import { isRunning, workspaceCounts } from '../lib/executions';
import { shortPath } from '../lib/format';
import type { Scope, Snapshot } from '../types';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { RenameDirectoryDialog } from './RenameDirectoryDialog';
import { RevokeDirectoryDialog } from './RevokeDirectoryDialog';
import Button from './ui/button';
import { Empty, EmptyTitle } from './ui/empty';
import { Switch } from './ui/switch';
import { desktop, pickDirectory } from '../lib/desktop';

type DirectoryAction = 'rename' | 'revoke';

function DirectoryMenu({ name, onChoose }: {
  name: string;
  onChoose: (kind: DirectoryAction, trigger: HTMLButtonElement | null) => void;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  const openingDialog = useRef(false);
  const choose = (kind: DirectoryAction) => {
    openingDialog.current = true;
    onChoose(kind, trigger.current);
  };

  return <DropdownMenu.Root modal={false}>
    <DropdownMenu.Trigger asChild>
      <Button ref={trigger} type="button" variant="ghost" size="icon" aria-label={`管理目录 ${name}`}>
        <Ellipsis aria-hidden="true" />
      </Button>
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal>
      <DropdownMenu.Content className="h1-dialog directory-menu" align="end" sideOffset={4} collisionPadding={12}
        onCloseAutoFocus={event => {
          if (openingDialog.current) event.preventDefault();
          openingDialog.current = false;
        }}>
        <DropdownMenu.Item className="directory-menu-item" onSelect={() => choose('rename')}>
          <Pencil size={14} aria-hidden="true" />重命名
        </DropdownMenu.Item>
        <DropdownMenu.Item className="directory-menu-item text-destructive" onSelect={() => choose('revoke')}>
          <Trash2 size={14} aria-hidden="true" />撤销授权
        </DropdownMenu.Item>
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>;
}

function DiskPanel({ data, action }: { data: Snapshot; action: SnapshotAction }) {
  const excludes = data.settings.disk_excludes;
  const save = (next: string[]) => action('save_disk', { enabled: true, excludes: next });
  const addExclude = async () => {
    try {
      if (!desktop) throw new Error('请在桌面应用中选择目录');
      const path = await pickDirectory('选择不向 Agent 开放的目录');
      if (typeof path === 'string' && !excludes.includes(path)) await save([...excludes, path]);
    } catch (error) {
      toast.error(String(error));
    }
  };
  return <>
    <ul className="h1-group directory-list" aria-label="整盘">
      <li className="directory-row" data-directory="disk">
        <div className="directory-name"><span className="dash-truncate">disk</span></div>
        <code>/</code>
        <span />
      </li>
    </ul>
    <section className="space-y-2" aria-labelledby="disk-excludes">
      <div className="flex items-center justify-between gap-3 px-1">
        <h2 id="disk-excludes" className="text-sm font-medium">排除目录</h2>
        <Button type="button" size="sm" variant="outline" onClick={() => { void addExclude(); }}>
          <Plus aria-hidden="true" />添加排除
        </Button>
      </div>
      {excludes.length > 0 && <ul className="h1-group directory-list" aria-label="排除目录">
        {excludes.map(path => <li key={path} className="directory-row" data-exclude={path}>
          <code className="dash-truncate" title={path}>{shortPath(path)}</code>
          <span />
          <Button type="button" variant="ghost" size="icon" aria-label={`取消排除 ${path}`}
            onClick={() => { void save(excludes.filter(p => p !== path)); }}>
            <X aria-hidden="true" />
          </Button>
        </li>)}
      </ul>}
      <p className="px-1 text-xs leading-relaxed text-muted-foreground">
        排除的目录及其子目录对 Agent 不可见，文件工具和命令执行都无法访问。CloudMCP 自身的数据目录始终排除。
      </p>
    </section>
    {data.scopes.length > 0 && <p className="px-1 text-xs text-muted-foreground">
      已添加的 {data.scopes.length} 个目录暂停使用，关闭整盘后恢复。
    </p>}
  </>;
}

export function DirectoriesPage({ data, action, onAdd }: { data: Snapshot; action: SnapshotAction; onAdd: () => void }) {
  const [dialog, setDialog] = useState<{ kind: DirectoryAction; scope: Scope; trigger: HTMLButtonElement | null } | null>(null);
  const addButton = useRef<HTMLButtonElement>(null);
  const running = workspaceCounts(data.executions.filter(isRunning));
  const closeDialog = () => {
    const trigger = dialog?.trigger;
    setDialog(null);
    window.requestAnimationFrame(() => (trigger?.isConnected ? trigger : addButton.current)?.focus());
  };
  const disk = data.settings.disk_mode;
  const [switching, setSwitching] = useState(false);
  const toggleDisk = async (enabled: boolean) => {
    setSwitching(true);
    try {
      if (await action('save_disk', { enabled, excludes: data.settings.disk_excludes })) {
        toast.success(enabled ? '已开放整盘，已添加的目录暂停使用' : '已关闭整盘，恢复已添加的目录');
      }
    } finally {
      setSwitching(false);
    }
  };
  const add = <Button ref={addButton} type="button" size="sm" aria-label="添加目录" onClick={onAdd}>
    <Plus aria-hidden="true" />添加
  </Button>;

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>开放给 Agent 的目录</h1>
        <p className="dash-page-description">{disk ? 'Agent 可读写整个磁盘，排除目录除外' : 'Agent 对这些目录有完整读写权限'}</p>
      </div>
      <div className="flex items-center gap-3">
        <label className="flex items-center gap-2 text-sm font-medium">
          <HardDrive size={15} aria-hidden="true" />整盘
          <Switch checked={disk} disabled={switching} aria-label="开放整个磁盘"
            onCheckedChange={value => { void toggleDisk(value); }} />
        </label>
        {!disk && data.scopes.length > 0 && add}
      </div>
    </header>

    {disk ? <DiskPanel data={data} action={action} /> : data.scopes.length ? <>
      <ul className="item-grid" aria-label="授权目录">
        {data.scopes.map(scope => {
          const active = running.get(scope.name) ?? 0;
          return <li key={scope.id} className="item-card" data-directory={scope.id}>
            <div className="item-card-head">
              <WorkspaceAvatar name={scope.name} className="[--workspace-avatar-size:30px] rounded-[9px] text-[13px]" />
              <span className="item-card-title dash-truncate" title={scope.name}>{scope.name}</span>
              {active > 0 && <span className="h1-status-dot" data-tone="working" role="img" aria-label="有任务运行中" />}
            </div>
            <code className="item-card-code dash-truncate" title={scope.path}>{shortPath(scope.path)}</code>
            <div className="item-card-foot">
              {active > 0
                ? <span className="dash-kind" data-tone="working">{active} 个任务运行中</span>
                : <span className="dash-kind">读写</span>}
              <span className="flex-1" />
              <DirectoryMenu name={scope.name} onChoose={(kind, trigger) => setDialog({ kind, scope, trigger })} />
            </div>
          </li>;
        })}
      </ul>
    </> : <Empty data-directories-empty>
      <FolderKey className="size-7 text-muted-foreground" aria-hidden="true" />
      <EmptyTitle>还没有开放的目录</EmptyTitle>
      {add}
    </Empty>}

    {dialog?.kind === 'rename' && <RenameDirectoryDialog scope={dialog.scope} action={action} onClose={closeDialog} />}
    {dialog?.kind === 'revoke' && <RevokeDirectoryDialog scope={dialog.scope} action={action} onClose={closeDialog} />}
  </>;
}
