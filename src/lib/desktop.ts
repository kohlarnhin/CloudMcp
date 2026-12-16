import { invoke, isTauri } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import type { Snapshot } from '../types';

export const desktop = isTauri();
export const preview = import.meta.env.DEV && !desktop && new URLSearchParams(location.search).has('preview');

export const initialSnapshot: Snapshot = {
  settings: {
    port: 8787,
    cloudflared_path: 'cloudflared',
    tunnel_mode: 'quick',
    tunnel_name: '',
    public_url: '',
    result_chars: 6000,
    command_timeout_seconds: 3600,
    auto_start: false,
    disk_mode: false,
    disk_excludes: [],
    local_agent: 'none',
    codex_enabled: false,
    codex_path: 'codex',
    codex_remote: true,
    codex_review: false,
    pi_review: false,
    pi_enabled: false,
    pi_path: 'pi',
  },
  scopes: [],
  shares: [],
  audit: [],
  executions: [],
  server_running: false,
  tunnel_running: false,
  public_url: null,
  tunnel_error: null,
  data_dir: '',
  platform: '',
  cloudflare: { logged_in: false, managed_tunnel: false },
};

const NODE_KEY = 'cloudmcp.node';
/** The remote node every page works on, or null for this Mac. */
export const activeNode: string | null = (typeof localStorage !== 'undefined' && localStorage.getItem(NODE_KEY)) || null;

/** Switches every page to another node; the window reloads so no state from the old node lingers. */
export function switchNode(id: string | null) {
  if (id) localStorage.setItem(NODE_KEY, id);
  else localStorage.removeItem(NODE_KEY);
  location.reload();
}

/**
 * Where the status page keeps the public address the user last copied or acknowledged for a node
 * (null for this Mac). Each node has its own tunnel, so each keeps its own.
 */
export function acknowledgedUrlKey(node: string | null) {
  return `cloudmcp.connection.public-url:${node ?? 'local'}`;
}

/** Drops a node's acknowledged address, for a node removed or pointed at another machine. */
export function forgetAcknowledgedUrl(node: string) {
  try { localStorage.removeItem(acknowledgedUrlKey(node)); } catch { /* Nothing to forget. */ }
}

/** Commands that always run on this Mac: they manage the nodes themselves. */
const LOCAL_COMMANDS = new Set(['node_list', 'node_save', 'node_remove', 'ssh_hosts', 'node_probe', 'node_install', 'node_install_key', 'ssh_key_read', 'node_call']);

export async function native<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (import.meta.env.DEV && preview) {
    const { previewNative } = await import('./preview');
    return previewNative(command, args) as T;
  }
  if (!desktop) throw new Error('请在 CloudMCP 桌面应用中操作。本页面仅用于界面预览。');
  if (activeNode && !LOCAL_COMMANDS.has(command)) {
    return invoke<T>('node_call', { node: activeNode, command, args: args ?? {} });
  }
  return invoke<T>(command, args);
}

type FolderRequest = { title: string; resolve: (path: string | null) => void };
let folderListener: ((request: FolderRequest | null) => void) | null = null;
/** The remote folder dialog registers here; a Mac folder uses the system dialog instead. */
export function onRemoteFolderRequest(listener: ((request: FolderRequest | null) => void) | null) {
  folderListener = listener;
}

/** Chooses a folder on the active node. */
export async function pickDirectory(title: string): Promise<string | null> {
  if (!desktop) throw new Error('请在桌面应用中选择目录');
  if (!activeNode) {
    const path = await openDialog({ directory: true, multiple: false, title });
    return typeof path === 'string' ? path : null;
  }
  if (!folderListener) throw new Error('无法打开远程目录选择');
  const listener = folderListener;
  return new Promise(resolve => listener({ title, resolve: path => { listener(null); resolve(path); } }));
}

export async function copyText(value: string) {
  if (desktop) await writeText(value);
  else await navigator.clipboard.writeText(value);
}

export async function setWindowTheme(theme: 'light' | 'dark' | null) {
  if (desktop) await getCurrentWindow().setTheme(theme);
}
