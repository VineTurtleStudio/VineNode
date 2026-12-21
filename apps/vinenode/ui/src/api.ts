import { invoke } from '@tauri-apps/api/core';

export type ExitInfo = {
  at: string;
  code: number | null;
  uptime_secs: number;
  kind: string;
  diag_file: string | null;
};

export type ServiceStatus = {
  id: string;
  name: string;
  kind: string;
  status: string;
  pid: number | null;
  started_at: string | null;
  uptime_secs: number | null;
  failures: number;
  auto_restart: boolean;
  last_exit: ExitInfo | null;
  log_file: string;
  port: number | null;
};

export type LogLine = { seq: number; text: string };

export type VnResponse = { ok: boolean; data?: any; error?: string };

export async function vn(req: Record<string, unknown>): Promise<VnResponse> {
  return await invoke<VnResponse>('vn', { req });
}

export const api = {
  status: () => vn({ cmd: 'status' }),
  start: (id: string) => vn({ cmd: 'start', id }),
  stop: (id: string, force = false) => vn({ cmd: 'stop', id, force }),
  restart: (id: string) => vn({ cmd: 'restart', id }),
  send: (id: string, line: string) => vn({ cmd: 'send', id, line }),
  setAuto: (id: string, enabled: boolean) => vn({ cmd: 'auto-restart', id, enabled }),
  logs: (id: string, opts: { lines?: number; after?: number } = {}) =>
    vn({
      cmd: 'logs',
      id,
      lines: opts.lines ?? 200,
      ...(opts.after !== undefined ? { after: opts.after } : {}),
    }),
  props: (id: string) => vn({ cmd: 'props', id }),
  setProps: (id: string, changes: Record<string, string>) => vn({ cmd: 'set-props', id, changes }),
  settings: (id: string) => vn({ cmd: 'service-settings', id }),
  setSettings: (id: string, patch: { xms?: string; xmx?: string; policy?: string; autostart?: boolean }) =>
    vn({ cmd: 'set-service-settings', id, ...patch }),
  backups: (id: string) => vn({ cmd: 'backups', id }),
  createBackup: (id: string) => vn({ cmd: 'backup-create', id }),
  restoreBackup: (id: string, file: string) => vn({ cmd: 'backup-restore', id, file }),
  deleteBackup: (id: string, file: string) => vn({ cmd: 'backup-delete', id, file }),
};

export type PropFieldKind = { type: 'bool' } | { type: 'int' } | { type: 'str' } | { type: 'enum'; options: string[] };

export type PropEntry = {
  key: string;
  value: string;
  label: string;
  group: string;
  kind: PropFieldKind;
  desc: string;
  restart: boolean;
  known: boolean;
};

export type PropsData = { path: string; groups: string[]; entries: PropEntry[] };

export type SettingsData = {
  id: string;
  name: string;
  kind: string;
  workdir: string;
  xms: string | null;
  xmx: string | null;
  policy: string;
  max_failures: number;
  backoff: number[];
  port: number | null;
  startup_pattern: string | null;
  autostart: boolean;
};

export type BackupItem = { file: string; bytes: number; modified: string | null };
export type BackupsData = { dir: string; items: BackupItem[] };

export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

export const STATUS_LABEL: Record<string, string> = {
  running: '运行中',
  starting: '启动中',
  stopping: '停止中',
  backoff: '等待重启',
  crashed: '已熔断',
  stopped: '已停止',
};

export function fmtUptime(secs: number | null | undefined): string {
  if (secs == null) return '—';
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m${String(secs % 60).padStart(2, '0')}s`;
  return `${Math.floor(secs / 3600)}h${String(Math.floor((secs % 3600) / 60)).padStart(2, '0')}m`;
}