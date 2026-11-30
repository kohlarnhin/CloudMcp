import { relaunch } from '@tauri-apps/plugin-process';
import { check, type Update } from '@tauri-apps/plugin-updater';
import { useCallback, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { desktop, preview } from '../lib/desktop';

type UpdateState =
  | { status: 'idle' | 'checking' | 'installed' }
  | { status: 'available'; update: Update; error?: string }
  | { status: 'installing'; update: Update; progress: number | null };

/** 后台定期检查更新的间隔：启动时一次，之后每 6 小时一次。 */
const CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;

/** `?preview&update` shows the update dialog with sample notes in the browser preview. */
function previewUpdate(): UpdateState | null {
  if (!preview || !new URLSearchParams(location.search).has('update')) return null;
  const update = {
    version: '0.1.9',
    currentVersion: __APP_VERSION__,
    date: '2026-11-30 11:30:00.000 +08:00',
    body: '- 新增**更新弹窗**：发现新版本时先展示版本对比和更新内容，再决定是否安装，安装时显示下载进度。\n- 发布流程从 `CHANGELOG.md` 读取更新内容，缺少当前版本的说明时拒绝发布。',
    downloadAndInstall: async (onEvent?: (event: { event: string; data: Record<string, number> }) => void) => {
      onEvent?.({ event: 'Started', data: { contentLength: 100 } });
      for (let i = 0; i < 10; i++) {
        await new Promise(resolve => setTimeout(resolve, 300));
        onEvent?.({ event: 'Progress', data: { chunkLength: 10 } });
      }
      throw new Error('预览模式不会真的安装');
    },
    close: async () => {},
  };
  return { status: 'available', update: update as unknown as Update };
}

export function useAppUpdate(onOpen?: () => void) {
  const [state, setState] = useState<UpdateState>(() => previewUpdate() ?? { status: 'idle' });
  const [open, setOpen] = useState(() => state.status === 'available');
  const busy = useRef(false);
  const announced = useRef<string | null>(null);
  const openRef = useRef(onOpen);
  openRef.current = onOpen;
  const stateRef = useRef(state);
  stateRef.current = state;

  const checkForUpdate = useCallback(async (manual = true) => {
    if (!desktop || busy.current) return;
    // 后台检查不覆盖已发现或正在安装的更新。
    if (!manual && stateRef.current.status !== 'idle') return;
    busy.current = true;
    setState({ status: 'checking' });
    try {
      const update = await check({ timeout: 15_000 });
      if (update) {
        setState({ status: 'available', update });
        if (manual) {
          setOpen(true);
        } else if (announced.current !== update.version) {
          announced.current = update.version;
          toast.info(`CloudMCP v${update.version} 已发布`, {
            description: '查看这次更新了什么，再决定何时安装。',
            duration: Infinity,
            action: { label: '查看更新', onClick: () => { openRef.current?.(); setOpen(true); } },
          });
        }
        return;
      }
      if (manual) toast.success('CloudMCP 已是最新版本');
    } catch (error) {
      if (manual) toast.error('检查更新失败', { description: String(error) });
    } finally {
      busy.current = false;
    }
    setState({ status: 'idle' });
  }, []);

  useEffect(() => {
    if (!import.meta.env.PROD) return;
    void checkForUpdate(false);
    const interval = window.setInterval(() => { void checkForUpdate(false); }, CHECK_INTERVAL_MS);
    return () => window.clearInterval(interval);
  }, [checkForUpdate]);

  const installUpdate = async () => {
    if (state.status !== 'available' || busy.current) return;
    const { update } = state;
    busy.current = true;
    setState({ status: 'installing', update, progress: null });
    let total = 0;
    let received = 0;
    try {
      await update.downloadAndInstall(event => {
        if (event.event === 'Started') total = event.data.contentLength ?? 0;
        if (event.event === 'Progress') {
          received += event.data.chunkLength;
          if (total > 0) setState({ status: 'installing', update, progress: Math.min(100, Math.round(received / total * 100)) });
        }
        if (event.event === 'Finished') setState({ status: 'installing', update, progress: 100 });
      }, { timeout: 180_000 });
    } catch (error) {
      setState({ status: 'available', update, error: String(error) });
      return;
    } finally {
      busy.current = false;
    }

    setState({ status: 'installed' });
    void update.close().catch(() => {});
    try {
      await relaunch();
    } catch (error) {
      toast.error('更新已安装，请手动重启 CloudMCP', { description: String(error) });
    }
  };

  const openDialog = useCallback(() => setOpen(true), []);
  const closeDialog = useCallback(() => { if (stateRef.current.status !== 'installing') setOpen(false); }, []);
  return { state, open, openDialog, closeDialog, checkForUpdate, installUpdate };
}

export type AppUpdateController = ReturnType<typeof useAppUpdate>;
