import { useCallback, useEffect, useState } from 'react';
import { api, BackupItem, BackupResult, BackupSchedule, BackupsData, BackupVerify, DailyTask, fmtBytes, getRconConfig, LeftoversData, OffsiteData, RconConfig, ServiceStatus, WorldsData } from './api';

const TASK_KINDS: { id: DailyTask['kind']; label: string; hint: string }[] = [
  { id: 'restart', label: '重启服务', hint: '优雅停止后重新启动（连接中的玩家会重连）；可提前在游戏内倒计时公告' },
  { id: 'backup', label: '备份世界', hint: '打包主世界+下界+末地+关键配置，并清理超出保留份数的旧备份' },
  { id: 'command', label: '执行命令', hint: '向服务控制台发送一条命令，例如 say 服务器将在 5 分钟后重启' },
];

type Props = {
  service: ServiceStatus;
  onNotice: (msg: string) => void;
  ask: (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
};

const INTERVALS = [
  [1, '每 1 小时'],
  [2, '每 2 小时'],
  [4, '每 4 小时'],
  [6, '每 6 小时'],
  [12, '每 12 小时'],
  [24, '每天'],
  [48, '每 2 天'],
  [168, '每周'],
] as [number, string][];

function fmtTime(iso: string | null): string {
  if (!iso) return '从未备份';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString();
}

export default function BackupView({ service, onNotice, ask }: Props) {
  const [data, setData] = useState<BackupsData | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  const [sched, setSched] = useState<BackupSchedule | null>(null);
  const [schedDraft, setSchedDraft] = useState<{ enabled: boolean; interval_hours: number; keep: number; offsite_dir: string } | null>(null);
  const [schedErr, setSchedErr] = useState('');
  const [rconCfg, setRconCfg] = useState<RconConfig | null>(null);
  const [worlds, setWorlds] = useState<WorldsData | null>(null);
  const [newWorld, setNewWorld] = useState({ name: '', seed: '' });
  const [worldBusy, setWorldBusy] = useState(false);
  const [verifyMap, setVerifyMap] = useState<Record<string, { ok: boolean; text: string }>>({});
  const [verifyBusy, setVerifyBusy] = useState('');
  const [offsite, setOffsite] = useState<OffsiteData | null>(null);
  const [offsiteBusy, setOffsiteBusy] = useState('');
  const [leftovers, setLeftovers] = useState<LeftoversData | null>(null);
  const [leftBusy, setLeftBusy] = useState(false);

  // ---- daily tasks ----
  const [tasks, setTasks] = useState<DailyTask[]>([]);
  const [taskDraft, setTaskDraft] = useState<DailyTask[]>([]);
  const [taskErr, setTaskErr] = useState('');
  const [taskSaving, setTaskSaving] = useState(false);
  const tasksDirty = JSON.stringify(tasks) !== JSON.stringify(taskDraft);

  const addTask = () => {
    const used = new Set(taskDraft.map((t) => t.id));
    let n = 1;
    while (used.has(`t${n}`)) n++;
    setTaskDraft([...taskDraft, { id: `t${n}`, kind: 'restart', time: '04:00', command: '', announce_secs: 60, backup_before_restart: false, weekdays: [], enabled: true, last_fired: null }]);
  };

  // 星期 chips：空数组代表每天；点某一天切换，至少保留一天
  const toggleWeekday = (i: number, d: number) => {
    const t = taskDraft[i];
    const cur = t.weekdays && t.weekdays.length > 0 ? t.weekdays : [1, 2, 3, 4, 5, 6, 7];
    let next = cur.includes(d) ? cur.filter((x) => x !== d) : [...cur, d].sort((a, b) => a - b);
    if (next.length === 0) return;
    if (next.length === 7) next = [];
    patchTask(i, { weekdays: next });
  };

  const patchTask = (i: number, patch: Partial<DailyTask>) => {
    setTaskDraft(taskDraft.map((t, idx) => (idx === i ? { ...t, ...patch } : t)));
  };

  const saveTasks = async () => {
    setTaskSaving(true);
    setTaskErr('');
    const res = await api.setDailyTasks(service.id, taskDraft);
    setTaskSaving(false);
    if (!res.ok || !res.data) {
      setTaskErr(res.error ?? '保存定时任务失败');
      return;
    }
    const saved = (res.data.tasks ?? []) as DailyTask[];
    setTasks(saved);
    setTaskDraft(saved);
    onNotice(`已保存 ${saved.length} 条每日定时任务，到点自动执行`);
  };

  const load = useCallback(async () => {
    const res = await api.backups(service.id);
    if (res.ok && res.data) {
      setData(res.data as BackupsData);
      setError('');
    } else {
      setError(res.error ?? '读取备份列表失败');
    }
    const s = await api.backupSchedule(service.id);
    if (s.ok && s.data) {
      const sd = s.data as BackupSchedule;
      setSched(sd);
      setSchedDraft({ enabled: sd.enabled, interval_hours: sd.interval_hours, keep: sd.keep, offsite_dir: sd.offsite_dir ?? '' });
      setSchedErr('');
    } else {
      setSched(null);
      setSchedErr(s.error ?? '读取定时备份设置失败');
    }
    const w = await api.worlds(service.id);
    if (w.ok && w.data) setWorlds(w.data as WorldsData);
    const o = await api.offsiteList(service.id);
    if (o.ok && o.data) setOffsite(o.data as OffsiteData);
    const lo = await api.leftovers(service.id);
    if (lo.ok && lo.data) setLeftovers(lo.data as LeftoversData);
    const t = await api.dailyTasks(service.id);
    if (t.ok && t.data) {
      const list = (t.data.tasks ?? []) as DailyTask[];
      setTasks(list);
      setTaskDraft(list);
      setTaskErr('');
    }
    setRconCfg(await getRconConfig(service.id));
  }, [service.id]);

  useEffect(() => {
    void load();
  }, [load]);

  // 定时备份刚触发后，列表与上次时间可能过几秒才变；开着定时就周期刷新
  useEffect(() => {
    if (!sched?.enabled) return;
    const t = window.setInterval(() => void load(), 10000);
    return () => window.clearInterval(t);
  }, [sched?.enabled, load]);

  const schedDirty =
    !!sched &&
    !!schedDraft &&
    (schedDraft.enabled !== sched.enabled ||
      schedDraft.interval_hours !== sched.interval_hours ||
      schedDraft.keep !== sched.keep ||
      schedDraft.offsite_dir.trim() !== (sched.offsite_dir ?? ''));

  const saveSchedule = async () => {
    if (!schedDraft) return;
    setBusy(true);
    const res = await api.setBackupSchedule(service.id, schedDraft.enabled, schedDraft.interval_hours, schedDraft.keep, schedDraft.offsite_dir.trim());
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '保存定时备份设置失败');
      return;
    }
    onNotice(
      (schedDraft.enabled
        ? `已开启定时备份：${INTERVALS.find(([h]) => h === schedDraft.interval_hours)?.[1] ?? `每 ${schedDraft.interval_hours} 小时`}一次，保留最近 ${schedDraft.keep} 份。${sched?.enabled ? '' : '几秒后会先做第一份。'}`
        : '已关闭定时备份。') + (schedDraft.offsite_dir.trim() ? ` 异地副本目录：${schedDraft.offsite_dir.trim()}` : ''),
    );
    await load();
  };

  const running = service.pid != null && service.status !== 'external';
  const hotReady = running && !!rconCfg?.enabled;

  const create = async () => {
    setBusy(true);
    // 守护侧会自己判断：服务运行中且 server.properties 开了 RCON 时先 save-off → save-all flush → 打包 → save-on
    const res = await api.createBackup(service.id);
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '备份失败');
      return;
    }
    const r = (res.data ?? {}) as BackupResult;
    const worlds = (r.worlds ?? []).join(' + ');
    const cfgCount = (r.configs ?? []).length;
    const parts: string[] = [`完成${r.hot ? '热备份' : '备份'} ${r.file}`, fmtBytes(r.bytes ?? 0)];
    if (worlds) parts.push(`含 ${worlds}${cfgCount > 0 ? ` + ${cfgCount} 个配置文件` : ''}`);
    if (r.hot) parts.push('已 RCON 刷盘');
    else if (r.note) parts.push(r.note);
    if (r.offsite) parts.push(`异地副本已写入 ${r.offsite}`);
    else if (r.offsite_error) parts.push(`异地副本失败：${r.offsite_error}`);
    if (r.cloud) parts.push(`云端已上传 ${r.cloud}`);
    else if (r.cloud_error) parts.push(`云端上传失败：${r.cloud_error}`);
    if (r.verified === true) parts.push('已自动校验通过');
    else if (r.verified === false) parts.push(`自动校验未通过：${(r.verify_problems ?? []).join('；') || '原因未知'}`);
    onNotice(parts.join('；'));
    await load();
  };

  const askResetWorld = () =>
    ask({
      title: '重置主世界？',
      body: '将删除当前主世界目录（以及 Paper 的 _nether / _the_end 维度），下次启动重新生成一个全新的世界，玩家建筑和地图都会消失。服务必须先停止；强烈建议先点上面的「立即备份世界」。',
      confirmLabel: '清空并重置世界',
      danger: true,
      onConfirm: async () => {
        setBusy(true);
        const res = await api.worldReset(service.id);
        setBusy(false);
        if (!res.ok) {
          onNotice(res.error ?? '重置世界失败');
          return;
        }
        const left = (res.data.leftover as string[] | undefined) ?? [];
        if (left.length > 0) {
          onNotice(`已重置世界；有 ${left.length} 个旧目录没删掉（被占用），留在服务端目录里：${left.join('、')}`);
        } else {
          onNotice(`已重置世界 ${res.data.reset}，下次启动会生成新世界。`);
        }
        await load();
      },
    });

  const askDeleteWorld = (name: string) =>
    ask({
      title: `删除世界 ${name}？`,
      body: '会删除这个世界的文件夹（以及它的 _nether / _the_end 维度），无法恢复。如果它当前正被 level-name 使用，请先在上方切换世界。服务必须先停止。',
      confirmLabel: '删除世界',
      danger: true,
      onConfirm: async () => {
        setWorldBusy(true);
        const res = await api.worldDelete(service.id, name);
        setWorldBusy(false);
        if (!res.ok) {
          onNotice(res.error ?? '删除世界失败');
          return;
        }
        onNotice(`已删除世界 ${name}`);
        await load();
      },
    });

  const submitCreateWorld = async () => {
    const name = newWorld.name.trim();
    if (!name) return;
    setWorldBusy(true);
    const res = await api.worldCreate(service.id, name, newWorld.seed.trim() || undefined);
    setWorldBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '新建世界失败');
      return;
    }
    onNotice(`已切换到新世界 ${name}（种子 ${res.data?.seed ?? '随机'}），下次启动服务端时生成。`);
    setNewWorld({ name: '', seed: '' });
    await load();
  };

  const askRestore = (file: string) =>
    ask({
      title: `从 ${file} 恢复世界？`,
      body: '备份里的世界（主世界 / 下界 / 末地）和关键配置会整套还原：现有的世界目录与 server.properties、白名单、OP 等会先改名为 *.before-restore-<时间> 留底，再解压替换。恢复完成后需要重新启动服务。',
      confirmLabel: '恢复',
      danger: true,
      onConfirm: async () => {
        const res = await api.restoreBackup(service.id, file);
        if (!res.ok) {
          onNotice(res.error ?? '恢复失败');
          return;
        }
        const prev = ((res.data.previous as string[] | undefined) ?? (res.data.previous_world ? [res.data.previous_world as string] : []));
        const ws = ((res.data.worlds as string[] | undefined) ?? []).join(' / ');
        const cs = (res.data.configs as string[] | undefined) ?? [];
        onNotice(`已从 ${file} 恢复${ws ? `：${ws}` : ''}${cs.length > 0 ? `，并还原 ${cs.length} 个配置` : ''}${prev.length > 0 ? `；旧文件留底在 ${prev.length} 个 *.before-restore-* 中` : ''}`);
        await load();
      },
    });

  const verify = async (file: string) => {
    setVerifyBusy(file);
    const res = await api.verifyBackup(service.id, file);
    setVerifyBusy('');
    if (!res.ok || !res.data) {
      setVerifyMap({ ...verifyMap, [file]: { ok: false, text: res.error ?? '校验失败' } });
      return;
    }
    const v = res.data as BackupVerify;
    if (v.ok) {
      const worlds = (v.worlds ?? []).join(' + ');
      const cfgs = (v.configs ?? []).length;
      setVerifyMap({
        ...verifyMap,
        [file]: {
          ok: true,
          text: `通过 · ${v.files} 个文件${v.uncompressed_bytes ? `，解开约 ${fmtBytes(v.uncompressed_bytes)}` : ''}${worlds ? ` · ${worlds}${cfgs > 0 ? ` + ${cfgs} 个配置` : ''}` : ' · 旧版备份（无清单）'}`,
        },
      });
    } else {
      setVerifyMap({ ...verifyMap, [file]: { ok: false, text: `有问题：${(v.problems ?? []).join('；')}` } });
    }
  };

  const importOffsite = async (file: string) => {
    setOffsiteBusy(file);
    const res = await api.offsiteImport(service.id, file);
    setOffsiteBusy('');
    if (!res.ok) {
      onNotice(res.error ?? '导入异地备份失败');
      return;
    }
    onNotice(`已把异地副本 ${file} 导入本机备份列表，确认无误后可在列表里恢复`);
    await load();
  };

  const askCleanLeftovers = (names: string[], label: string, bytes: number) =>
    ask({
      title: names.length === 1 ? `删除留底 ${names[0]}？` : `清理 ${names.length} 项留底？`,
      body: `${label}是之前恢复或重置世界时自动留下的旧目录/旧配置副本，删除后无法找回（大小约 ${fmtBytes(bytes)}），当前正在使用的世界不受影响。`,
      confirmLabel: names.length === 1 ? '删除留底' : '全部清理',
      danger: true,
      onConfirm: async () => {
        setLeftBusy(true);
        const res = await api.leftoverClean(service.id, names);
        setLeftBusy(false);
        if (!res.ok) {
          onNotice(res.error ?? '清理留底失败');
          return;
        }
        const removed = ((res.data?.removed as string[] | undefined) ?? []).length;
        const freed = (res.data?.freed_bytes as number | undefined) ?? 0;
        const failed = (res.data?.failed as string[] | undefined) ?? [];
        onNotice(`已删除 ${removed} 项留底，释放 ${fmtBytes(freed)}${failed.length > 0 ? `；有 ${failed.length} 项没删掉：${failed.join('；')}` : ''}`);
        await load();
      },
    });

  const askDelete = (file: string) =>
    ask({
      title: `删除备份 ${file}？`,
      body: '删除后无法找回。',
      confirmLabel: '删除',
      danger: true,
      onConfirm: async () => {
        const res = await api.deleteBackup(service.id, file);
        if (!res.ok) {
          onNotice(res.error ?? '删除失败');
          return;
        }
        await load();
      },
    });

  return (
    <div className="page">
      <section className="card">
        <h3>
          定时自动备份
          {sched?.enabled && <span className="tag tag-ok">已开启</span>}
        </h3>
        {schedErr && <div className="warn-box">{schedErr}</div>}
        {sched && schedDraft && (
          <>
            <p className="hint">
              守护会按间隔自动打包世界（主世界 + 下界 + 末地 + server.properties / 白名单 / OP 等关键配置），并按保留份数清理旧备份；
              服务运行中且开启了 RCON 时，会先 save-off → save-all flush 再打包 → save-on，保证存档一致。上次自动/手动备份记录：<b>{fmtTime(sched.last_run_at)}</b>
            </p>
            <div className="form-grid">
              <div className="field">
                <label>自动备份</label>
                <label className="chk">
                  <input
                    type="checkbox"
                    checked={schedDraft.enabled}
                    onChange={(e) => setSchedDraft({ ...schedDraft, enabled: e.target.checked })}
                  />
                  <span>{schedDraft.enabled ? '开启' : '关闭'}</span>
                </label>
                <span className="hint">关闭后仍可手动点下方「立即备份世界」</span>
              </div>
              <div className="field">
                <label>备份间隔</label>
                <select
                  value={schedDraft.interval_hours}
                  onChange={(e) => setSchedDraft({ ...schedDraft, interval_hours: parseInt(e.target.value, 10) })}
                >
                  {INTERVALS.map(([h, label]) => (
                    <option key={h} value={h}>
                      {label}
                    </option>
                  ))}
                </select>
                <span className="hint">刚开启（或距上次已超过间隔）时会先备份一份</span>
              </div>
              <div className="field">
                <label>保留份数</label>
                <input
                  className="txt"
                  type="text"
                  inputMode="numeric"
                  value={schedDraft.keep}
                  onChange={(e) => setSchedDraft({ ...schedDraft, keep: parseInt(e.target.value.replace(/[^0-9]/g, ''), 10) || 1 })}
                />
                <span className="hint">只保留最新的 N 份 zip，多出的旧备份会被自动删除</span>
              </div>
              <div className="field" style={{ gridColumn: '1 / -1' }}>
                <label>异地副本目录（选填）</label>
                <input
                  className="txt"
                  placeholder="例如 D:\VineNodeBackups 或移动硬盘 / 网盘同步目录；留空 = 不复制"
                  value={schedDraft.offsite_dir}
                  onChange={(e) => setSchedDraft({ ...schedDraft, offsite_dir: e.target.value })}
                />
                <span className="hint">
                  每次备份（定时、重启前备份、手动立即备份）完成后会把 zip 再复制一份到这里，并按同样的保留份数清理这里的旧 world-*.zip；目录不存在会自动创建，只动 world-*.zip，别的文件不碰
                </span>
              </div>
            </div>
            <div className="card-foot">
              {schedDirty && <span className="dirty">定时备份设置有修改</span>}
              <button
                className="btn"
                disabled={!schedDirty || busy}
                onClick={() => setSchedDraft({ enabled: sched.enabled, interval_hours: sched.interval_hours, keep: sched.keep, offsite_dir: sched.offsite_dir ?? '' })}
              >
                放弃
              </button>
              <button className="btn primary" disabled={!schedDirty || busy} onClick={() => void saveSchedule()}>
                保存定时设置
              </button>
            </div>
          </>
        )}
      </section>

      <section className="card daily-tasks">
        <h3>
          每日定时任务
          <span className="hint">每天到点自动执行：重启服务 / 备份世界 / 发一条控制台命令</span>
          <button className="btn small" onClick={addTask} disabled={taskDraft.length >= 20}>
            ＋ 添加任务
          </button>
        </h3>
        <p className="hint">
          按本机时间（24 小时制）触发，同一任务每天只触发一次；守护进程需在运行（关闭 VineNode 窗口不影响）。常见用法：凌晨 04:00 重启并顺带备份，或提前 5 分钟用命令提醒在线玩家。
        </p>
        {taskErr && <div className="warn-box">{taskErr}</div>}
        {taskDraft.length === 0 && <div className="empty">还没有定时任务。</div>}
        {taskDraft.length > 0 && (
          <div className="task-list">
            {taskDraft.map((t, i) => {
              const kind = TASK_KINDS.find((k) => k.id === t.kind);
              return (
                <div className="task-row" key={t.id}>
                  <label className="chk" title="是否启用">
                    <input type="checkbox" checked={t.enabled} onChange={(e) => patchTask(i, { enabled: e.target.checked })} />
                  </label>
                  <input
                    className="txt task-time"
                    type="time"
                    value={t.time}
                    onChange={(e) => patchTask(i, { time: e.target.value })}
                  />
                  <select
                    className="txt task-kind"
                    value={t.kind}
                    onChange={(e) => patchTask(i, { kind: e.target.value as DailyTask['kind'] })}
                  >
                    {TASK_KINDS.map((k) => (
                      <option key={k.id} value={k.id}>
                        {k.label}
                      </option>
                    ))}
                  </select>
                  {t.kind === 'command' ? (
                    <input
                      className="txt task-cmd"
                      placeholder="控制台命令，例如 say 5 分钟后重启"
                      value={t.command}
                      onChange={(e) => patchTask(i, { command: e.target.value })}
                    />
                  ) : t.kind === 'restart' ? (
                    <span className="task-desc hint task-announce-wrap">
                      <span className="task-desc">{kind?.hint}</span>
                      <label className="task-announce" title="重启前多少秒开始在游戏内广播倒计时，0 = 不公告">
                        提前
                        <input
                          className="txt"
                          type="text"
                          inputMode="numeric"
                          value={t.announce_secs ?? 0}
                          onChange={(e) => {
                            const n = parseInt(e.target.value.replace(/[^0-9]/g, ''), 10);
                            patchTask(i, { announce_secs: Number.isFinite(n) ? Math.min(600, n) : 0 });
                          }}
                        />
                        秒公告
                      </label>
                      <label className="chk task-announce" title="到点后先做一次热备份，备份完成再开始公告/重启；备份失败仍按计划重启">
                        <input
                          type="checkbox"
                          checked={!!t.backup_before_restart}
                          onChange={(e) => patchTask(i, { backup_before_restart: e.target.checked })}
                        />
                        <span>重启前先备份</span>
                      </label>
                    </span>
                  ) : (
                    <span className="task-desc hint">{kind?.hint}</span>
                  )}
                  <span className="task-weekdays" title="只在选中的星期执行；全选等于每天">
                    {['一', '二', '三', '四', '五', '六', '日'].map((label, idx) => {
                      const d = idx + 1;
                      const all = !t.weekdays || t.weekdays.length === 0;
                      const on = all || t.weekdays!.includes(d);
                      return (
                        <button
                          type="button"
                          key={d}
                          className={`wd-chip${on ? ' on' : ''}`}
                          onClick={() => toggleWeekday(i, d)}
                        >
                          {label}
                        </button>
                      );
                    })}
                  </span>
                  <button className="btn small danger" onClick={() => setTaskDraft(taskDraft.filter((_, idx) => idx !== i))}>
                    移除
                  </button>
                  {t.last_fired && <span className="task-fired hint">上次触发 {t.last_fired}</span>}
                </div>
              );
            })}
          </div>
        )}
        {taskDraft.length > 0 && (
          <div className="card-foot">
            {tasksDirty && <span className="dirty">定时任务有修改</span>}
            <button className="btn" disabled={!tasksDirty || taskSaving} onClick={() => setTaskDraft(tasks)}>
              放弃
            </button>
            <button className="btn primary" disabled={!tasksDirty || taskSaving} onClick={() => void saveTasks()}>
              {taskSaving ? '保存中…' : '保存定时任务'}
            </button>
          </div>
        )}
      </section>

      <section className="card">
        <h3>
          世界备份
          {data && <span className="hint path">{data.dir}</span>}
        </h3>
        <p className="hint">
          备份会打包主世界（level-name）、Paper 的下界 / 末地维度（{'{level}'}_nether、{'{level}'}_the_end）以及 server.properties、whitelist.json、ops.json、banned-players.json、banned-ips.json（跳过 session.lock）。
          服务运行中也能备份，开启 RCON 时由守护自动刷盘；恢复必须先停止服务，会整套还原。备份前会检查磁盘剩余空间，少于 200 MB 时放弃本次备份。
        </p>
        {error && <div className="warn-box">{error}</div>}
        <div className="card-foot">
          <span className="hint">
            {hotReady
              ? '服务运行中且已启用 RCON：守护会自动 save-off → save-all flush，再打包，完成后自动恢复保存'
              : service.status === 'running'
                ? '服务正在运行但没有可用的 RCON：直接打包目录（跳过 session.lock）；开启 RCON 后可做一致性热备份'
                : '服务已停止，可创建备份与恢复'}
          </span>
          <button className="btn primary" disabled={busy} onClick={() => void create()}>
            {busy ? '备份中…' : hotReady ? '立即热备份世界' : '立即备份世界'}
          </button>
        </div>
        {data && data.items.length === 0 && <div className="empty">还没有备份。</div>}
        {data && data.items.length > 1 && <BackupSizeTrend items={data.items} />}
        {data && data.items.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>备份文件</th>
                <th>大小</th>
                <th>时间</th>
                <th style={{ width: 200 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.items.map((b) => (
                <tr key={b.file}>
                  <td className="mono">
                    {b.file}
                    {verifyMap[b.file] && (
                      <div className={`verify-res ${verifyMap[b.file].ok ? 'ok' : 'bad'}`}>{verifyMap[b.file].text}</div>
                    )}
                    {!verifyMap[b.file] && b.verify && (
                      <div className={`verify-res ${b.verify.ok ? 'ok' : 'bad'}`}>
                        {b.verify.ok
                          ? `上次校验：通过 · ${new Date(b.verify.ts * 1000).toLocaleString()}`
                          : `上次校验未通过（${new Date(b.verify.ts * 1000).toLocaleString()}）：${(b.verify.problems ?? []).join('；') || '原因未知'}`}
                      </div>
                    )}
                  </td>
                  <td>{fmtBytes(b.bytes)}</td>
                  <td>{b.modified ? new Date(b.modified).toLocaleString() : '—'}</td>
                  <td>
                    <button
                      className="btn small"
                      disabled={verifyBusy === b.file}
                      title="逐个解压核对 CRC，并检查清单里列出的世界和配置是否都在包里（只读，不改文件）"
                      onClick={() => void verify(b.file)}
                    >
                      {verifyBusy === b.file ? '校验中…' : '校验'}
                    </button>
                    <button
                      className="btn small"
                      disabled={service.status === 'running'}
                      title={service.status === 'running' ? '请先停止服务' : ''}
                      onClick={() => askRestore(b.file)}
                    >
                      恢复
                    </button>
                    <button className="btn small danger" onClick={() => askDelete(b.file)}>
                      删除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {offsite && offsite.dir && (
          <div className="sub-block">
            <h4>
              异地副本 <span className="hint path">{offsite.dir}</span>
            </h4>
            <p className="hint">
              异地目录里现有的世界备份。「导入」会先校验这个 zip，再复制回本机备份列表，之后照常点「恢复」（需先停服）。
            </p>
            {offsite.items.length === 0 && <div className="empty">异地目录里还没有 world-*.zip 备份。</div>}
            {offsite.items.length > 0 && (
              <table className="tbl">
                <thead>
                  <tr>
                    <th>备份文件</th>
                    <th>大小</th>
                    <th>时间</th>
                    <th style={{ width: 120 }}>操作</th>
                  </tr>
                </thead>
                <tbody>
                  {offsite.items.map((b) => (
                    <tr key={b.file}>
                      <td className="mono">{b.file}</td>
                      <td>{fmtBytes(b.bytes)}</td>
                      <td>{b.modified ? new Date(b.modified).toLocaleString() : '—'}</td>
                      <td>
                        <button
                          className="btn small"
                          disabled={offsiteBusy === b.file || !!data?.items.some((x) => x.file === b.file)}
                          title={data?.items.some((x) => x.file === b.file) ? '本机备份列表里已经有这一份' : '校验后复制回本机备份列表'}
                          onClick={() => void importOffsite(b.file)}
                        >
                          {offsiteBusy === b.file ? '导入中…' : data?.items.some((x) => x.file === b.file) ? '已在本机' : '导入'}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        )}
      </section>

      <section className="card">
        <h3>
          世界存档 <span className="hint">{worlds ? `主世界：${worlds.main}` : ''}</span>
        </h3>
        <p className="hint">
          列出工作目录里的世界目录（含 Paper 的下界 / 末地维度）及其占用。需要重新开图时用「重置主世界」或「新建世界」，服务必须处于已停止状态。
        </p>
        <div className="card-foot world-new">
          <div className="field grow">
            <label>新建世界（切换 level-name，下次启动生成）</label>
            <input
              className="txt"
              placeholder="世界名，例如 world2 / survival"
              value={newWorld.name}
              onChange={(e) => setNewWorld({ ...newWorld, name: e.target.value.trim() })}
            />
          </div>
          <div className="field">
            <label>种子（选填，留空随机）</label>
            <input
              className="txt"
              placeholder="例如 1234567890"
              value={newWorld.seed}
              onChange={(e) => setNewWorld({ ...newWorld, seed: e.target.value.trim() })}
            />
          </div>
          <button
            className="btn primary"
            disabled={worldBusy || !newWorld.name.trim() || (service.status !== 'stopped' && service.status !== 'crashed')}
            title={service.status !== 'stopped' && service.status !== 'crashed' ? '请先停止服务' : ''}
            onClick={() => void submitCreateWorld()}
          >
            新建世界
          </button>
        </div>
        {worlds && worlds.items.length === 0 && <div className="empty">还没有生成过世界。</div>}
        {worlds && worlds.items.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>世界目录</th>
                <th style={{ width: 110 }}>大小</th>
                <th style={{ width: 150 }}>最后修改</th>
                <th style={{ width: 100 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {worlds.items.map((w) => (
                <tr key={w.name}>
                  <td className="mono">
                    {w.name}
                    {w.is_main && <span className="tag tag-dirty">主世界</span>}
                  </td>
                  <td>{fmtBytes(w.bytes)}</td>
                  <td>{w.modified ?? '—'}</td>
                  <td>
                    {w.is_main ? (
                      <button
                        className="btn small danger"
                        disabled={busy || worldBusy || (service.status !== 'stopped' && service.status !== 'crashed')}
                        title={service.status !== 'stopped' && service.status !== 'crashed' ? '请先停止服务' : ''}
                        onClick={askResetWorld}
                      >
                        重置
                      </button>
                    ) : (
                      <button
                        className="btn small danger"
                        disabled={worldBusy || (service.status !== 'stopped' && service.status !== 'crashed')}
                        title={service.status !== 'stopped' && service.status !== 'crashed' ? '请先停止服务' : '删除这个世界'}
                        onClick={() => askDeleteWorld(w.name)}
                      >
                        删除
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {leftovers && leftovers.items.length > 0 && (
          <div className="sub-block">
            <h4>
              旧留底 <span className="hint">共 {leftovers.items.length} 项，占 {fmtBytes(leftovers.total_bytes)}</span>
            </h4>
            <p className="hint">
              恢复备份或重置世界时，原来的世界目录和配置会自动改名留底（<span className="mono">*.before-restore-*</span>、<span className="mono">*.reset-*</span>），确认不需要回退后可以在这里删掉腾出空间。
            </p>
            <table className="tbl">
              <thead>
                <tr>
                  <th>留底名称</th>
                  <th style={{ width: 110 }}>大小</th>
                  <th style={{ width: 150 }}>最后修改</th>
                  <th style={{ width: 100 }}>操作</th>
                </tr>
              </thead>
              <tbody>
                {leftovers.items.map((it) => (
                  <tr key={it.name}>
                    <td className="mono">{it.name}</td>
                    <td>{fmtBytes(it.bytes)}</td>
                    <td>{it.modified ? new Date(it.modified).toLocaleString() : '—'}</td>
                    <td>
                      <button
                        className="btn small danger"
                        disabled={leftBusy}
                        onClick={() => askCleanLeftovers([it.name], `「${it.name}」`, it.bytes)}
                      >
                        删除
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            <div className="card-foot">
              <span className="hint">全选删除会一次清掉上面列出的所有留底</span>
              <button
                className="btn danger"
                disabled={leftBusy}
                onClick={() => askCleanLeftovers(leftovers.items.map((x) => x.name), '这些留底', leftovers.total_bytes)}
              >
                {leftBusy ? '清理中…' : '全部清理'}
              </button>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}

/** 备份体积趋势：最近 12 份备份的大小柱状图（由旧到新），一眼看出世界是不是在膨胀或突然变小。 */
function BackupSizeTrend({ items }: { items: BackupItem[] }) {
  const pts = [...items].slice(0, 12).reverse();
  if (pts.length < 2) return null;
  const max = Math.max(...pts.map((p) => p.bytes)) || 1;
  const total = pts.reduce((a, b) => a + b.bytes, 0);
  const latest = pts[pts.length - 1];
  const prev = pts[pts.length - 2];
  const delta = prev && prev.bytes > 0 ? Math.round(((latest.bytes - prev.bytes) / prev.bytes) * 100) : null;
  return (
    <div className="bk-trend">
      <div className="bk-trend-head">
        <span className="stat-label">备份体积趋势 · 最近 {pts.length} 份</span>
        <span className="bk-trend-now">
          最新 {fmtBytes(latest.bytes)}
          {delta != null && delta !== 0 && <span className={delta > 0 ? 'up' : 'down'}>{delta > 0 ? ` ↑${delta}%` : ` ↓${Math.abs(delta)}%`}</span>}
          <span className="bk-trend-total"> · 合计 {fmtBytes(total)}</span>
        </span>
      </div>
      <div className="bk-bars">
        {pts.map((p) => (
          <div
            key={p.file}
            className={`bk-bar ${p.verify && !p.verify.ok ? 'bad' : ''}`}
            title={`${p.file}\n${fmtBytes(p.bytes)}${p.modified ? ' · ' + new Date(p.modified).toLocaleString() : ''}${p.verify ? (p.verify.ok ? '\n上次校验：通过' : '\n上次校验：未通过') : ''}`}
          >
            <i style={{ height: `${Math.max(8, Math.round((p.bytes / max) * 100))}%` }} />
          </div>
        ))}
      </div>
    </div>
  );
}