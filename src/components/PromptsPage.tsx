import { useCallback, useEffect, useState } from 'react';
import { Loader2, RotateCcw } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import type { PromptsOverview, Snapshot } from '../types';
import { AgentSettings } from './AgentSettings';
import Button from './ui/button';

/** Agent 页：本机 Agent 开关与默认委派，加上唯一一份提示词。 */
export function PromptsPage({ data: snapshot, refresh }: { data: Snapshot; refresh: () => Promise<void> }) {
  const [data, setData] = useState<PromptsOverview | null>(null);
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const load = useCallback(async () => {
    try {
      setData(await native<PromptsOverview>('prompts_get'));
    } catch (error) {
      toast.error(String(error));
    }
  }, []);
  useEffect(() => { void load(); }, [load]);

  const save = async (value: string | null) => {
    setSaving(true);
    try {
      await native('prompts_save', { text: value });
      setDraft(null);
      toast.success(value === null ? '已恢复默认提示词' : '已保存，远端新建会话后生效');
      await load();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  const saved = data ? data.custom ?? data.default : '';
  const text = draft ?? saved;
  const dirty = data !== null && text !== saved;
  const custom = data?.custom != null;

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>Agent</h1>
        <p className="dash-page-description">选择 CloudMCP 支持哪些本机 Agent、默认交给谁，以及远端 Agent 连接时收到的提示词。修改在远端新建会话后生效。</p>
      </div>
    </header>

    <AgentSettings data={snapshot} refresh={refresh} onSaved={() => { void load(); }} />

    <section className="dash-section" aria-labelledby="agent-prompt">
      <h2 className="h1-group-title dash-section-title" id="agent-prompt">提示词</h2>
      {!data ? <p className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />读取中…</p>
        : <div className="h1-group prompt-card" data-prompts>
          <div className="prompt-card-head">
            <p className="settings-help">远端 Agent 连接时先收到这段，再收到下面自动写入的部分。</p>
            <span className="dash-kind" data-prompt-state>{dirty ? '未保存' : custom ? '已自定义' : '默认'}</span>
          </div>
          <textarea aria-label="提示词" className="proxy-field prompt-editor" value={text} spellCheck={false} disabled={saving}
            onChange={event => setDraft(event.target.value)} data-prompt-editor />
          <div className="prompt-card-foot">
            <span className="settings-help">{text.length.toLocaleString()} / 20,000 字符</span>
            <div className="flex items-center gap-2">
              {dirty && <Button type="button" variant="ghost" size="sm" disabled={saving} onClick={() => setDraft(null)}>撤销修改</Button>}
              <Button type="button" variant="outline" size="sm" disabled={saving || (!custom && !dirty)}
                onClick={() => { void save(null); }} data-prompt-reset><RotateCcw />恢复默认</Button>
              <Button type="button" size="sm" className="min-w-[72px]" disabled={saving || !dirty || !text.trim()}
                onClick={() => { void save(text); }} data-prompt-save>{saving && <Loader2 className="animate-spin" />}保存</Button>
            </div>
          </div>
          <div className="prompt-appendix" data-prompt-appendix>
            <p className="text-[12px] font-medium text-muted-foreground">自动写入（随上面的本机 Agent 设置变化）</p>
            <pre>{data.appendix}</pre>
          </div>
        </div>}
    </section>

    <p className="directory-legend">已启用的 MCP 转发与 Skill 也会自动在末尾追加说明，不用手写。</p>
  </>;
}
