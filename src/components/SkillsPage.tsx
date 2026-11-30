import { useCallback, useEffect, useMemo, useState } from 'react';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { BookOpen, Download, FolderOpen, Loader2, Pencil, Plus, Trash2 } from 'lucide-react';
import { toast } from 'sonner';
import { desktop, native, preview } from '../lib/desktop';
import type { Skill, SkillCandidate, SkillSource } from '../types';
import Button from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { Empty, EmptyDescription, EmptyTitle } from './ui/empty';
import { Input } from './ui/input';
import { SegmentedControl } from './ui/segmented-control';
import { Switch } from './ui/switch';
import { Field } from './McpPage';

const textarea = 'proxy-field block w-full resize-y select-text px-3 py-2 font-mono text-xs leading-5 outline-none placeholder:text-[var(--h1-label)]';
const template = `---
name: my-skill
description: 什么时候用这个 Skill，以及它能做什么（远端 Agent 靠这句话决定是否读取）。
---

# My skill

## 步骤
1. …
`;

function EditorDialog({ initial, onClose, onSaved }: {
  initial: Skill | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [name, setName] = useState(initial?.name ?? '');
  const [content, setContent] = useState(initial ? '' : template);
  const [loading, setLoading] = useState(Boolean(initial));
  const [saving, setSaving] = useState(false);
  const [nameTouched, setNameTouched] = useState(Boolean(initial));

  useEffect(() => {
    if (!initial) return;
    native<{ content: string }>('skill_read', { name: initial.name })
      .then(result => setContent(result.content))
      .catch(error => toast.error(String(error)))
      .finally(() => setLoading(false));
  }, [initial]);

  // A new skill takes its name from the front matter until the name is edited by hand.
  useEffect(() => {
    if (nameTouched || !content.trim()) return;
    const timer = setTimeout(() => {
      native<{ name: string }>('skill_parse', { text: content }).then(result => { if (result.name) setName(result.name); }).catch(() => {});
    }, 250);
    return () => clearTimeout(timer);
  }, [content, nameTouched]);

  const save = async () => {
    setSaving(true);
    try {
      await native('skill_save', { name, content, original: initial?.name ?? null });
      toast.success(initial ? '已保存' : '已添加');
      onSaved();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setSaving(false);
    }
  };

  return <Dialog open onOpenChange={open => { if (!open && !saving) onClose(); }}>
    <DialogContent className="proxy-dialog flex max-w-[620px] flex-col gap-4 p-6" hideClose={saving} data-skill-editor>
      <DialogHeader>
        <DialogTitle>{initial ? '编辑 Skill' : '新建 Skill'}</DialogTitle>
        <DialogDescription>远端 Agent 先看到名称和 description，需要时再用 skill_read 读取全文。</DialogDescription>
      </DialogHeader>
      <form id="skill-editor-form" className="proxy-dialog-body space-y-4" onSubmit={event => { event.preventDefault(); if (!saving) void save(); }}>
        <Field id="skill-name" label="名称" hint="字母、数字、- _ .，同时是目录名" required>
          <Input id="skill-name" required value={name} maxLength={64} disabled={saving} placeholder="例如 release-notes"
            onChange={event => { setNameTouched(true); setName(event.target.value); }} className="proxy-field font-mono text-xs" />
        </Field>
        <Field id="skill-content" label="SKILL.md" hint="开头的 front matter 需要 description" required>
          {loading
            ? <p className="flex items-center gap-2 py-6 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />读取中…</p>
            : <textarea id="skill-content" className={textarea + ' min-h-[300px]'} value={content} spellCheck={false} disabled={saving}
              onChange={event => setContent(event.target.value)} data-skill-content />}
        </Field>
        {initial && initial.files.length > 0 && <Field label="附带文件" hint={`${initial.files.length} 个，远端用 skill_read 的 path 读取`}>
          <ul className="proxy-import-list skill-files">
            {initial.files.slice(0, 20).map(file => <li key={file} className="proxy-import-note dash-truncate font-mono" title={file}>{file}</li>)}
            {initial.files.length > 20 && <li className="proxy-import-note">还有 {initial.files.length - 20} 个…</li>}
          </ul>
        </Field>}
      </form>
      <div className="proxy-dialog-footer">
        <Button type="button" variant="outline" size="sm" disabled={saving} onClick={onClose}>取消</Button>
        <Button type="submit" size="sm" form="skill-editor-form" disabled={saving || loading || !name.trim()} className="min-w-[84px]">
          {saving && <Loader2 className="animate-spin" />}{initial ? '保存' : '添加'}
        </Button>
      </div>
    </DialogContent>
  </Dialog>;
}

const importModes = [
  { value: 'client', label: '从客户端' },
  { value: 'paste', label: '粘贴 SKILL.md' },
] as const;

function ImportDialog({ existing, onClose, onImported }: {
  existing: Skill[];
  onClose: () => void;
  onImported: () => void;
}) {
  const names = useMemo(() => new Set(existing.map(skill => skill.name)), [existing]);
  const [mode, setMode] = useState<'client' | 'paste'>('client');
  const [sources, setSources] = useState<SkillSource[] | null>(null);
  const [source, setSource] = useState('');
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [text, setText] = useState('');
  const [parsed, setParsed] = useState<{ name: string; description: string } | null>(null);
  const [busy, setBusy] = useState(false);

  const adopt = useCallback((found: SkillSource[], focus?: string) => {
    setSources(found);
    setSource(focus ?? found.find(s => s.skills.length > 0)?.source ?? found[0]?.source ?? '');
  }, []);
  useEffect(() => {
    native<SkillSource[]>('skill_import_sources').then(found => {
      adopt(found);
      setPicked(new Set(found.flatMap(s => s.skills.filter(skill => !names.has(skill.name)).map(skill => skill.path))));
      if (!found.some(s => s.skills.length > 0)) setMode('paste');
    }).catch(error => { toast.error(String(error)); setSources([]); setMode('paste'); });
  }, [adopt, names]);

  useEffect(() => {
    if (!text.trim()) { setParsed(null); return; }
    const timer = setTimeout(() => {
      native<{ name: string; description: string }>('skill_parse', { text }).then(setParsed).catch(() => setParsed(null));
    }, 250);
    return () => clearTimeout(timer);
  }, [text]);

  const pickFolder = async () => {
    const path = desktop ? await openDialog({ directory: true, multiple: false, title: '选择 Skill 文件夹（含 SKILL.md）或存放多个 Skill 的目录' }) : '/Users/me/skills';
    if (typeof path !== 'string') return;
    const skills = await native<SkillCandidate[]>('skill_scan', { path });
    if (skills.length === 0) { toast.error('这个文件夹里没有找到 SKILL.md'); return; }
    const label = path.split('/').filter(Boolean).pop() ?? path;
    adopt([...(sources ?? []).filter(s => s.path !== path), { source: label, path, skills }], label);
    setPicked(current => new Set([...current, ...skills.map(skill => skill.path)]));
    setMode('client');
  };

  const current = sources?.find(s => s.source === source) ?? null;
  const toggle = (path: string) => setPicked(set => {
    const next = new Set(set);
    if (next.has(path)) next.delete(path); else next.add(path);
    return next;
  });
  const chosen = (sources ?? []).flatMap(s => s.skills).filter(skill => picked.has(skill.path));
  const pasteReady = Boolean(parsed?.name && parsed.description);

  const run = async () => {
    setBusy(true);
    try {
      if (mode === 'paste') {
        await native('skill_save', { name: parsed!.name, content: text, original: null });
        toast.success(`已添加 ${parsed!.name}`);
      } else {
        const added = await native<string[]>('skill_import', { paths: [...new Set(chosen.map(skill => skill.path))] });
        toast.success(`已导入 ${added.length} 个 Skill`);
      }
      onImported();
    } catch (error) {
      toast.error(String(error));
    } finally {
      setBusy(false);
    }
  };

  const currentSkills = current?.skills ?? [];
  const all = currentSkills.length > 0 && currentSkills.every(skill => picked.has(skill.path));
  return <Dialog open onOpenChange={open => { if (!open && !busy) onClose(); }}>
    <DialogContent className="proxy-dialog flex max-w-[560px] flex-col gap-4 p-6" hideClose={busy} data-skill-import>
      <DialogHeader>
        <DialogTitle>导入 Skill</DialogTitle>
        <DialogDescription>复制整个 Skill 文件夹到 CloudMCP，原文件不受影响。同名 Skill 导入后会加数字后缀。</DialogDescription>
      </DialogHeader>
      <div className="proxy-dialog-body space-y-4">
        <div className="flex items-center justify-between gap-3">
          <SegmentedControl label="导入方式" value={mode} options={importModes} disabled={busy}
            className="dash-segments w-fit" onChange={value => setMode(value)} />
          <button type="button" className="h1-tag" disabled={busy} onClick={() => { void pickFolder().catch(error => toast.error(String(error))); }} data-skill-pick-folder>
            <FolderOpen size={12} aria-hidden="true" />选择文件夹…
          </button>
        </div>

        {mode === 'client' ? (!sources
          ? <p className="flex items-center gap-2 py-6 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />正在查找…</p>
          : sources.length === 0
            ? <p className="py-6 text-sm text-muted-foreground">没有在本机找到 Claude Code、Codex、Pi 或 Cursor 的 skills 目录，可以选择文件夹或粘贴 SKILL.md。</p>
            : <div className="space-y-3">
              <div className="flex flex-wrap gap-1.5" role="tablist" aria-label="导入来源">
                {sources.map(s => {
                  const count = s.skills.filter(skill => picked.has(skill.path)).length;
                  return <button key={s.path} type="button" role="tab" aria-selected={s.source === source}
                    className="proxy-source" data-import-source={s.source} onClick={() => setSource(s.source)}>
                    {s.source}<span className="proxy-source-count">{count ? `${count}/${s.skills.length}` : s.skills.length}</span>
                  </button>;
                })}
              </div>
              {current && <>
                <p className="settings-help dash-truncate px-1 font-mono" title={current.path}>{current.path}</p>
                <div className="proxy-import-list">
                  {currentSkills.length > 1 && <label className="proxy-import-row proxy-import-all">
                    <input type="checkbox" className="size-4 shrink-0 accent-[hsl(var(--primary))]" checked={all}
                      onChange={() => setPicked(set => {
                        const next = new Set(set);
                        currentSkills.forEach(skill => { if (all) next.delete(skill.path); else next.add(skill.path); });
                        return next;
                      })} />
                    <span className="text-xs text-muted-foreground">全选 {currentSkills.length} 个</span>
                  </label>}
                  {currentSkills.length === 0 && <p className="proxy-import-note">这个目录里没有 Skill。</p>}
                  {currentSkills.map(skill => <label key={skill.path} className="proxy-import-row" data-import-skill={skill.name}>
                    <input type="checkbox" className="size-4 shrink-0 accent-[hsl(var(--primary))]" checked={picked.has(skill.path)} onChange={() => toggle(skill.path)} />
                    <span className="min-w-0 flex-1">
                      <span className="flex min-w-0 items-center gap-2">
                        <span className="dash-truncate text-sm font-medium">{skill.name}</span>
                        {names.has(skill.name) && <span className="dash-kind" title="已有同名 Skill，导入后会加数字后缀">重名</span>}
                      </span>
                      <span className="settings-help dash-truncate block" title={skill.description}>{skill.description || '没有 description'}</span>
                    </span>
                  </label>)}
                </div>
              </>}
            </div>)
          : <div className="space-y-3">
            <textarea aria-label="SKILL.md" className={textarea + ' min-h-[220px]'} value={text} spellCheck={false} disabled={busy}
              placeholder={template} onChange={event => setText(event.target.value)} data-skill-paste />
            {text.trim() && <p className={'settings-help px-1 ' + (pasteReady ? '' : 'text-destructive')}>
              {pasteReady ? <>将添加为 <span className="font-mono text-foreground">{parsed!.name}</span>{names.has(parsed!.name) && '（已存在，需要先改名）'}</> : '需要以 --- 包裹的 front matter，并包含 name 和 description。'}
            </p>}
          </div>}
      </div>
      <div className="proxy-dialog-footer">
        <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onClose}>取消</Button>
        <Button type="button" size="sm" className="min-w-[84px]" onClick={() => { void run(); }} data-skill-import-run
          disabled={busy || (mode === 'paste' ? !pasteReady || names.has(parsed?.name ?? '') : chosen.length === 0)}>
          {busy && <Loader2 className="animate-spin" />}{mode === 'paste' ? '添加' : chosen.length ? `导入 ${chosen.length} 个` : '导入'}
        </Button>
      </div>
    </DialogContent>
  </Dialog>;
}

export function SkillsPage() {
  const [skills, setSkills] = useState<Skill[] | null>(null);
  const [editing, setEditing] = useState<Skill | null | 'new'>(null);
  const [importing, setImporting] = useState(false);

  const refresh = useCallback(async () => {
    if (!desktop && !preview) { setSkills([]); return; }
    try {
      setSkills(await native<Skill[]>('skill_list'));
    } catch (error) {
      toast.error(String(error));
      setSkills([]);
    }
  }, []);
  useEffect(() => { void refresh(); }, [refresh]);

  const toggle = async (skill: Skill, enabled: boolean) => {
    try {
      await native('skill_toggle', { name: skill.name, enabled });
      await refresh();
    } catch (error) {
      toast.error(String(error));
    }
  };
  const remove = async (skill: Skill) => {
    if (!window.confirm(`删除 Skill「${skill.name}」及其文件？`)) return;
    try {
      await native('skill_remove', { name: skill.name });
      await refresh();
    } catch (error) {
      toast.error(String(error));
    }
  };

  return <>
    <header className="dash-page-heading">
      <div>
        <h1>Skill</h1>
        <p className="dash-page-description">把常用做法写成 Skill，远端 Agent 通过 skill_list、skill_read 按需读取；远端新建会话后生效。</p>
      </div>
      <div className="flex items-center gap-2">
        <button type="button" className="h1-button" onClick={() => setImporting(true)} data-skill-import-open>
          <Download size={13} aria-hidden="true" />导入
        </button>
        <button type="button" className="h1-button h1-button-primary" onClick={() => setEditing('new')} data-skill-add>
          <Plus size={13} aria-hidden="true" />新建
        </button>
      </div>
    </header>

    {skills === null ? <p className="flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />读取中…</p>
      : skills.length === 0 ? <Empty data-skill-empty>
        <BookOpen className="size-7 text-muted-foreground" aria-hidden="true" />
        <EmptyTitle>还没有 Skill</EmptyTitle>
        <EmptyDescription>可以新建，或从 Claude Code、Codex、Pi 的 skills 目录导入。</EmptyDescription>
      </Empty>
        : <ul className="h1-group" aria-label="Skill">
          {skills.map(skill => <li key={skill.name} className="proxy-row" data-skill={skill.name}>
            <div className="proxy-row-main">
              <div className="flex min-w-0 items-center gap-2">
                <span className="dash-truncate text-sm font-semibold">{skill.name}</span>
                {skill.files.length > 0 && <span className="dash-kind">{skill.files.length} 个文件</span>}
              </div>
              <p className="settings-help skill-description" title={skill.description}>{skill.description}</p>
            </div>
            <div className="proxy-row-actions">
              <Button type="button" variant="ghost" size="icon-sm" aria-label={`编辑 ${skill.name}`} onClick={() => setEditing(skill)}><Pencil /></Button>
              <Button type="button" variant="ghost" size="icon-sm" aria-label={`删除 ${skill.name}`} onClick={() => { void remove(skill); }}><Trash2 /></Button>
              <Switch checked={skill.enabled} aria-label={`启用 ${skill.name}`} onCheckedChange={value => { void toggle(skill, value); }} />
            </div>
          </li>)}
        </ul>}

    <p className="directory-legend">Skill 保存在 CloudMCP 的数据目录里；其中的命令由远端 Agent 通过 command_exec 在授权目录内执行。</p>

    {editing && <EditorDialog initial={editing === 'new' ? null : editing} onClose={() => setEditing(null)}
      onSaved={() => { setEditing(null); void refresh(); }} />}
    {importing && skills && <ImportDialog existing={skills} onClose={() => setImporting(false)}
      onImported={() => { setImporting(false); void refresh(); }} />}
  </>;
}
