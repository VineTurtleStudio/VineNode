import { useCallback, useEffect, useRef, useState } from 'react';
import { api, DaemonInfo, desktopNotify, fmtBytes, fmtUptime, HistoryData, HistoryPoint, McPing, mcPing, PlayerEvent, portBusy, portOwner, PortOwner, ServiceStatus, STATUS_LABEL } from './api';
import TerminalView from './TerminalView';
import ConfigView from './ConfigView';
import BackupView from './BackupView';
import CreateView from './CreateView';
import LogsView from './LogsView';
import NetworkView from './NetworkView';
import NotifyView from './NotifyView';
import SettingsView from './SettingsView';
import PlayersView from './PlayersView';
import AddonsView from './AddonsView';
import UpdatesView from './UpdatesView';

type Tab = 'terminal' | 'players' | 'addons' | 'updates' | 'config' | 'backup';
type View = 'service' | 'logs' | 'create' | 'network' | 'notify' | 'settings';

type Dialog = {
  title: string;
  body: string;
  confirmLabel: string;
  danger?: boolean;
  onConfirm: () => Promise<void> | void;
};

export default function App() {
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [connected, setConnected] = useState<boolean | null>(null);
  const [connError, setConnError] = useState<string>('');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>('terminal');
  const [view, setView] = useState<View>('service');
  const [notice, setNotice] = useState<string>('');
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [portInUse, setPortInUse] = useState<boolean>(false);
  const [portHolder, setPortHolder] = useState<PortOwner | null>(null);
  const [ping, setPing] = useState<McPing | null>(null);
  const [daemon, setDaemon] = useState<DaemonInfo | null>(null);
  const [notifyOn, setNotifyOn] = useState<boolean>(() => window.localStorage.getItem('vn_notify') !== '0');
  const noticeTimer = useRef<number | undefined>(undefined);
  const prevStatus = useRef<Record<string, string>>({});
  const prevConn = useRef<boolean | null>(null);
  const prevEventSeq = useRef<Record<string, number>>({});
  const tickCount = useRef(0);

  const toast = useCallback((msg: string) => {
    setNotice(msg);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(''), 6000);
  }, []);

  const pushDesktop = useCallback((title: string, body: string) => {
    if (window.localStorage.getItem('vn_notify') === '0') return;
    void desktopNotify(title, body);
  }, []);

  const toggleNotify = () => {
    setNotifyOn((v) => {
      const n = !v;
      window.localStorage.setItem('vn_notify', n ? '1' : '0');
      return n;
    });
  };

  const tick = useCallback(async () => {
    try {
      const res = await api.status();
      if (res.ok && Array.isArray(res.data)) {
        const list = res.data as ServiceStatus[];
        // 桌面通知：运行中的服务掉线 / 被熔断 / 启动失败时提醒一次
        for (const s of list) {
          const before = prevStatus.current[s.id];
          if (before && (before === 'running' || before === 'starting' || before === 'external') && (s.status === 'crashed' || s.status === 'stopped' || s.status === 'backoff')) {
            const kind = s.last_exit?.kind;
            if (s.status === 'crashed' || kind === 'crash' || kind === 'oom' || kind === 'spawn-failed' || kind === 'external-exit') {
              const why = kind === 'oom' ? '内存不足' : kind === 'spawn-failed' ? '启动失败' : kind === 'crash' ? '异常退出' : s.status === 'crashed' ? '连续失败已熔断' : '进程退出';
              pushDesktop(`VineNode：${s.name} 已停止`, `${why}${s.last_exit?.hint ? ' — ' + s.last_exit.hint : ''}${s.status === 'crashed' ? '（已熔断，不会自动重启）' : ''}`);
            }
          }
          prevStatus.current[s.id] = s.status;
          // 玩家进出服提醒：只播报首次拉取之后的新事件（第一次见到服务时只记基线，不补弹旧事件）
          const evLast = s.last_event_seq ?? 0;
          const evBefore = prevEventSeq.current[s.id];
          if (evBefore !== undefined && evLast > evBefore && Array.isArray(s.player_events)) {
            const fresh = (s.player_events as PlayerEvent[]).filter((e) => e.seq > evBefore);
            for (const ev of fresh.slice(-5)) {
              const text = ev.kind === 'join' ? `${ev.name} 加入了 ${s.name}` : ev.kind === 'leave' ? `${ev.name} 退出了 ${s.name}` : '';
              if (!text) continue;
              pushDesktop(`VineNode：${s.name}`, text);
              toast(text);
            }
          }
          prevEventSeq.current[s.id] = evLast;
        }
        setServices(list);
        const wasConnected = prevConn.current;
        prevConn.current = true;
        if (wasConnected === false) pushDesktop('VineNode：守护进程已恢复连接', 'vined 重新连上了，服务状态已同步。');
        setConnected(true);
        setConnError('');
        setSelectedId((cur) => {
          if (cur && list.some((s) => s.id === cur)) return cur;
          return list[0]?.id ?? null;
        });
        // 守护信息（版本 / PID / 运行时长）每 15 秒刷新一次
        if (tickCount.current % 15 === 0) {
          void api.daemonInfo().then((r) => {
            if (r.ok && r.data) setDaemon(r.data as DaemonInfo);
          });
        }
        tickCount.current++;
      } else {
        if (prevConn.current === true) pushDesktop('VineNode：与 vined 的连接断开', '守护进程可能已退出，服务可能仍在运行，请打开 VineNode 检查。');
        prevConn.current = false;
        setConnected(false);
        setConnError(res.error ?? '未知错误');
      }
    } catch (e) {
      if (prevConn.current === true) pushDesktop('VineNode：与 vined 的连接断开', '守护进程可能已退出，请打开 VineNode 检查。');
      prevConn.current = false;
      setConnected(false);
      setConnError(String(e));
    }
  }, [pushDesktop, toast]);

  useEffect(() => {
    void tick();
    const t = window.setInterval(() => void tick(), 1000);
    return () => window.clearInterval(t);
  }, [tick]);

  const selected = services.find((s) => s.id === selectedId) ?? null;
  const selId = selected?.id ?? null;
  const selPid = selected?.pid ?? null;
  const selPort = selected?.port ?? null;

  // 服务显示为未运行、但端口有程序在监听：多半是外部拉起的实例，提示用户别重复启动
  useEffect(() => {
    if (selId == null || selPid != null || selPort == null) {
      setPortInUse(false);
      setPortHolder(null);
      return;
    }
    let alive = true;
    const probe = async () => {
      const busy = await portBusy(selPort);
      if (!alive) return;
      setPortInUse(busy);
      setPortHolder(busy ? await portOwner(selPort) : null);
    };
    void probe();
    const t = window.setInterval(() => void probe(), 3000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [selId, selPid, selPort]);

  const selKind = selected?.kind ?? null;
  const selRunning = selected?.pid != null && selected?.status === 'running';
  // Minecraft 服务运行中时定时做 Server List Ping，显示在线人数与版本
  useEffect(() => {
    setPing(null);
    if (selKind !== 'mc-java' || !selRunning || selPort == null) return;
    let alive = true;
    let busy = false;
    const probe = async () => {
      if (busy) return;
      busy = true;
      const p = await mcPing(selPort);
      busy = false;
      if (alive) setPing(p);
    };
    void probe();
    const t = window.setInterval(() => void probe(), 5000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [selKind, selRunning, selPort]);

  // 选中的服务不是 MC 时，玩家页签自动退回终端
  useEffect(() => {
    if ((tab === 'players' || tab === 'addons' || tab === 'updates') && selKind !== 'mc-java') setTab('terminal');
  }, [tab, selKind]);

  const askStart = async (s: ServiceStatus) => {
    if (s.port != null && (await portBusy(s.port))) {
      const holder = await portOwner(s.port);
      const who = holder ? `占用方：${holder.name}（PID ${holder.pid}）。` : '';
      setDialog({
        title: `端口 ${s.port} 已被占用`,
        body: `本机 ${s.port} 端口现在有程序在监听，但 VineNode 里「${s.name}」显示为未运行。${who}很可能是一个不受 VineNode 管理的实例还在跑（例如旧看门狗拉起的）。再启动一个会发生端口冲突。确认这是误报再继续。`,
        confirmLabel: '仍然启动',
        danger: true,
        onConfirm: async () => {
          await run(api.start(s.id));
        },
      });
      return;
    }
    await run(api.start(s.id));
  };

  const run = async (p: Promise<{ ok: boolean; error?: string }>) => {
    const res = await p;
    if (!res.ok) toast(res.error ?? '操作失败');
  };

  // 侧栏批量操作：只处理能正常启停的服务，外部进程 / 熔断 / 等待重启等按各自状态跳过
  const [bulkBusy, setBulkBusy] = useState(false);
  const bulkStart = async () => {
    const list = services.filter((s) => s.status === 'stopped' || s.status === 'crashed');
    if (list.length === 0) {
      toast('没有处于已停止 / 已熔断状态的服务');
      return;
    }
    setBulkBusy(true);
    let ok = 0;
    const bad: string[] = [];
    for (const s of list) {
      const r = await api.start(s.id);
      if (r.ok) ok++;
      else bad.push(`${s.name}：${r.error ?? '启动失败'}`);
    }
    setBulkBusy(false);
    toast(`已启动 ${ok}/${list.length} 个服务${bad.length > 0 ? `；${bad.join('；')}` : ''}`);
    void tick();
  };
  const bulkStop = async () => {
    const list = services.filter((s) => s.status === 'running' || s.status === 'starting' || s.status === 'backoff');
    if (list.length === 0) {
      const ext = services.filter((s) => s.status === 'external').length;
      toast(ext > 0 ? `没有可优雅停止的服务（${ext} 个是外部进程，需要在各自菜单里强制结束）` : '没有正在运行的服务');
      return;
    }
    setBulkBusy(true);
    let ok = 0;
    const bad: string[] = [];
    for (const s of list) {
      const r = await api.stop(s.id);
      if (r.ok) ok++;
      else bad.push(`${s.name}：${r.error ?? '停止失败'}`);
    }
    setBulkBusy(false);
    toast(`已发送停止指令给 ${ok}/${list.length} 个服务，正在保存退出${bad.length > 0 ? `；${bad.join('；')}` : ''}`);
    void tick();
  };

  const askStop = (s: ServiceStatus) =>
    setDialog({
      title: `停止 ${s.name}？`,
      body: '会先发送停止命令并等待服务保存退出；超时（默认 30 秒）后才会强制结束。停止后不会自动拉起。',
      confirmLabel: '停止服务',
      onConfirm: async () => {
        await run(api.stop(s.id));
      },
    });

  const askRestart = (s: ServiceStatus) =>
    setDialog({
      title: `重启 ${s.name}？`,
      body: '将先优雅停止，退出后立即重新启动。连接中的玩家会断开。',
      confirmLabel: '重启',
      onConfirm: async () => {
        await run(api.restart(s.id));
      },
    });

  const askKill = (s: ServiceStatus) =>
    setDialog({
      title: `强制结束 ${s.name}？`,
      body: '直接结束进程，不给服务保存数据的时间，可能丢失存档或最近的数据。之后是否拉起由「自动重启」开关决定。',
      confirmLabel: '强制结束',
      danger: true,
      onConfirm: async () => {
        await run(api.stop(s.id, true));
      },
    });

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <span className="brand-mark">V</span>
          <span className="brand-name">VineNode</span>
        </div>
        <div className="topnav">
          <button className={`topnav-btn ${view === 'service' ? 'active' : ''}`} onClick={() => setView('service')}>
            服务
          </button>
          <button className={`topnav-btn ${view === 'logs' ? 'active' : ''}`} onClick={() => setView('logs')}>
            日志
          </button>
          <button className={`topnav-btn ${view === 'network' ? 'active' : ''}`} onClick={() => setView('network')}>
            网络
          </button>
          <button className={`topnav-btn ${view === 'notify' ? 'active' : ''}`} onClick={() => setView('notify')}>
            通知
          </button>
          <button className={`topnav-btn ${view === 'settings' ? 'active' : ''}`} onClick={() => setView('settings')}>
            设置
          </button>
          <button className={`topnav-btn ${view === 'create' ? 'active' : ''}`} onClick={() => setView('create')}>
            ＋ 新建服务
          </button>
        </div>
        <div className="conn">
          {connected === true && (
            <span
              className="conn-ok"
              title={
                daemon
                  ? `vined v${daemon.version} · PID ${daemon.pid} · 已运行 ${fmtUptime(daemon.uptime_secs)} · ${daemon.running}/${daemon.services} 个服务在线\n数据目录：${daemon.data_dir}` +
                    (daemon.disk_free_bytes != null
                      ? `\n数据目录磁盘剩余：${fmtBytes(daemon.disk_free_bytes)}${daemon.disk_total_bytes ? ` / 共 ${fmtBytes(daemon.disk_total_bytes)}` : ''}`
                      : '')
                  : undefined
              }
            >
              ● vined 已连接{daemon ? <span className="conn-ver">v{daemon.version}</span> : null}
            </span>
          )}
          {connected === false && (
            <span className="conn-bad" title={connError}>
              ● vined 未连接 —— 请确认守护进程已启动（vined daemon）
            </span>
          )}
          {connected === null && <span className="conn-wait">连接中…</span>}
          <button
            className={`bell-btn ${notifyOn ? 'on' : ''}`}
            title={notifyOn ? '桌面通知：开（服务异常退出 / 守护断开时弹系统通知）' : '桌面通知：关'}
            onClick={toggleNotify}
          >
            {notifyOn ? '🔔' : '🔕'}
          </button>
        </div>
      </header>

      <div className="body">
        <aside className="sidebar">
          <div className="sidebar-title">
            服务
            <span className="count">{services.length}</span>
          </div>
          {services.length > 0 && (
            <div className="side-bulk">
              <button
                className="btn small"
                disabled={bulkBusy || !services.some((s) => s.status === 'stopped' || s.status === 'crashed')}
                title="依次启动所有处于已停止 / 已熔断状态的服务"
                onClick={() => void bulkStart()}
              >
                全部启动
              </button>
              <button
                className="btn small"
                disabled={bulkBusy || !services.some((s) => s.status === 'running' || s.status === 'starting' || s.status === 'backoff')}
                title="依次向运行中的服务发送停止指令（外部进程不在此列）"
                onClick={() => void bulkStop()}
              >
                全部停止
              </button>
            </div>
          )}
          {services.length === 0 && <div className="empty">还没有服务。点顶部的「＋ 新建服务」从零安装一个，或把现成的服务端目录登记进来。</div>}
          {services.map((s) => (
            <button
              key={s.id}
              className={`svc-item ${view === 'service' && s.id === selectedId ? 'active' : ''}`}
              onClick={() => {
                setSelectedId(s.id);
                setView('service');
              }}
            >
              <span className={`dot st-${s.status}`} />
              <span className="svc-text">
                <span className="svc-name">{s.name}</span>
                <span className="svc-sub">
                  {STATUS_LABEL[s.status] ?? s.status}
                  {s.pid != null ? ` · ${s.pid}` : ''}
                </span>
              </span>
              {s.uptime_secs != null && s.status === 'running' && <span className="svc-up">{fmtUptime(s.uptime_secs)}</span>}
            </button>
          ))}
        </aside>

        <main className="main">
          {view === 'create' && (
            <section className="page-wrap">
              <CreateView
                onNotice={toast}
                onDone={(id) => {
                  if (id) setSelectedId(id);
                  setView('service');
                  void tick();
                }}
              />
            </section>
          )}
          {view === 'logs' && (
            <section className="page-wrap logs-wrap">
              <LogsView services={services} onNotice={toast} />
            </section>
          )}
          {view === 'network' && (
            <section className="page-wrap">
              <NetworkView onNotice={toast} ask={setDialog} />
            </section>
          )}
          {view === 'notify' && (
            <section className="page-wrap">
              <NotifyView onNotice={toast} />
            </section>
          )}
          {view === 'settings' && (
            <section className="page-wrap">
              <SettingsView onNotice={toast} />
            </section>
          )}
          {view === 'service' && !selected && (
            <div className="empty-main">
              {services.length === 0 ? '还没有登记任何服务，点顶部「＋ 新建服务」开始。' : '选择左侧的服务查看终端与控制项。'}
            </div>
          )}
          {view === 'service' && selected && (
            <>
              <section className="svc-head">
                <div className="svc-title">
                  <div className="svc-ident">
                    <h1>{selected.name}</h1>
                    <span className={`pill st-${selected.status}`}>{STATUS_LABEL[selected.status] ?? selected.status}</span>
                    <span className="kind-tag">{kindLabel(selected.kind)}</span>
                  </div>
                  <div className="svc-actions">
                  <button className="btn primary" disabled={selected.status !== 'stopped' && selected.status !== 'crashed'} onClick={() => void askStart(selected)}>
                    启动
                  </button>
                  <button className="btn" disabled={selected.status === 'stopped' || selected.status === 'crashed' || selected.status === 'external'} onClick={() => askRestart(selected)}>
                    重启
                  </button>
                  <button
                    className="btn"
                    disabled={selected.status === 'stopped' || selected.status === 'crashed' || selected.status === 'external'}
                    title={selected.status === 'external' ? '外部进程没有输入管道，只能「强制结束」' : undefined}
                    onClick={() => askStop(selected)}
                  >
                    停止
                  </button>
                  <button className="btn danger" disabled={selected.pid == null} onClick={() => askKill(selected)}>
                    强制结束
                  </button>
                  {selected.status !== 'stopped' && selected.status !== 'crashed' && selected.status !== 'external' && (
                    <button
                      className="btn"
                      title="维护模式：暂停后进程退出不会被自动拉起；恢复时打开开关再手动启动"
                      onClick={() =>
                        setDialog({
                          title: `停止并挂起 ${selected.name}？`,
                          body: '优雅停止服务，同时关闭自动重启。适合维护或计划性停服，恢复时打开「自动重启」并手动启动。',
                          confirmLabel: '停止并挂起',
                          onConfirm: async () => {
                            await run(api.setAuto(selected.id, false));
                            await run(api.stop(selected.id));
                          },
                        })
                      }
                    >
                      停止并挂起
                    </button>
                  )}
                  <label
                    className="switch"
                    title={selected.status === 'external' ? '外部进程不受自动重启管理' : '关闭后，进程退出不再被拉起（维护模式）'}
                  >
                    <input
                      type="checkbox"
                      disabled={selected.status === 'external'}
                      checked={selected.auto_restart}
                      onChange={(e) => void run(api.setAuto(selected.id, e.target.checked))}
                    />
                    <span>自动重启</span>
                  </label>
                </div>
                </div>
                <div className="stat-strip">
                  <Stat label="运行时长" value={selected.pid != null ? fmtUptime(selected.uptime_secs) : '—'} />
                  <Stat label="常驻内存" value={selected.mem_bytes != null ? fmtBytes(selected.mem_bytes) : '—'} />
                  <Stat label="监听端口" value={selected.port != null ? String(selected.port) : '—'} />
                  <Stat label="进程 PID" value={selected.pid != null ? String(selected.pid) : '—'} />
                  {selected.kind === 'mc-java' && selected.mspt != null && (
      <Stat
        className="stat-tps"
        label="平均 MSPT"
        value={`${selected.mspt.toFixed(1)} ms`}
      />
    )}
    {selected.kind === 'mc-java' && selected.tps && (
                    <Stat
                      className="stat-tps"
                      label="TPS 1m / 5m / 15m"
                      value={selected.tps.map((v) => v.toFixed(1)).join('/')}
                    />
                  )}
                  {selected.kind === 'mc-java' && (
                    <Stat
                      label="在线玩家"
                      value={
                        ping?.ok
                          ? `${ping.players_online ?? 0} / ${ping.players_max ?? '?'}`
                          : selected.status === 'running'
                            ? '…'
                            : '—'
                      }
                    />
                  )}
                </div>
                <TrendStrip service={selected} />
                {selected.kind === 'mc-java' && ping?.ok && (ping.version || ping.description) && (
                  <div className="svc-ping-line">
                    {ping.version && <span className="chip on">{ping.version}</span>}
                    {ping.latency_ms != null && <span className="chip">{ping.latency_ms} ms</span>}
                    {ping.description && <span className="ping-motd">{ping.description}</span>}
                  </div>
                )}
                {selected.status === 'external' && (
                  <div className="adopt-note">
                    <div>
                      <b>外部进程 pid {selected.pid}</b>
                      这个进程是 VineNode 认领的（之前由旧守护 / 旧看门狗 / 手动启动拉起，或上一次守护退出时留下）。可以看状态、内存、运行时长和日志；但它没有输入管道，发不了控制台命令也不能优雅停止，只能「强制结束」。它退出后如果「自动重启」是开的，VineNode 会按正常方式重新拉起并接管。
                    </div>
                    <div className="adopt-actions">
                      <button
                        className="btn small"
                        onClick={() =>
                          setDialog({
                            title: `解除认领 ${selected.name}？`,
                            body: '解除后 VineNode 不再监视这个进程，进程本身继续运行、不会中断。想再次认领的话，在服务页的黄色提示条里点「认领该进程」。',
                            confirmLabel: '解除认领',
                            onConfirm: async () => {
                              const r = await api.releaseAdopt(selected.id);
                              if (!r.ok) toast(r.error ?? '操作失败');
                              else toast('已解除认领，进程仍在运行');
                              void tick();
                            },
                          })
                        }
                      >
                        解除认领（不结束进程）
                      </button>
                    </div>
                  </div>
                )}
                {portInUse && selected.pid == null && (
                  <div className="warn-box port-warn">
                    <b>端口 {selected.port} 有程序在监听，但服务未由 VineNode 运行。</b>
                    {portHolder ? (
                      <>
                        当前占用方：<code>{portHolder.name}</code>（PID <code>{portHolder.pid}</code>）。
                      </>
                    ) : null}
                    可能有一个外部实例（旧看门狗 / 手动启动）还在跑。此时点「启动」会弹确认；也可以执行
                    <code>netstat -ano | findstr :{selected.port}</code> 自己核对。
                    {portHolder && (
                      <div className="port-warn-actions">
                        <button
                          className="btn small primary"
                          title="不重启、不中断这个进程，只是把它交给 VineNode 监视状态与日志"
                          onClick={() =>
                            setDialog({
                              title: `认领 ${portHolder.name}（PID ${portHolder.pid}）？`,
                              body: `把这个已经在跑的外部进程交给 VineNode 监视：状态、内存、运行时长和日志都能看到，进程退出后由「自动重启」策略接手启动。不会重启或中断它；但它仍是外部进程，控制台发不了命令（Minecraft 可走 RCON），要完全接管需等它退出后再启动。`,
                              confirmLabel: '认领进程',
                              onConfirm: async () => {
                                const r = await api.adoptService(selected.id, portHolder.pid);
                                if (!r.ok) toast(r.error ?? '认领失败');
                                else toast(`已认领 pid ${portHolder.pid}，开始监视`);
                                void tick();
                              },
                            })
                          }
                        >
                          认领该进程
                        </button>
                      </div>
                    )}
                  </div>
                )}
                {selected.last_exit && (
                  <div className="exit-info">
                    上次退出：<b>{exitKindLabel(selected.last_exit.kind)}</b>，退出码 {selected.last_exit.code ?? '—'}，运行 {fmtUptime(selected.last_exit.uptime_secs)}
                    {selected.failures > 0 && <> · 连续失败 {selected.failures} 次</>}
                    {selected.last_exit.diag_file && <span className="path">诊断：{selected.last_exit.diag_file}</span>}
                    {selected.last_exit.hint && <div className="exit-hint">排查建议：{selected.last_exit.hint}</div>}
                  </div>
                )}
              </section>

              <nav className="tabs">
                {(
                  ([
                    ['terminal', '终端'],
                    ...(selected.kind === 'mc-java' ? ([['players', '玩家'], ['addons', '插件'], ['updates', '更新']] as [Tab, string][]) : []),
                    ['config', '配置'],
                    ['backup', '备份'],
                  ] as [Tab, string][])
                ).map(([k, label]) => (
                  <button key={k} className={`tab ${tab === k ? 'active' : ''}`} onClick={() => setTab(k)}>
                    {label}
                  </button>
                ))}
              </nav>

              {tab === 'terminal' && (
                <section className="console">
                  <TerminalView
                    serviceId={selected.id}
                    kind={selected.kind}
                    running={selected.pid != null && selected.status !== 'external'}
                    external={selected.status === 'external'}
                    onNotice={toast}
                  />
                </section>
              )}
              {tab === 'players' && selected.kind === 'mc-java' && (
                <section className="page-wrap">
                  <PlayersView key={selected.id} service={selected} onNotice={toast} ask={setDialog} />
                </section>
              )}
              {tab === 'addons' && selected.kind === 'mc-java' && (
                <section className="page-wrap">
                  <AddonsView key={selected.id} service={selected} onNotice={toast} ask={setDialog} onChanged={() => void tick()} />
                </section>
              )}
              {tab === 'updates' && selected.kind === 'mc-java' && (
                <section className="page-wrap">
                  <UpdatesView key={selected.id} service={selected} onNotice={toast} ask={setDialog} onChanged={() => void tick()} />
                </section>
              )}
              {tab === 'config' && (
                <section className="page-wrap">
                  <ConfigView
                    key={selected.id}
                    service={selected}
                    onNotice={toast}
                    onChanged={() => void tick()}
                    ask={setDialog}
                    onRemoved={() => {
                      setSelectedId(null);
                      void tick();
                    }}
                  />
                </section>
              )}
              {tab === 'backup' && (
                <section className="page-wrap">
                  <BackupView key={selected.id} service={selected} onNotice={toast} ask={setDialog} />
                </section>
              )}
            </>
          )}
        </main>
      </div>

      {notice && <div className="toast">{notice}</div>}

      {dialog && (
        <div className="modal-mask" onClick={() => setDialog(null)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h2>{dialog.title}</h2>
            <p>{dialog.body}</p>
            <div className="modal-actions">
              <button className="btn" onClick={() => setDialog(null)}>
                取消
              </button>
              <button
                className={`btn ${dialog.danger ? 'danger-solid' : 'primary'}`}
                onClick={async () => {
                  const d = dialog;
                  setDialog(null);
                  await d.onConfirm();
                }}
              >
                {dialog.confirmLabel}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

/** 最近 1 小时资源趋势：内存（所有服务）+ TPS（MC 且开启 RCON 时才有数据） */
function TrendStrip({ service }: { service: ServiceStatus }) {
  const [hist, setHist] = useState<HistoryPoint[]>([]);
  const refresh = useCallback(async () => {
    const res = await api.history(service.id);
    if (res.ok && res.data) setHist(((res.data as HistoryData).points ?? []) as HistoryPoint[]);
  }, [service.id]);
  useEffect(() => {
    setHist([]);
    void refresh();
    const t = window.setInterval(() => void refresh(), 10000);
    return () => window.clearInterval(t);
  }, [refresh]);

  const memPts = hist.filter((p) => p.mem_bytes != null).map((p) => p.mem_bytes as number);
  const tpsPts = hist.filter((p) => p.tps != null).map((p) => p.tps as number);
  const playerPts = hist.filter((p) => p.players != null).map((p) => p.players as number);
  const msptPts = hist.filter((p) => p.mspt != null).map((p) => p.mspt as number);
  const hasTps = service.kind === 'mc-java' && tpsPts.length > 0;
  const hasPlayers = service.kind === 'mc-java' && playerPts.length > 0;
  const hasMspt = service.kind === 'mc-java' && msptPts.length > 0;
  if (memPts.length < 2 && tpsPts.length < 2 && playerPts.length < 2 && msptPts.length < 2) return null;
  const memLast = memPts.length > 0 ? memPts[memPts.length - 1] : null;
  const tpsLast = tpsPts.length > 0 ? tpsPts[tpsPts.length - 1] : null;
  const playersLast = playerPts.length > 0 ? playerPts[playerPts.length - 1] : null;
  const msptLast = msptPts.length > 0 ? msptPts[msptPts.length - 1] : null;
  return (
    <div className="trend-strip">
      {memPts.length >= 2 && (
        <div className="trend-card">
          <div className="trend-head">
            <span className="stat-label">内存趋势 · 最近 {(memPts.length * 10 / 60).toFixed(0) || 1} 分钟</span>
            <span className="trend-now">{memLast != null ? fmtBytes(memLast) : '—'}</span>
          </div>
          <Sparkline values={memPts} stroke="#60a5fa" fill="rgba(96, 165, 250, 0.16)" />
        </div>
      )}
      {hasTps && (
        <div className="trend-card">
          <div className="trend-head">
            <span className="stat-label">TPS 趋势 · 最近 {(tpsPts.length * 10 / 60).toFixed(0) || 1} 分钟</span>
            <span className="trend-now">{tpsLast != null ? tpsLast.toFixed(1) : '—'}</span>
          </div>
          <Sparkline values={tpsPts} stroke="#34d399" fill="rgba(52, 211, 153, 0.16)" min={Math.min(10, Math.min(...tpsPts))} max={20} />
        </div>
      )}
      {hasPlayers && (
        <div className="trend-card">
          <div className="trend-head">
            <span className="stat-label">玩家数趋势 · 最近 {(playerPts.length * 10 / 60).toFixed(0) || 1} 分钟</span>
            <span className="trend-now">{playersLast != null ? `${playersLast} 人` : '—'}</span>
          </div>
          <Sparkline values={playerPts} stroke="#fb923c" fill="rgba(251, 146, 60, 0.16)" min={0} />
        </div>
      )}
      {hasMspt && (
        <div className="trend-card">
          <div className="trend-head">
            <span className="stat-label">MSPT 趋势 · 最近 {(msptPts.length * 10 / 60).toFixed(0) || 1} 分钟</span>
            <span className="trend-now">{msptLast != null ? `${msptLast.toFixed(1)} ms` : '—'}</span>
          </div>
          <Sparkline values={msptPts} stroke={msptLast != null && msptLast > 50 ? '#f87171' : '#a78bfa'} fill={msptLast != null && msptLast > 50 ? 'rgba(248, 113, 113, 0.16)' : 'rgba(167, 139, 250, 0.16)'} min={0} />
        </div>
      )}
    </div>
  );
}

function Sparkline({ values, stroke, fill, min, max }: { values: number[]; stroke: string; fill: string; min?: number; max?: number }) {
  const W = 300;
  const H = 46;
  const lo = min ?? Math.min(...values);
  const hi = max ?? Math.max(...values);
  const span = hi - lo || 1;
  const pts = values.map((v, i) => {
    const x = values.length > 1 ? (i / (values.length - 1)) * W : 0;
    const y = H - 3 - ((v - lo) / span) * (H - 6);
    return [x, Math.max(2, Math.min(H - 2, y))] as const;
  });
  const line = pts.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(' ');
  const area = `0,${H} ${line} ${W},${H}`;
  return (
    <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
      <polygon points={area} fill={fill} />
      <polyline points={line} fill="none" stroke={stroke} strokeWidth={1.6} vectorEffect="non-scaling-stroke" strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  );
}

function Stat({ label, value, className }: { label: string; value: string; className?: string }) {
  return (
    <div className={`stat${className ? ` ${className}` : ''}`}>
      <span className="stat-label">{label}</span>
      <span className="stat-value">{value}</span>
    </div>
  );
}

function kindLabel(kind: string): string {
  switch (kind) {
    case 'mc-java':
      return 'Minecraft';
    case 'process':
      return '可执行进程';
    default:
      return kind;
  }
}

function exitKindLabel(kind: string): string {
  switch (kind) {
    case 'requested':
      return '人工停止/重启';
    case 'normal':
      return '正常退出';
    case 'oom':
      return '内存不足';
    case 'crash':
      return '异常退出';
    case 'spawn-failed':
      return '启动失败';
    case 'external-exit':
      return '外部进程结束';
    default:
      return kind;
  }
}