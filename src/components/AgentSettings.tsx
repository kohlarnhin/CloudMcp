import { useState } from 'react';
import { Loader2, TerminalSquare } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import type { Settings, Snapshot } from '../types';
import Button from './ui/button';
import { Input } from './ui/input';
import { SegmentedControl } from './ui/segmented-control';
import { Switch } from './ui/switch';

type Agents = Pick<Settings, 'local_agent' | 'codex_enabled' | 'codex_path' | 'codex_remote' | 'codex_review' | 'pi_enabled' | 'pi_path'>;
type Agent = 'codex' | 'pi';

export const agentNames = { none: '不委派', codex: 'Codex', pi: 'Pi' } as const;
const defaultHelp: Record<Settings['local_agent'], string> = {
  none: '远端 Agent 自己用文件与命令工具完成开发。',
  codex: '远端 Agent 默认把实施交给 Codex，自己负责验收。',
  pi: '远端 Agent 默认把实施交给 Pi，自己负责验收。',
};
const pathInput = 'w-1/2 max-w-[270px] shrink-0 font-mono text-xs';

function pick(settings: Settings): Agents {
  const { local_agent, codex_enabled, codex_path, codex_remote, codex_review, pi_enabled, pi_path } = settings;
  return { local_agent, codex_enabled, codex_path, codex_remote, codex_review, pi_enabled, pi_path };
}

/** 本机 Agent：开启 Codex / Pi 即支持它们，再选默认委派。服务运行中也能改，远端新会话生效。 */
export function AgentSettings({ data, refresh, onSaved }: { data: Snapshot; refresh: () => Promise<void>; onSaved: () => void }) {
  const [draft, setDraft] = useState<Partial<Agents>>({});
  const [saving, setSaving] = useState(false);
  const agents = { ...pick(data.settings), ...draft };
  const dirty = Object.keys(draft).some(key => draft[key as keyof Agents] !== data.settings[key as keyof Agents]);

  const update = <K extends keyof Agents>(key: K, value: Agents[K]) => setDraft(current => ({ ...current, [key]: value }));
  const enable = (agent: Agent, enabled: boolean) => setDraft(current => {
    const next: Partial<Agents> = { ...current, [`${agent}_enabled`]: enabled };
    if (!enabled && agents.local_agent === agent) next.local_agent = 'none';
    if (!enabled && agent === 'codex') next.codex_review = false;
    return next;
  });
  const options = (['none', 'codex', 'pi'] as const)
    .filter(agent => agent === 'none' || agents[`${agent}_enabled`])
    .map(agent => ({ value: agent, label: agentNames[agent] }));
  const onRequest = (['codex', 'pi'] as const).filter(agent => agents[`${agent}_enabled`] && agents.local_agent !== agent);
  const help = defaultHelp[agents.local_agent]
    + (onRequest.length ? ` ${onRequest.map(agent => agentNames[agent]).join('、')} 只在你点名时使用。` : '');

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
      <p className="text-sm font-medium">{agentNames[agent]}</p>
      <p className="settings-help">{description}</p>
    </div>
    <Switch checked={agents[`${agent}_enabled`]} disabled={saving} aria-label={`开启 ${agentNames[agent]}`}
      onCheckedChange={value => enable(agent, value)} />
  </div>;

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
    <div className="h1-group">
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
              默认开启，对保存后的 Codex 执行生效。daemon 已运行且支持当前执行参数时，Codex Portal 可实时监听额度，macOS 权限归启动 daemon 的应用。
              探测失败、daemon 未运行或参数不兼容时，由 CloudMCP 本地执行。
            </p>
          </div>
          <Switch id="codex-remote" checked={agents.codex_remote} disabled={saving} aria-describedby="codex-remote-help"
            onCheckedChange={value => update('codex_remote', value)} />
        </div>
        <div className="h1-list-row">
          <div className="min-w-0">
            <p className="text-sm font-medium">完成后让 Codex 审查</p>
            <p className="settings-help">调用方改完、提交前，先用 codex_exec 只读审查一遍 diff，修掉确认的问题再提交。</p>
          </div>
          <Switch checked={agents.codex_review} disabled={saving} aria-label="完成后让 Codex 审查"
            onCheckedChange={value => update('codex_review', value)} />
        </div>
      </>}
      {agentRow('pi', '开启后支持 pi_exec，使用 ~/.pi 中的模型、密钥、MCP 与 codemode 配置。')}
      {agents.pi_enabled && <div className="h1-list-row">
        <label htmlFor="pi-path" className="text-sm font-medium">Pi 可执行文件</label>
        <Input id="pi-path" required value={agents.pi_path} title={agents.pi_path} disabled={saving}
          onChange={event => update('pi_path', event.target.value)} className={pathInput} />
      </div>}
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
    </div>
  </section>;
}
