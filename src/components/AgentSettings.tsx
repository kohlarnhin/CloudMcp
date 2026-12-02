import { useState, type ReactNode } from 'react';
import { Tabs } from 'radix-ui';
import { Loader2, TerminalSquare } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import type { Settings, Snapshot } from '../types';
import Button from './ui/button';
import { Input } from './ui/input';
import { SegmentedControl } from './ui/segmented-control';
import { Switch } from './ui/switch';

type Agents = Pick<Settings, 'local_agent' | 'codex_enabled' | 'codex_path' | 'codex_remote' | 'codex_review' | 'pi_enabled' | 'pi_path' | 'pi_review'>;
type Agent = 'codex' | 'pi';
type Tab = 'delegation' | Agent;
const tabs: { id: Tab; label: string }[] = [
  { id: 'delegation', label: '默认委派' },
  { id: 'codex', label: 'Codex' },
  { id: 'pi', label: 'Pi' },
];

export const agentNames = { none: '不委派', codex: 'Codex', pi: 'Pi' } as const;
const defaultHelp: Record<Settings['local_agent'], string> = {
  none: '远端 Agent 自己用文件与命令工具完成所有工作，包括修复审查意见。',
  codex: '远端 Agent 把所有工作都交给 Codex（实现、调查、修复审查意见），自己负责验收。',
  pi: '远端 Agent 把所有工作都交给 Pi（实现、调查、修复审查意见），自己负责验收。',
};
const pathInput = 'w-1/2 max-w-[270px] shrink-0 font-mono text-xs';

function pick(settings: Settings): Agents {
  const { local_agent, codex_enabled, codex_path, codex_remote, codex_review, pi_enabled, pi_path, pi_review } = settings;
  return { local_agent, codex_enabled, codex_path, codex_remote, codex_review, pi_enabled, pi_path, pi_review };
}

/** 本机 Agent：分「默认委派」「Codex」「Pi」三页设置，审查开关在「默认委派」页，按已启用的 Agent 各一个、互相独立，共用一个保存。服务运行中也能改，远端新会话生效。 */
export function AgentSettings({ data, refresh, onSaved }: { data: Snapshot; refresh: () => Promise<void>; onSaved: () => void }) {
  const [draft, setDraft] = useState<Partial<Agents>>({});
  const [saving, setSaving] = useState(false);
  const [tab, setTab] = useState<Tab>('delegation');
  const agents = { ...pick(data.settings), ...draft };
  const dirty = Object.keys(draft).some(key => draft[key as keyof Agents] !== data.settings[key as keyof Agents]);

  const update = <K extends keyof Agents>(key: K, value: Agents[K]) => setDraft(current => ({ ...current, [key]: value }));
  const enable = (agent: Agent, enabled: boolean) => setDraft(current => {
    const next: Partial<Agents> = { ...current, [`${agent}_enabled`]: enabled };
    if (!enabled && agents.local_agent === agent) next.local_agent = 'none';
    if (!enabled) next[`${agent}_review`] = false;
    return next;
  });
  const options = (['none', 'codex', 'pi'] as const)
    .filter(agent => agent === 'none' || agents[`${agent}_enabled`])
    .map(agent => ({ value: agent, label: agentNames[agent] }));
  const onRequest = (['codex', 'pi'] as const).filter(agent => agents[`${agent}_enabled`] && agents.local_agent !== agent);
  const help = defaultHelp[agents.local_agent]
    + (onRequest.length ? ` 除你开启的审查外，仅在你指定时使用 ${onRequest.map(agent => agentNames[agent]).join('、')}。` : '');

  const save = async () => {
    setSaving(true);
    try {
      await native('save_agents', { agents });
      await refresh();
      setDraft({});
      onSaved();
      toast.success(data.server_running ? '已保存，远端新会话将使用更新后的 Agent 工具与提示词' : '已保存');
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  const agentRow = (agent: Agent, description: string) => <div className="h1-list-row">
    <div className="min-w-0">
      <p className="text-sm font-medium">启用 {agentNames[agent]}</p>
      <p className="settings-help">{description}</p>
    </div>
    <Switch checked={agents[`${agent}_enabled`]} disabled={saving} aria-label={`开启 ${agentNames[agent]}`}
      onCheckedChange={value => enable(agent, value)} />
  </div>;

  const reviewRow = (agent: Agent, note: string) => <div className="h1-list-row">
    <div className="min-w-0">
      <p className="text-sm font-medium">完成后让 {agentNames[agent]} 审查</p>
      <p id={`${agent}-review-help`} className="settings-help">
        开启后，代码改完且检查通过时，调用方须在推送或发布前请 {agentNames[agent]} 审查本次任务的改动（可先本地提交再审查该提交）{note}，不论默认委派是谁。
        审查只是建议：调用方逐条决定是否采纳，有权驳回不认可的意见并向你说明理由，绝不为了过审而改代码。采纳的问题无需你批准，按默认委派修复并复跑检查，再交回同一审查会话复审，直到没有要采纳的问题（最多 3 轮，仍未解决就停下问你）。审查全部通过且没有驳回的意见时，调用方按任务自行提交、推送或发布；有驳回的意见时，先向你逐条说明理由，不自行推送或发布。
      </p>
    </div>
    <Switch checked={agents[`${agent}_review`]} disabled={saving} aria-label={`完成后让 ${agentNames[agent]} 审查`}
      aria-describedby={`${agent}-review-help`} onCheckedChange={value => update(`${agent}_review`, value)} />
  </div>;

  const delegationPanel = <>
    <div className="h1-list-row">
      <div className="min-w-0">
        <p id="delegation-default" className="text-sm font-medium">默认委派</p>
        <p className="settings-help">{help}</p>
      </div>
      {options.length > 1
        ? <SegmentedControl labelledBy="delegation-default" value={agents.local_agent} options={options} disabled={saving}
          className="dash-segments" onChange={value => update('local_agent', value)} />
        : <span className="settings-help shrink-0">开启 Codex 或 Pi 后可选</span>}
    </div>
    {agents.codex_enabled && reviewRow('codex', '')}
    {agents.pi_enabled && reviewRow('pi', '')}
    {agents.local_agent !== 'codex' && <div className="h1-list-row settings-toolchain">
      <TerminalSquare size={16} className="mt-0.5 shrink-0 text-muted-foreground" aria-hidden="true" />
      <div className="min-w-0 flex-1">
        <p className="text-sm font-medium">命令放开开发工具链</p>
        <p className="settings-help">
          command_exec 使用你的主目录，可用 git（含 SSH 与全局配置）、cargo / rustup、pnpm / npm / yarn / bun 与 Xcode 命令行工具；
          写入仍限于授权目录、工具链缓存和临时目录。
        </p>
      </div>
    </div>}
  </>;

  const codexPanel = <>
    {agentRow('codex', '开启后支持 codex_exec 与 codex_portal，使用本机 Codex 的账号和配置。')}
    {agents.codex_enabled && <>
      <div className="h1-list-row">
        <label htmlFor="codex-path" className="text-sm font-medium">Codex 可执行文件</label>
        <Input id="codex-path" required value={agents.codex_path} title={agents.codex_path} disabled={saving}
          onChange={event => update('codex_path', event.target.value)} className={pathInput} />
      </div>
      <div className="h1-list-row">
        <div className="min-w-0">
          <label htmlFor="codex-remote" className="text-sm font-medium">通过 app-server 执行（--remote）</label>
          <p id="codex-remote-help" className="settings-help">
            默认开启，对保存后的 Codex 执行生效。CloudMCP 在 daemon 上设置工作目录与权限，Codex Portal 可实时监听额度，macOS 权限归启动 daemon 的应用。
            daemon 不可用或会话准备失败时，由 CloudMCP 本地执行。
          </p>
        </div>
        <Switch id="codex-remote" checked={agents.codex_remote} disabled={saving} aria-describedby="codex-remote-help"
          onCheckedChange={value => update('codex_remote', value)} />
      </div>
    </>}
  </>;

  const piPanel = <>
    {agentRow('pi', '开启后支持 pi_exec，使用 ~/.pi 中的模型、密钥、MCP 与 codemode 配置。')}
    {agents.pi_enabled && <>
      <div className="h1-list-row">
        <label htmlFor="pi-path" className="text-sm font-medium">Pi 可执行文件</label>
        <Input id="pi-path" required value={agents.pi_path} title={agents.pi_path} disabled={saving}
          onChange={event => update('pi_path', event.target.value)} className={pathInput} />
      </div>
    </>}
  </>;

  const panels: Record<Tab, ReactNode> = { delegation: delegationPanel, codex: codexPanel, pi: piPanel };

  return <section className="dash-section" aria-labelledby="delegation-agents" data-agent-settings>
    <header className="dash-section-heading">
      <h2 className="h1-group-title" id="delegation-agents">本机 Agent</h2>
      {dirty && <div className="flex items-center gap-2">
        <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={() => setDraft({})}>撤销</Button>
        <Button type="button" size="sm" className="min-w-[72px]" disabled={saving} onClick={() => { void save(); }} data-save-agents>
          {saving && <Loader2 className="animate-spin" />}保存
        </Button>
      </div>}
    </header>
    {/* Radix Tabs 负责方向键切换、Tab 顺序和标签与面板的关联。 */}
    <Tabs.Root value={tab} onValueChange={value => setTab(value as Tab)}>
      <Tabs.List className="mb-2 flex flex-wrap gap-1.5" aria-label="本机 Agent 设置">
        {tabs.map(({ id, label }) => <Tabs.Trigger key={id} value={id} className="proxy-source" data-agent-tab={id}>
          {label}{id !== 'delegation' && <span className="proxy-source-count">{!agents[`${id}_enabled`] ? '未开启' : '已开启'}</span>}
        </Tabs.Trigger>)}
      </Tabs.List>
      {tabs.map(({ id }) => <Tabs.Content key={id} value={id} className="h1-group">{panels[id]}</Tabs.Content>)}
    </Tabs.Root>
  </section>;
}
