import { useCallback, useEffect, useRef, useState } from 'react';
import { api, fmtUptime, ServiceStatus, STATUS_LABEL } from './api';
import TerminalView from './TerminalView';
import ConfigView from './ConfigView';
import BackupView from './BackupView';

type Tab = 'terminal' | 'config' | 'backup';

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
          <div className="sidebar-title">服务</div>
          {services.length === 0 && <div className="empty">没有已登记的服务。在 data\services\&lt;id&gt;\service.toml 放一份服务定义后重启 vined。</div>}
          {services.map((s) => (
            <button key={s.id} className={`svc-item ${s.id === selectedId ? 'active' : ''}`} onClick={() => setSelectedId(s.id)}>
              <span className={`dot st-${s.status}`} />
              <span className="svc-text">
                <span className="svc-name">{s.name}</span>
                <span className="svc-sub">
                  {STATUS_LABEL[s.status] ?? s.status}
                  {s.pid != null ? ` · PID ${s.pid}` : ''}
                </span>
              </span>
            </button>
          ))}
        </aside>

        <main className="main">
          {!selected && <div className="empty-main">选择左侧的服务查看终端与控制项。</div>}
          {selected && (
            <>
              <section className="svc-head">
                <div className="svc-title">
                  <h1>{selected.name}</h1>
                  <span className={`pill st-${selected.status}`}>{STATUS_LABEL[selected.status] ?? selected.status}</span>
                  <span className="meta">{selected.kind}</span>
                  <span className="meta">PID {selected.pid ?? '—'}</span>
                  <span className="meta">运行 {fmtUptime(selected.uptime_secs)}</span>
                  {selected.port != null && <span className="meta">端口 {selected.port}</span>}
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
                  <TerminalView serviceId={selected.id} running={selected.pid != null} onNotice={toast} />
                </section>
              )}
              {tab === 'config' && (
                <section className="page-wrap">
                  <ConfigView key={selected.id} service={selected} onNotice={toast} onChanged={() => void tick()} />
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