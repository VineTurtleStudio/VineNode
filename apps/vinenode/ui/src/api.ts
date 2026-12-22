import { invoke } from '@tauri-apps/api/core';

export type DaemonInfo = {
  version: string;
  pid: number;
  started_at: string;
  uptime_secs: number;
  data_dir: string;
  pipe: string;
  services: number;
  running: number;
  disk_free_bytes?: number | null;
  disk_total_bytes?: number | null;
};

/** Windows 桌面通知（Toast），失败返回 false。 */
export async function desktopNotify(title: string, body: string): Promise<boolean> {
  try {
    return await invoke<boolean>('notify', { title, body });
  } catch {
    return false;
  }
}

export type ExitInfo = {
  at: string;
  code: number | null;
  uptime_secs: number;
  kind: string;
  diag_file: string | null;
  hint?: string | null;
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
  mem_bytes: number | null;
  tps?: [number, number, number] | null;
  mspt?: number | null;
  player_events?: PlayerEvent[];
  last_event_seq?: number;
};

export type PlayerEvent = { seq: number; ts: number; kind: 'join' | 'leave' | string; name: string };

export type LogLine = { seq: number; text: string };

export type VnResponse = { ok: boolean; data?: any; error?: string };

export async function vn(req: Record<string, unknown>): Promise<VnResponse> {
  return await invoke<VnResponse>('vn', { req });
}

/** 本机 127.0.0.1:<port> 是否有程序在监听（GUI 侧直接探测，不经过 vined）。 */
export async function portBusy(port: number): Promise<boolean> {
  try {
    return await invoke<boolean>('port_busy', { port });
  } catch {
    return false;
  }
}

export type PortOwner = { pid: number; name: string };

/** 端口监听者（PID + 进程名），拿不到返回 null。只做提示用。 */
export async function portOwner(port: number): Promise<PortOwner | null> {
  try {
    return await invoke<PortOwner | null>('port_owner', { port });
  } catch {
    return null;
  }
}

export type McPing = {
  ok: boolean;
  addr: string | null;
  version: string | null;
  protocol: number | null;
  players_online: number | null;
  players_max: number | null;
  sample: string[];
  description: string | null;
  latency_ms: number | null;
  error: string | null;
};

/** Minecraft Server List Ping（GUI 侧直连本机端口，不经过 vined）。 */
export async function mcPing(port: number): Promise<McPing> {
  try {
    return await invoke<McPing>('mc_ping', { port });
  } catch (e) {
    return {
      ok: false,
      addr: null,
      version: null,
      protocol: null,
      players_online: null,
      players_max: null,
      sample: [],
      description: null,
      latency_ms: null,
      error: String(e),
    };
  }
}

export type WhitelistEntry = { name: string; uuid: string };
export type OpEntry = { name: string; uuid: string; level: number };
export type BannedPlayer = { name: string; uuid: string; reason?: string; created?: string; source?: string; expires?: string };
export type BannedIp = { ip: string; reason?: string; created?: string; source?: string; expires?: string };

export type PlayersData = {
  dir: string;
  online_mode: boolean;
  whitelist: WhitelistEntry[];
  ops: OpEntry[];
  banned_players: BannedPlayer[];
  banned_ips: BannedIp[];
};

export type PlayerAction =
  | 'whitelist-add'
  | 'whitelist-remove'
  | 'op'
  | 'deop'
  | 'ban'
  | 'pardon'
  | 'ban-ip'
  | 'unban-ip';

export type BackupSchedule = {
  enabled: boolean;
  interval_hours: number;
  keep: number;
  offsite_dir: string;
  last_run_at: string | null;
};

export type RconConfig = {
  enabled: boolean;
  port: number;
  password: string;
};

export type RconReply = { ok: boolean; output: string; error?: string | null };

/** 直接调用 Tauri 侧的 RCON 客户端（连本机 127.0.0.1:port）。 */
export async function rconCall(port: number, password: string, command: string): Promise<RconReply> {
  try {
    return await invoke<RconReply>('rcon', { port, password, command });
  } catch (e) {
    return { ok: false, output: '', error: String(e) };
  }
}

/** 从 server.properties 读出 RCON 设置（未配置返回 null）。 */
export async function getRconConfig(serviceId: string): Promise<RconConfig | null> {
  const r = await api.props(serviceId);
  if (!r.ok || !r.data) return null;
  const map: Record<string, string> = {};
  for (const e of (r.data.entries ?? []) as { key: string; value: string }[]) map[e.key] = e.value;
  const password = map['rcon.password'] ?? '';
  return {
    enabled: (map['enable-rcon'] ?? 'false').toLowerCase() === 'true' && password.length > 0,
    port: parseInt(map['rcon.port'] ?? '25575', 10) || 25575,
    password,
  };
}

/** 随机生成 RCON 密码（不含易混淆字符）。 */
export function randomPassword(len = 16): string {
  const chars = 'abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  let out = '';
  const buf = new Uint32Array(len);
  crypto.getRandomValues(buf);
  for (let i = 0; i < len; i++) out += chars[buf[i] % chars.length];
  return out;
}

export const api = {
  backupSchedule: (id: string) => vn({ cmd: 'backup-schedule', id }),
  setBackupSchedule: (id: string, enabled: boolean, interval_hours: number, keep: number, offsite_dir: string) =>
    vn({ cmd: 'set-backup-schedule', id, enabled, interval_hours, keep, offsite_dir }),
  players: (id: string) => vn({ cmd: 'players', id }),
  playerAction: (id: string, action: PlayerAction, target: string, extra: { level?: number; reason?: string } = {}) =>
    vn({ cmd: 'player-action', id, action, target, ...extra }),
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
  setSettings: (id: string, patch: { xms?: string; xmx?: string; policy?: string; autostart?: boolean; java?: string }) =>
    vn({ cmd: 'set-service-settings', id, ...patch }),
  backups: (id: string) => vn({ cmd: 'backups', id }),
  dailyTasks: (id: string) => vn({ cmd: 'daily-tasks', id }),
  setDailyTasks: (id: string, tasks: DailyTask[]) => vn({ cmd: 'set-daily-tasks', id, tasks }),
  addons: (id: string) => vn({ cmd: 'addons', id }),
  addonToggle: (id: string, file: string) => vn({ cmd: 'addon-toggle', id, file }),
  addonDelete: (id: string, file: string) => vn({ cmd: 'addon-delete', id, file }),
  addonSearch: (id: string, query: string) => vn({ cmd: 'addon-search', id, query }),
  addonInstall: (id: string, project_id: string) => vn({ cmd: 'addon-install', id, project_id }),
  addonInstallUrl: (id: string, url: string, filename: string) => vn({ cmd: 'addon-install-url', id, url, filename }),
  addonCheckUpdates: (id: string) => vn({ cmd: 'addon-check-updates', id }),
  addonUpdate: (id: string, file: string) => vn({ cmd: 'addon-update', id, file }),
  worlds: (id: string) => vn({ cmd: 'worlds', id }),
  worldReset: (id: string) => vn({ cmd: 'world-reset', id }),
  worldDelete: (id: string, name: string) => vn({ cmd: 'world-delete', id, name }),
  worldCreate: (id: string, name: string, seed?: string) => vn({ cmd: 'world-create', id, name, ...(seed ? { seed } : {}) }),
  importScan: (dir: string) => vn({ cmd: 'import-scan', dir }),
  importService: (spec: Record<string, unknown>) => vn({ cmd: 'import-service', spec }),
  createBackup: (id: string) => vn({ cmd: 'backup-create', id }),
  restoreBackup: (id: string, file: string) => vn({ cmd: 'backup-restore', id, file }),
  deleteBackup: (id: string, file: string) => vn({ cmd: 'backup-delete', id, file }),
  verifyBackup: (id: string, file: string) => vn({ cmd: 'backup-verify', id, file }),
  offsiteList: (id: string) => vn({ cmd: 'offsite-list', id }),
  offsiteImport: (id: string, file: string) => vn({ cmd: 'offsite-import', id, file }),
  leftovers: (id: string) => vn({ cmd: 'leftovers', id }),
  leftoverClean: (id: string, names: string[]) => vn({ cmd: 'leftover-clean', id, names }),
  history: (id: string) => vn({ cmd: 'history', id }),
  removeService: (id: string) => vn({ cmd: 'remove-service', id }),
  envProbe: () => vn({ cmd: 'env-probe' }),
  mcVersions: () => vn({ cmd: 'mc-versions' }),
  mcLoaders: (mc_version: string) => vn({ cmd: 'mc-loaders', mc_version }),
  builderInstall: (spec: Record<string, unknown>) => vn({ cmd: 'builder-install', spec }),
  builderStatus: () => vn({ cmd: 'builder-status' }),
  networkConfig: () => vn({ cmd: 'network-config' }),
  setNetworkConfig: (patch: Record<string, unknown>) => vn({ cmd: 'set-network-config', patch }),
  networkStatus: () => vn({ cmd: 'network-status' }),
  tunnelsStatus: () => vn({ cmd: 'tunnels-status' }),
  tunnelSave: (tunnel: TunnelConfig) => vn({ cmd: 'tunnel-save', tunnel }),
  tunnelDelete: (id: string) => vn({ cmd: 'tunnel-delete', id }),
  tunnelToggle: (id: string, enabled: boolean) => vn({ cmd: 'tunnel-toggle', id, enabled }),
  srvAutoSet: (enabled: boolean) => vn({ cmd: 'srv-auto-set', enabled }),
  srvAutoSync: () => vn({ cmd: 'srv-auto-sync' }),
  networkApplyDns: () => vn({ cmd: 'network-apply-dns' }),
  daemonInfo: () => vn({ cmd: 'daemon-info' }),
  ddnsSync: () => vn({ cmd: 'ddns-sync' }),
  notifyConfig: () => vn({ cmd: 'notify-config' }),
  setNotifyConfig: (patch: Record<string, unknown>) => vn({ cmd: 'set-notify-config', patch }),
  notifyTest: (text?: string) => vn({ cmd: 'notify-test', text }),
  diagnoseExport: () => vn({ cmd: 'diagnose-export' }),
  updateCheck: (id: string) => vn({ cmd: 'update-check', id }),
  updateCached: (id: string) => vn({ cmd: 'update-cached', id }),
  updateApply: (id: string) => vn({ cmd: 'update-apply', id }),
  globalSettings: () => vn({ cmd: 'global-settings' }),
  setGlobalSettings: (patch: Record<string, unknown>) => vn({ cmd: 'set-global-settings', patch }),
  cloudTest: (patch: Record<string, unknown> = {}) => vn({ cmd: 'cloud-test', patch }),
  adoptService: (id: string, pid: number) => vn({ cmd: 'adopt-service', id, pid }),
  releaseAdopt: (id: string) => vn({ cmd: 'release-adopt', id }),
};

export type JavaInfo = { path: string; version: string; major: number };

export type EnvProbe = {
  java: JavaInfo[];
  node: { path: string; version: string } | null;
  java_root: string;
  dirs: {
    mc_root: string;
    vinechat: { path: string; exists: boolean };
    filebridge: { path: string; exists: boolean };
  };
};

export type McVersion = { id: string; type: string; releaseTime: string };
export type McVersionsData = { latest: { release: string; snapshot: string }; versions: McVersion[] };

export type LoaderInfo = { id: string; label: string; available: boolean; note: string; detail: string };
export type LoadersData = { mc_version: string; loaders: LoaderInfo[] };

export type BuilderJob = {
  active: boolean;
  job_id: number;
  kind: string;
  title: string;
  state: 'idle' | 'running' | 'done' | 'error';
  step: string;
  percent: number;
  message: string;
  log: string[];
  result: Record<string, any> | null;
  error: string | null;
  started_at: string | null;
  finished_at: string | null;
  service_id: string | null;
};

export type ServerUpdateInfo = {
  supported: boolean;
  type: string;
  type_label: string;
  jar: string;
  mc_version: string | null;
  current: string | null;
  current_label: string | null;
  latest: string | null;
  latest_label: string | null;
  update_available: boolean;
  can_apply: boolean;
  apply_note: string | null;
  download_url: string | null;
  file_name: string | null;
  note: string | null;
  error: string | null;
};
export type UpdateCheckData = {
  id: string;
  checked_at: string;
  checked_ts: number;
  server: ServerUpdateInfo;
  addons: { ok: boolean; loader?: string; kind?: string; mc_version?: string | null; updates: AddonUpdateItem[]; error?: string | null };
  update_available: boolean;
};
export type UpdateApplyResult = { jar: string; bytes: number; backup: string; new_label: string | null; old_label: string | null; download_file: string | null };
export type GlobalSettings = {
  backup_recheck_enabled: boolean;
  backup_recheck_days: number;
  cloud_enabled: boolean;
  cloud_url: string;
  cloud_username: string;
  cloud_password: string;
  cloud_password_set?: boolean;
  cloud_keep: number;
  update_check_hours: number;
};

export type NotifyConfig = { enabled: boolean; webhook_url: string; webhook_kind: string; notify_players: boolean };

export type NetworkConfig = {
  domain: string;
  zone_id: string;
  api_token: string;
  mc_host: string;
  srv_name: string;
  srv_target: string;
  srv_port: number;
  tunnel_id: number;
  local_port: number;
  ddns_record: string;
  ddns_auto: boolean;
  ddns_interval_mins: number;
};

export type DnsRecord = {
  id: string;
  name: string;
  type: string;
  content: string;
  proxied: boolean;
  ttl: number;
  priority: number | null;
  weight: number | null;
  port: number | null;
  target: string | null;
};

export type NetworkStatus = {
  config_file: string;
  domain: string;
  mc_host: string;
  connect: { address: string; srv: { name: string; target: string; port: number } | null; hint: string };
  cloudflare:
    | {
        ok: true;
        zone: { name: string; status: string; plan: string; nameservers: string[] };
        records: DnsRecord[];
        srv: {
          name: string;
          expected: { target: string; port: number };
          record: DnsRecord | null;
          match: boolean | null;
        };
      }
    | { ok: false; error: string };
  sakura: {
    frpc_running: boolean;
    service_running: boolean;
    tunnel_id: number;
    target: string;
    target_reachable: boolean;
    local_port: number;
    local_port_open: boolean;
    tunnel_up: boolean;
  };
  ddns: {
    record: string;
    public_ip: string | null;
    record_ip: string | null;
    match: boolean;
    error: string | null;
  };
  http: { url: string; ok: boolean; status?: number; error?: string }[];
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
  java?: string | null;
};

export type AddonItem = { name: string; enabled: boolean; bytes: number; modified?: string | null };
export type AddonsData = {
  dir: string;
  kind: string;
  loader: string;
  exists: boolean;
  mc_version: string | null;
  items: AddonItem[];
};
export type ModrinthHit = {
  project_id: string;
  slug: string;
  title: string;
  description: string;
  downloads: number;
  icon_url: string | null;
  author: string;
};
export type AddonSearchData = { loader: string; kind: string; mc_version: string | null; hits: ModrinthHit[] };
export type DailyTask = {
  id: string;
  kind: 'restart' | 'backup' | 'command';
  time: string;
  command: string;
  announce_secs?: number;
  backup_before_restart?: boolean;
  weekdays?: number[];
  enabled: boolean;
  last_fired?: string | null;
};
export type BackupResult = {
  file?: string;
  bytes?: number;
  files?: number;
  worlds?: string[];
  configs?: string[];
  hot?: boolean;
  note?: string;
  offsite?: string;
  offsite_error?: string;
  cloud?: string;
  cloud_error?: string;
  verified?: boolean;
  verify_problems?: string[];
};
export type WorldItem = { name: string; is_main: boolean; bytes: number; modified: string | null };
export type WorldsData = { workdir: string; main: string; items: WorldItem[] };
export type AddonUpdateItem = { file: string; project_id: string; version: string; latest_file: string };
export type AddonUpdatesData = { loader: string; kind: string; mc_version: string | null; updates: AddonUpdateItem[] };

export type BackupVerifyRecord = { ok: boolean; problems: string[]; ts: number; at: string };
export type BackupItem = { file: string; bytes: number; modified: string | null; verify?: BackupVerifyRecord | null };
export type BackupsData = { dir: string; items: BackupItem[] };
export type BackupVerify = { file: string; ok: boolean; problems: string[]; files: number; uncompressed_bytes?: number; meta?: boolean; worlds?: string[]; configs?: string[] };
export type OffsiteData = { dir: string | null; items: BackupItem[] };
export type LeftoverItem = { name: string; is_dir: boolean; bytes: number; modified: string | null };
export type LeftoversData = { workdir: string; items: LeftoverItem[]; total_bytes: number };
export type HistoryPoint = { ts: number; mem_bytes: number | null; tps: number | null; players?: number | null; mspt?: number | null };
export type HistoryData = { id: string; interval_secs: number; keep: number; points: HistoryPoint[] };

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
  external: '外部进程',
};

export function fmtUptime(secs: number | null | undefined): string {  if (secs == null) return '—';
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m${String(secs % 60).padStart(2, '0')}s`;
  return `${Math.floor(secs / 3600)}h${String(Math.floor((secs % 3600) / 60)).padStart(2, '0')}m`;
}
export type TunnelConfig = {
  id: string;
  name: string;
  provider: string;
  region: string;
  enabled: boolean;
  service: string;
  target_port: number;
  local_port: number;
  remote_host: string;
  remote_port: number;
  exe: string;
  args: string;
  workdir: string;
  bandwidth_kbps: number;
  quota_gb: number;
  max_conns: number;
  weight: number;
  srv: boolean;
  note: string;
};

export type TunnelStatus = TunnelConfig & {
  state: 'up' | 'down' | 'starting' | 'degraded' | 'stopped' | string;
  proc_ok: boolean;
  proc_pid: number | null;
  proc_restarts: number;
  proxy_ok: boolean;
  proxy_error: string;
  remote_ok: boolean;
  latency_ms: number | null;
  probe_at: number;
  probe_error: string;
  mc_version: string;
  players_online: number | null;
  players_max: number | null;
  conns: number;
  total_conns: number;
  rej_quota: number;
  rej_limit: number;
  up_bytes: number;
  down_bytes: number;
  month_key: string;
  month_up: number;
  month_down: number;
  month_total: number;
  month_total_label: string;
  quota_bytes: number;
  quota_used_ratio: number;
  last_error: string;
};

export type SrvDesired = {
  tunnel_id: string;
  tunnel: string;
  target: string;
  port: number;
  priority: number;
  weight: number;
};

export type SrvRecord = {
  id: string;
  name: string;
  type: string;
  ttl: number;
  priority: number | null;
  weight: number | null;
  port: number | null;
  target: string | null;
};

export type SrvState = {
  enabled: boolean;
  name: string;
  ttl: number;
  quota_cutoff: number;
  last_ok_at: number;
  last_ok: boolean;
  message: string;
  error: string;
  records: SrvRecord[];
  desired: SrvDesired[];
};

export type TunnelsData = {
  config_file: string;
  stats_file: string;
  tunnels: TunnelStatus[];
  count: number;
  srv: SrvState;
  error: string | null;
};