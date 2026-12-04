import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { desktop } from '../lib/desktop';

type FolderPermission = 'desktop' | 'documents' | 'downloads';
export type Permission = 'fullDiskAccess' | 'screenCapture' | 'accessibility' | 'automation' | FolderPermission;
export type PermissionStatus = 'granted' | 'denied' | 'unknown';
type PermissionsStatus = Record<Permission, PermissionStatus>;

function isFolder(permission: Permission): permission is FolderPermission {
  return permission === 'desktop' || permission === 'documents' || permission === 'downloads';
}

export function usePermissions(enabled: boolean) {
  const [statuses, setStatuses] = useState<PermissionsStatus | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [folderChecks, setFolderChecks] = useState<Partial<Record<FolderPermission, PermissionStatus>>>({});
  const [screenCaptureChange, setScreenCaptureChange] = useState<PermissionStatus | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [isChecking, setIsChecking] = useState(false);
  const [isActing, setIsActing] = useState(false);
  const latestCheck = useRef(0);
  const actionInProgress = useRef(false);

  const refresh = useCallback(async () => {
    const check = ++latestCheck.current;
    setIsChecking(true);
    try {
      const next = await invoke<PermissionsStatus>('permissions_status');
      if (check !== latestCheck.current) return;
      setStatuses(next);
      setCheckError(null);
    } catch (error) {
      if (check !== latestCheck.current) return;
      if (error === 'unsupported') {
        setUnsupported(true);
      } else {
        setCheckError(`权限检测失败（${String(error)}）`);
      }
    } finally {
      if (check === latestCheck.current) setIsChecking(false);
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    if (!desktop) {
      setUnsupported(true);
      return;
    }
    let active = true;
    void refresh();
    const listener = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (active && focused) void refresh();
    });
    return () => {
      active = false;
      void listener.then(unlisten => unlisten(), () => {});
    };
  }, [enabled, refresh]);

  const getStatus = (permission: Permission): PermissionStatus => {
    const checked = statuses?.[permission] ?? 'unknown';
    if (checked === 'granted') return checked;
    // After opening Settings the grant can only be confirmed by a restart, unless a check says denied.
    if (permission === 'screenCapture' && screenCaptureChange !== null && checked !== 'denied') return screenCaptureChange;
    if (isFolder(permission)) return folderChecks[permission] ?? checked;
    return checked;
  };

  const recheck = (permission: Permission) => {
    setActionError(null);
    if (isFolder(permission)) {
      // A passive check can only confirm Full Disk Access for a protected folder.
      setFolderChecks(current => ({ ...current, [permission]: 'unknown' }));
    }
    void refresh();
  };

  /** 页头「重新检测」：一次清空文件夹检测缓存，只发起一次全量检测。 */
  const recheckAll = () => {
    setActionError(null);
    setFolderChecks({});
    void refresh();
  };

  const act = async (permission: Permission, action: 'request' | 'settings') => {
    if (actionInProgress.current) return;
    actionInProgress.current = true;
    setIsActing(true);
    setActionError(null);
    try {
      if (action === 'settings') {
        await invoke('permission_open_settings', { permission });
        if (permission === 'screenCapture' && getStatus(permission) !== 'granted') {
          setScreenCaptureChange('unknown');
        }
        if (isFolder(permission)) setFolderChecks({});
      } else {
        const result = await invoke<PermissionStatus>('permission_request', { permission });
        if (isFolder(permission)) {
          setFolderChecks(current => ({ ...current, [permission]: result }));
        } else if (permission === 'screenCapture' && result === 'granted') {
          // Only a grant needs a restart; a refusal keeps the checked status.
          setScreenCaptureChange(result);
        }
        await refresh();
      }
    } catch (error) {
      const message = action === 'request' ? '请求授权失败' : '打开系统设置失败';
      setActionError(`${message}（${String(error)}）`);
    } finally {
      actionInProgress.current = false;
      setIsActing(false);
    }
  };

  const restart = async () => {
    if (actionInProgress.current) return;
    actionInProgress.current = true;
    setIsActing(true);
    setActionError(null);
    try {
      await invoke('permissions_restart');
    } catch (error) {
      setActionError(`重启 CloudMCP 失败（${String(error)}）`);
    } finally {
      actionInProgress.current = false;
      setIsActing(false);
    }
  };

  return {
    recheckAll,
    unsupported,
    isReady: statuses !== null,
    isChecking,
    isActing,
    error: actionError ?? checkError,
    screenCaptureNeedsRestart: screenCaptureChange !== null,
    getStatus,
    recheck,
    act,
    restart,
  };
}
