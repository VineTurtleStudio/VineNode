import { useCallback, useEffect, useRef, useState } from 'react';
import { api, fmtBytes, fmtUptime, ServiceStatus, STATUS_LABEL } from './api';
import TerminalView from './TerminalView';
import ConfigView from './ConfigView';
import BackupView from './BackupView';
import CreateView from './CreateView';
import NetworkView from './NetworkView';

type Tab = 'terminal' | 'config' | 'backup';
type View = 'service' | 'create' | 'network';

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
  const noticeTimer = useRef<number | undefined>(undefined);

  const toast = useCallback((msg: string) => {
    setNotice(msg);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(''), 6000);
  }, []);

  const tick = useCallback(async () => {
    try {
      const res = await api.status();
      if (res.ok && Array.isArray(res.data)) {
        setServices(res.data as ServiceStatus[]);
        setConnected(true);
        setConnError('');
        setSelectedId((cur) => {
          if (cur && res.data.some((s: ServiceStatus) => s.id === cur)) return cur;
          return res.data[0]?.id ?? null;
        });
      } else {
        setConnected(false);
        setConnError(res.error ?? '未知错误');
      }
    } catch (e) {
      setConnected(false);
      setConnError(String(e));
    }
  }, []);

  useEffect(() => {
    void tick();
    const t = window.setInterval(() => void tick(), 1000);
    return () => window.clearInterval(t);
  }, [tick]);

  const selected = services.find((s) => s.id === selectedId) ?? null;

  const run = async (p: Promise<{ ok: boolean; error?: string }>) => {
    const res = await p;
    if (!res.ok) toast(res.error ?? '操作失败');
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
          <button className={`topnav-btn ${view === 'network' ? 'active' : ''}`} onClick={() => setView('network')}>
            网络
          </button>
          <button className={`topnav-btn ${view === 'create' ? 'active' : ''}`} onClick={() => setView('create')}>
            ＋ 新建服务
          </button>
        </div>
        <div className="conn">
          {connected === true && <span className="conn-ok">● vined 已连接</span>}
          {connected === false && (
            <span className="conn-bad" title={connError}>
              ● vined 未连接 —— 请确认守护进程已启动（vined daemon）
            </span>
          )}
          {connected === null && <span className="conn-wait">连接中…</span>}
        </div>
      </header>

      <div className="body">
        <aside className="sidebar">
          <div className="sidebar-title">
            服务
            <span className="count">{services.length}</span>
          </div>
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
          {view === 'network' && (
            <section className="page-wrap">
              <NetworkView onNotice={toast} />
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
                  <button className="btn primary" disabled={selected.status !== 'stopped' && selected.status !== 'crashed'} onClick={() => void run(api.start(selected.id))}>
                    启动
                  </button>
                  <button className="btn" disabled={selected.status === 'stopped' || selected.status === 'crashed'} onClick={() => askRestart(selected)}>
                    重启
                  </button>
                  <button className="btn" disabled={selected.status === 'stopped' || selected.status === 'crashed'} onClick={() => askStop(selected)}>
                    停止
                  </button>
                  <button className="btn danger" disabled={selected.pid == null} onClick={() => askKill(selected)}>
                    强制结束
                  </button>
                  {selected.status !== 'stopped' && selected.status !== 'crashed' && (
                    <button
                      className="btn"
                      title="挂起自动重启：先创建 WATCHDOG_OFF 的效果，next 停服后不自动拉起"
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
                  <label className="switch" title="关闭后，进程退出不再被拉起（维护模式）">
                    <input type="checkbox" checked={selected.auto_restart} onChange={(e) => void run(api.setAuto(selected.id, e.target.checked))} />
                    <span>自动重启</span>
                  </label>
                </div>
                </div>
                <div className="stat-strip">
                  <Stat label="运行时长" value={selected.pid != null ? fmtUptime(selected.uptime_secs) : '—'} />
                  <Stat label="常驻内存" value={selected.mem_bytes != null ? fmtBytes(selected.mem_bytes) : '—'} />
                  <Stat label="监听端口" value={selected.port != null ? String(selected.port) : '—'} />
                  <Stat label="进程 PID" value={selected.pid != null ? String(selected.pid) : '—'} />
                </div>
                {selected.last_exit && (
                  <div className="exit-info">
                    上次退出：<b>{exitKindLabel(selected.last_exit.kind)}</b>，退出码 {selected.last_exit.code ?? '—'}，运行 {fmtUptime(selected.last_exit.uptime_secs)}
                    {selected.failures > 0 && <> · 连续失败 {selected.failures} 次</>}
                    {selected.last_exit.diag_file && <span className="path">诊断：{selected.last_exit.diag_file}</span>}
                  </div>
                )}
              </section>

              <nav className="tabs">
                {(
                  [
                    ['terminal', '终端'],
                    ['config', '配置'],
                    ['backup', '备份'],
                  ] as [Tab, string][]
                ).map(([k, label]) => (
                  <button key={k} className={`tab ${tab === k ? 'active' : ''}`} onClick={() => setTab(k)}>
                    {label}
                  </button>
                ))}
              </nav>

              {tab === 'terminal' && (
                <section className="console">
                  <TerminalView serviceId={selected.id} kind={selected.kind} running={selected.pid != null} onNotice={toast} />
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

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="stat">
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
    default:
      return kind;
  }
}