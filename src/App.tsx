import { useState } from 'react';
import { Activity, BookOpen, FolderKey, Info, ListChecks, Bot, Plug, Share2, ShieldCheck, SlidersHorizontal, Stethoscope, type LucideIcon } from 'lucide-react';
import { toast } from 'sonner';
import { AboutPage } from './components/AboutPage';
import { UpdateDialog } from './components/AppUpdateRow';
import { AddDirectoryDialog } from './components/AddDirectoryDialog';
import { DiagnosticsPage } from './components/Diagnostics';
import { DirectoriesPage } from './components/DirectoriesPage';
import { ExecutionPage } from './components/ExecutionPage';
import { ExecutionTable } from './components/ExecutionTable';
import { Logo } from './components/Logo';
import { McpPage } from './components/McpPage';
import { PermissionsPage } from './components/PermissionsPage';
import { PromptsPage } from './components/PromptsPage';
import { SkillsPage } from './components/SkillsPage';
import { SettingsPage } from './components/SettingsPage';
import { SharesPage } from './components/SharesPage';
import { SidebarStatus } from './components/SidebarStatus';
import { StatusPage } from './components/StatusPage';
import { Alert, AlertDescription } from './components/ui/alert';
import { Toaster } from './components/ui/sonner';
import { useAppUpdate } from './hooks/useAppUpdate';
import { useAppearance } from './hooks/useAppearance';
import { useSnapshot } from './hooks/useSnapshot';
import { pickDirectory } from './lib/desktop';
import { NodeSwitcher } from './components/NodeSwitcher';
import { RemoteFolderDialog } from './components/RemoteFolderDialog';
import { runningCount } from './lib/executions';
import type { Execution } from './types';

type Page = 'status' | 'directories' | 'shares' | 'mcp' | 'skills' | 'prompts' | 'executions' | 'diagnostics' | 'permissions' | 'settings' | 'about';
type View =
  | { page: Page }
  | { page: 'execution'; workspace: string; runId: string; back: 'executions' | 'diagnostics' };

interface NavItem {
  id: Page;
  label: string;
  icon: LucideIcon;
}

const navGroups: Array<{ label: string; items: NavItem[] }> = [
  {
    label: '连接',
    items: [
      { id: 'status', label: '服务状态', icon: Activity },
      { id: 'directories', label: '授权目录', icon: FolderKey },
      { id: 'shares', label: '分享', icon: Share2 },
      { id: 'mcp', label: 'MCP 转发', icon: Plug },
      { id: 'skills', label: 'Skill', icon: BookOpen },
      { id: 'prompts', label: 'Agent', icon: Bot },
    ],
  },
  {
    label: '执行',
    items: [
      { id: 'executions', label: '执行记录', icon: ListChecks },
      { id: 'diagnostics', label: '诊断', icon: Stethoscope },
    ],
  },
  {
    label: '应用',
    items: [
      { id: 'settings', label: '设置', icon: SlidersHorizontal },
      { id: 'permissions', label: '系统权限', icon: ShieldCheck },
      { id: 'about', label: '关于', icon: Info },
    ],
  },
];

export function App() {
  const appearance = useAppearance();
  const [view, setView] = useState<View>({ page: 'status' });
  const appUpdate = useAppUpdate();
  const { data, busy, loadError, refresh, action } = useSnapshot();
  const [directory, setDirectory] = useState<string | null>(null);
  const current: Page = view.page === 'execution' ? view.back : view.page;
  const running = runningCount(data.executions);
  const updateReady = appUpdate.state.status === 'available';

  const addDirectory = async () => {
    try {
      const path = await pickDirectory('选择向 MCP 客户端开放完整权限的目录');
      if (path) setDirectory(path);
    } catch (error) {
      toast.error(String(error));
    }
  };
  const openExecution = (run: Execution, back: 'executions' | 'diagnostics') => {
    setView({ page: 'execution', workspace: run.workspace, runId: run.run_id, back });
  };

  return <><Toaster theme={appearance.colorScheme} /><div className="app-window cursor-default select-none">
    <aside className="app-sidebar" aria-label="主导航侧边栏">
      <header className="sidebar-titlebar" data-tauri-drag-region>
        <div className="sidebar-chrome" data-tauri-drag-region />
        <div className="sidebar-brand" data-tauri-drag-region>
          <Logo className="size-8 shrink-0" />
          <div className="min-w-0 flex-1" data-tauri-drag-region>
            <div className="flex items-center gap-1.5" data-tauri-drag-region>
              <h1 className="sidebar-brand-title" data-tauri-drag-region>CloudMCP</h1>
              <button type="button" className="sidebar-version" onClick={() => { if (updateReady) appUpdate.openDialog(); else setView({ page: 'about' }); }}
                title={updateReady ? '发现新版本，点击查看' : '查看版本与更新'}>
                v{__APP_VERSION__}
                {updateReady && <span className="h1-status-dot" data-tone="error" aria-label="有新版本" />}
              </button>
            </div>
            <p className="sidebar-brand-subtitle" data-tauri-drag-region>远端 Agent 本机网关</p>
          </div>
        </div>
      </header>

      <NodeSwitcher />

      <nav className="sidebar-nav" aria-label="主导航">
        {navGroups.map(group => <div key={group.label}>
          <div className="sidebar-group-heading">{group.label}</div>
          <ul className="flex flex-col gap-0.5">
            {group.items.map(item => {
              const selected = current === item.id;
              const badge = item.id === 'executions' && running > 0 ? running : null;
              return <li key={item.id}>
                <button type="button" className="sidebar-nav-item" data-selected={selected || undefined}
                  aria-current={selected ? 'page' : undefined} data-nav={item.id} onClick={() => setView({ page: item.id })}>
                  <span className="sidebar-nav-icon" aria-hidden="true"><item.icon size={15} strokeWidth={1.9} /></span>
                  <span className="dash-truncate">{item.label}</span>
                  {badge && <span className="sidebar-nav-badge" aria-label={`${badge} 个运行中`}>{badge}</span>}
                  {item.id === 'about' && updateReady && <span className="sidebar-nav-update">新版本</span>}
                </button>
              </li>;
            })}
          </ul>
        </div>)}
      </nav>

      <div className="sidebar-footer">
        <SidebarStatus data={data} onOpen={() => setView({ page: 'status' })} />
      </div>
    </aside>

    <main key={view.page === 'execution' ? view.runId : view.page} className="app-main" data-page={view.page}>
      <div className="app-main-drag" data-tauri-drag-region />
      <div className="dash-main">
        {loadError && <Alert variant="destructive" data-load-error>
          <AlertDescription className="select-text wrap-anywhere">{loadError}</AlertDescription>
        </Alert>}
        {view.page === 'status' && <StatusPage data={data} busy={busy} action={action} refresh={refresh}
          onOpenSettings={() => setView({ page: 'settings' })} onOpenExecutions={() => setView({ page: 'executions' })} />}
        {view.page === 'mcp' && <McpPage />}
        {view.page === 'skills' && <SkillsPage />}
        {view.page === 'prompts' && <PromptsPage data={data} refresh={refresh} />}
        {view.page === 'directories' && <DirectoriesPage data={data} action={action} onAdd={() => { void addDirectory(); }} />}
        {view.page === 'shares' && <SharesPage data={data} action={action} onOpenDirectories={() => setView({ page: 'directories' })} />}
        {view.page === 'executions' && <>
          <header className="dash-page-heading">
            <div>
              <h1>执行记录</h1>
              <p className="dash-page-description">最近 50 条命令{data.settings.codex_enabled && data.settings.pi_enabled ? '与 Codex、Pi 会话' : data.settings.codex_enabled ? '与 Codex 会话' : data.settings.pi_enabled ? '与 Pi 会话' : ''}，远端断开后仍持续记录。</p>
            </div>
          </header>
          <ExecutionTable executions={data.executions} onOpen={run => openExecution(run, 'executions')} />
        </>}
        {view.page === 'diagnostics' && <DiagnosticsPage data={data}
          onOpenExecutions={() => setView({ page: 'executions' })} onOpenExecution={run => openExecution(run, 'diagnostics')} />}
        {view.page === 'settings' && <SettingsPage data={data} refresh={refresh} appearance={appearance} />}
        {view.page === 'permissions' && <PermissionsPage />}
        {view.page === 'about' && <AboutPage data={data} appUpdate={appUpdate} />}
        <UpdateDialog controller={appUpdate} />
        {view.page === 'execution' && <ExecutionPage key={view.runId} workspace={view.workspace} runId={view.runId}
          snapshotRun={data.executions.find(run => run.run_id === view.runId)} refresh={refresh}
          backLabel={view.back === 'diagnostics' ? '返回诊断' : '返回执行记录'}
          onBack={() => setView({ page: view.back })} />}
      </div>
    </main>
    <RemoteFolderDialog />
    {directory && <AddDirectoryDialog key={directory} path={directory} action={action} onClose={() => setDirectory(null)} />}
  </div></>;
}

export default App;
