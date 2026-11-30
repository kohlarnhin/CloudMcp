import { useCallback, useEffect, useState } from 'react';
import { Loader2, RotateCcw } from 'lucide-react';
import { toast } from 'sonner';
import { native } from '../lib/desktop';
import type { PromptMode, PromptsOverview } from '../types';
import Button from './ui/button';
import { SegmentedControl } from './ui/segmented-control';

const modeLabels: Record<PromptMode, string> = { none: '不委派', codex: 'Codex', pi: 'Pi' };
const modeHelp: Record<PromptMode, string> = {
  none: '远端 Agent 自己读写、构建和提交，CloudMCP 只提供文件与命令工具。',
  codex: '远端 Agent 把实施交给本机 Codex（codex_exec），自己负责验收与提交。',
  pi: '远端 Agent 把实施交给本机 Pi（pi_exec），自己负责验收与提交。',
};

export function PromptsPage({ onOpenSettings }: { onOpenSettings: () => void }) {
  const [data, setData] = useState<PromptsOverview | null>(null);
  const [mode, setMode] = useState<PromptMode>('none');
  const [drafts, setDrafts] = useState<Partial<Record<PromptMode, string>>>({});
  const [saving, setSaving] = useState(false);

  const load = useCallback(async () => {
    try {
      const next = await native<PromptsOverview>('prompts_get');
      setData(next);
      return next;
    } catch (error) {
      toast.error(String(error));
      return null;
    }
  }, []);
  // Open on the prompt that is in effect for the current delegation choice.
  useEffect(() => { void load().then(next => { if (next) setMode(next.active); }); }, [load]);

  if (!data) return <p className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />读取中…</p>;

  const entry = data.modes.find(m => m.mode === mode)!;
  const saved = entry.custom ?? entry.default;
  const text = drafts[mode] ?? saved;
  const dirty = text !== saved;
  const custom = entry.custom !== null;
  const options = data.modes.map(m => ({
    value: m.mode,
    label: m.mode === data.active ? `${modeLabels[m.mode]} · 当前` : modeLabels[m.mode],
  }));

  const save = async (value: string | null) => {
    setSaving(true);
    try {
      await native('prompts_save', { mode, text: value });
      setDrafts(current => { const next = { ...current }; delete next[mode]; return next; });
      toast.success(value === null ? '已恢复默认提示词' : '已保存，远端新建会话后生效');
      await load();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>提示词</h1>
        <p className="dash-page-description">远端 Agent 连接时收到的说明。每种委派方式各有一份，切换委派后自动使用对应的那份。</p>
      </div>
    </header>

    <section className="h1-group prompt-card" data-prompts>
      <div className="prompt-card-head">
        <SegmentedControl label="委派方式" value={mode} options={options} disabled={saving}
          className="dash-segments" onChange={value => setMode(value)} />
        <span className="dash-kind" data-prompt-state>{dirty ? '未保存' : custom ? '已自定义' : '默认'}</span>
      </div>
      <p className="settings-help">
        {modeHelp[mode]}
        {mode !== data.active && <> 当前委派是「{modeLabels[data.active]}」，这份要在<button type="button" className="prompt-link" onClick={onOpenSettings}>设置</button>里切换后才生效。</>}
      </p>
      <textarea aria-label={`${modeLabels[mode]}提示词`} className="proxy-field prompt-editor" value={text} spellCheck={false} disabled={saving}
        onChange={event => setDrafts(current => ({ ...current, [mode]: event.target.value }))} data-prompt-editor />
      <div className="prompt-card-foot">
        <span className="settings-help">{text.length.toLocaleString()} / 20,000 字符</span>
        <div className="flex items-center gap-2">
          {dirty && <Button type="button" variant="ghost" size="sm" disabled={saving}
            onClick={() => setDrafts(current => { const next = { ...current }; delete next[mode]; return next; })}>撤销修改</Button>}
          <Button type="button" variant="outline" size="sm" disabled={saving || (!custom && !dirty)}
            onClick={() => { void save(null); }} data-prompt-reset><RotateCcw />恢复默认</Button>
          <Button type="button" size="sm" className="min-w-[72px]" disabled={saving || !dirty || !text.trim()}
            onClick={() => { void save(text); }} data-prompt-save>{saving && <Loader2 className="animate-spin" />}保存</Button>
        </div>
      </div>
    </section>

    <p className="directory-legend">已启用的 MCP 转发与 Skill 会自动在末尾追加说明，不用手写；修改在远端新建会话后生效。</p>
  </>;
}
