import { useCallback, useEffect, useState } from 'react';
import { api, ServiceStatus, TunnelConfig, TunnelStatus, TunnelsData } from './api';

type Ask = (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
type Props = { onNotice: (msg: string) => void; ask: Ask };

const EMPTY: TunnelConfig = {
  id: '',
  name: '',
  provider: '',
  region: '国内',
  enabled: true,
  service: 'mc',
  target_port: 0,
  local_port: 25571,
  remote_host: '',
  remote_port: 0,
  exe: '',
  args: '',
  workdir: '',
  bandwidth_kbps: 0,
  quota_gb: 0,
  max_conns: 0,
  weight: 100,
  srv: true,
  note: '',
};

type Provider = { name: string; url: string; tag: string; desc: string };
const CATALOG: { group: string; items: Provider[] }[] = [
  {
    group: '国内线路',
    items: [
      { name: '樱花穿透 SakuraFrp', url: 'https://www.natfrp.com/', tag: '国内 · 流量套餐', desc: '国内节点多、延迟低；本机已在用。可再开一条隧道分给第二个洞，注意自己的流量与带宽套餐。' },
      { name: 'OpenFrp', url: 'https://www.openfrp.net/', tag: '免费节点 / 付费', desc: '社区运营，有免费国内节点和付费套餐，使用标准 frpc 配置。' },
      { name: 'ChmlFrp', url: 'https://www.chmlfrp.cn/', tag: '免费 / 低价', desc: '国内社区穿透，免费与低价节点都有，frpc 接入。' },
      { name: 'NATAPP', url: 'https://natapp.cn/', tag: '免费 / 付费', desc: '国内老牌内网穿透，免费隧道有带宽和连接数限制（以官网为准）。' },
      { name: 'cpolar', url: 'https://www.cpolar.com/', tag: '免费 / 付费', desc: '国内外节点都有，免费额度有限（以官网为准）。' },
      { name: '花生壳', url: 'https://hsk.oray.com/', tag: '商用付费', desc: '商用内网穿透，稳定但免费额度很少，适合当长期备用洞。' },
    ],
  },
  {
    group: '海外线路（给海外玩家 / 国内低谷备用）',
    items: [
      { name: 'playit.gg', url: 'https://playit.gg/', tag: '游戏专用 · 免费隧道', desc: '面向 MC 等游戏的穿透服务，提供免费隧道，海外节点；具体带宽/限额以官网为准。' },
      { name: 'ngrok', url: 'https://ngrok.com/', tag: '海外 · 免费额度', desc: '海外老牌，TCP 隧道；免费额度有限，适合临时测试。' },
    ],
  },
  {
    group: '组网备选（不开公网端口）',
    items: [
      { name: 'Tailscale', url: 'https://tailscale.com/', tag: '虚拟局域网', desc: '个人免费套餐，把朋友拉进同一个虚拟局域网后直连你的游戏端口，不占穿透流量（每人需装客户端）。' },
      { name: 'ZeroTier', url: 'https://www.zerotier.com/', tag: '虚拟局域网', desc: '同类组网，可自建中转节点。' },
    ],
  },
];

const STATE_LABEL: Record<string, string> = {
  up: '隧道在线',
  down: '远端不可用',
  starting: '等待就绪',
  degraded: '代理未就绪',
  stopped: '未启用',
};

function StateBadge({ s }: { s: TunnelStatus }) {
  const cls = s.state === 'up' ? 'ok' : s.state === 'down' ? 'bad' : s.state === 'stopped' ? 'warn' : 'warn';
  return <span className={`badge ${cls}`}>{STATE_LABEL[s.state] ?? s.state}</span>;
}

function num(v: string): number {
  const n = parseFloat(v.replace(/[^0-9.\-]/g, ''));
  return Number.isFinite(n) ? n : 0;
}

function fmtQuota(gb: number): string {
  if (gb <= 0) return '';
  return gb >= 1 ? `${gb} GB` : `${Math.round(gb * 1024)} MB`;
}

export default function TunnelsCard({ onNotice, ask }: Props) {
  const [data, setData] = useState<TunnelsData | null>(null);
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [editing, setEditing] = useState<TunnelConfig | null>(null);
  const [isNew, setIsNew] = useState(false);
  const [saving, setSaving] = useState(false);
  const [busyId, setBusyId] = useState('');
  const [srvBusy, setSrvBusy] = useState(false);

  const load = useCallback(async () => {
    const r = await api.tunnelsStatus();
    if (r.ok && r.data) setData(r.data as TunnelsData);
  }, []);

  useEffect(() => {
    void load();
    void api.status().then((r) => {
      if (r.ok && Array.isArray(r.data)) setServices((r.data as ServiceStatus[]).filter((s) => s.kind === 'mc-java'));
    });
    const t = window.setInterval(() => void load(), 4000);
    return () => window.clearInterval(t);
  }, [load]);

  const tunnels = data?.tunnels ?? [];

  const startNew = (preset?: Partial<TunnelConfig>) => {
    const used = new Set(tunnels.map((t) => t.local_port));
    let p = 25571;
    while (used.has(p)) p += 1;
    const firstSvc = services[0]?.id ?? 'mc';
    setIsNew(true);
    setEditing({ ...EMPTY, service: firstSvc, local_port: p, ...preset });
  };

  const startEdit = (t: TunnelStatus) => {
    setIsNew(false);
    const { state: _s, proc_ok: _a, proc_pid: _b, proc_restarts: _c, proxy_ok: _d, proxy_error: _e, remote_ok: _f, latency_ms: _g, probe_at: _h, probe_error: _i, mc_version: _j, players_online: _k, players_max: _l, conns: _m, total_conns: _n, rej_quota: _o, rej_limit: _p, up_bytes: _q, down_bytes: _r, month_key: _t, month_up: _u, month_down: _v, month_total: _w, month_total_label: _x, quota_bytes: _y, quota_used_ratio: _z, last_error: _aa, ...cfg } = t;
    const base: TunnelConfig = {
      id: cfg.id,
      name: cfg.name,
      provider: cfg.provider,
      region: cfg.region,
      enabled: cfg.enabled,
      service: cfg.service,
      target_port: t.target_port,
      local_port: cfg.local_port,
      remote_host: cfg.remote_host,
      remote_port: cfg.remote_port,
      exe: cfg.exe,
      args: cfg.args,
      workdir: cfg.workdir,
      bandwidth_kbps: cfg.bandwidth_kbps,
      quota_gb: cfg.quota_gb,
      max_conns: cfg.max_conns,
      weight: cfg.weight,
      srv: cfg.srv ?? true,
      note: cfg.note,
    };
    setEditing(base);
  };

  const setSrvAuto = async (enabled: boolean) => {
    setSrvBusy(true);
    const r = await api.srvAutoSet(enabled);
    setSrvBusy(false);
    if (r.ok) {
      onNotice(enabled ? '已开启多洞 SRV 自动调度：几秒内把在线隧道写入域名 SRV 记录' : '已关闭多洞 SRV 自动调度（域名上现有 SRV 记录不会被删除）');
      void load();
      if (enabled) window.setTimeout(() => void load(), 2500);
    } else {
      onNotice(r.error ?? '切换失败');
    }
  };

  const srvSyncNow = async () => {
    setSrvBusy(true);
    const r = await api.srvAutoSync();
    setSrvBusy(false);
    if (r.ok) {
      const d = r.data as { message?: string };
      onNotice(d?.message ? `SRV 同步完成：${d.message}` : 'SRV 同步完成');
      void load();
    } else {
      onNotice(r.error ?? 'SRV 同步失败');
    }
  };

  const save = async () => {
    if (!editing) return;
    if (!editing.name.trim()) {
      onNotice('请填写隧道名称');
      return;
    }
    if (!editing.remote_host.trim() || !editing.remote_port) {
      onNotice('请填写远端主机和远端端口（供应商分配给你的节点域名/IP 和端口）');
      return;
    }
    setSaving(true);
    const r = await api.tunnelSave({ ...editing, name: editing.name.trim(), provider: editing.provider.trim(), remote_host: editing.remote_host.trim(), exe: editing.exe.trim(), args: editing.args.trim(), workdir: editing.workdir.trim() });
    setSaving(false);
    if (r.ok) {
      onNotice(isNew ? '隧道已添加，vined 会在几秒内启动并开始探测' : '隧道已保存，配置已重新加载');
      setEditing(null);
      void load();
    } else {
      onNotice(r.error ?? '保存失败');
    }
  };

  const toggle = async (t: TunnelStatus) => {
    setBusyId(t.id);
    const r = await api.tunnelToggle(t.id, !t.enabled);
    setBusyId('');
    if (r.ok) {
      onNotice(t.enabled ? `已停用隧道「${t.name}」` : `已启用隧道「${t.name}」`);
      void load();
    } else {
      onNotice(r.error ?? '切换失败');
    }
  };

  const remove = (t: TunnelStatus) => {
    ask({
      title: `删除隧道「${t.name}」？`,
      body: '只删除 VineNode 里的这条隧道配置，不会动供应商那边的隧道，也不会停止外部自己运行的 frpc。',
      confirmLabel: '删除',
      danger: true,
      onConfirm: async () => {
        const r = await api.tunnelDelete(t.id);
        if (r.ok) {
          onNotice(`已删除隧道「${t.name}」`);
          void load();
        } else {
          onNotice(r.error ?? '删除失败');
        }
      },
    });
  };

  const editingService = services.find((s) => s.id === editing?.service);

  return (
    <section className="card">
      <h3>
        多洞穿透
        <span className="hint">同一个 MC 服务器可以同时被多条隧道转发；vined 逐洞托管客户端、统计流量、探测远端健康，一条洞坏了其它洞照常可用</span>
        <button className="btn small primary" onClick={() => startNew()}>
          ＋ 添加隧道
        </button>
      </h3>

      <div className="hint tunnel-tip">
        每条隧道用不同的「本机入口端口」（如 25571、25572…）。在供应商那边把隧道的本地目标填成 <span className="mono">127.0.0.1:入口端口</span>（樱花 / OpenFrp 等的 frpc 配置里就是 <span className="mono">localIP = 127.0.0.1</span>、<span className="mono">localPort = 入口端口</span>），vined 会把它转到 MC 的服务端口。玩家那边每条隧道各有一个「远端地址:端口」，谁连哪条可以手动分，后续版本会按负载自动分配。
      </div>

      {data?.srv &&
        (() => {
          const s = data.srv;
          const live = s.records ?? [];
          const desired = s.desired ?? [];
          return (
            <div className="srv-box">
              <div className="srv-head">
                <label className="chk srv-switch">
                  <input type="checkbox" checked={s.enabled} disabled={srvBusy} onChange={(e) => void setSrvAuto(e.target.checked)} />
                  <span>
                    <b>多洞接入域名</b>（自动维护 SRV 记录）
                  </span>
                </label>
                <span className="hint">
                  记录 <span className="mono">{s.name || '（未配置 srv_name）'}</span> · TTL {s.ttl}s · 在线的洞按权重自动写入，掉线 / 停用 / 配额用到 {Math.round(s.quota_cutoff * 100)}% 自动摘除
                </span>
                <button className="btn small" disabled={srvBusy || !s.enabled} onClick={() => void srvSyncNow()}>
                  立即同步
                </button>
              </div>
              {!s.enabled ? (
                <div className="hint">
                  未开启：域名上现有的 SRV 记录不会被改动。开启后 vined 会接管 <span className="mono">{s.name || '_minecraft._tcp.mc'}</span> 下的全部 SRV 记录（你自己在 Cloudflare 手动建的同名 SRV 会被移除），玩家只要连域名就能随机落到在线的洞。
                </div>
              ) : (
                <>
                  <div className="hint">
                    {s.last_ok_at ? `上次同步 ${new Date(s.last_ok_at * 1000).toLocaleTimeString('zh-CN', { hour12: false })} · ` : ''}
                    {s.error ? <span className="bad-text">{s.error}</span> : s.last_ok ? <span className="ok-text">{s.message || '已同步'}</span> : '等待首次同步…'}
                  </div>
                  {desired.length > 0 && (
                    <div className="srv-desired">
                      <span className="hint">当前参与调度的洞：</span>
                      {desired.map((d) => (
                        <span className="chip" key={`${d.target}:${d.port}`}>
                          {d.tunnel} → {d.target}:{d.port} · 权重 {d.weight}
                        </span>
                      ))}
                    </div>
                  )}
                  {live.length > 0 && (
                    <div className="srv-records">
                      <span className="hint">域名上现有 {live.length} 条：</span>
                      {live.map((r) => (
                        <span className="chip mono" key={r.id}>
                          {r.target}:{r.port} · 优先级 {r.priority ?? 0} · 权重 {r.weight ?? 0} · TTL {r.ttl ?? 0}s
                        </span>
                      ))}
                    </div>
                  )}
                </>
              )}
            </div>
          );
        })()}

      {tunnels.length === 0 ? (
        <div className="empty">还没有配置隧道。点右上角「＋ 添加隧道」，下面也有推荐的穿透服务可以先注册。</div>
      ) : (
        <table className="tbl tunnel-tbl">
          <thead>
            <tr>
              <th>隧道</th>
              <th>转发路径</th>
              <th>状态</th>
              <th>连接</th>
              <th>本月流量</th>
              <th style={{ width: 170 }}>操作</th>
            </tr>
          </thead>
          <tbody>
            {tunnels.map((t) => {
              const quota = t.quota_gb > 0 ? t.quota_gb * 1024 ** 3 : 0;
              const ratio = quota > 0 ? Math.min(1, t.month_total / quota) : 0;
              return (
                <tr key={t.id}>
                  <td>
                    <div className="tname">
                      <b>{t.name}</b>
                      {t.provider && <span className="chip">{t.provider}</span>}
                      {t.region && <span className="chip">{t.region}</span>}
                      {t.bandwidth_kbps > 0 && <span className="chip">{t.bandwidth_kbps} kbps 上限</span>}
                      {t.max_conns > 0 && <span className="chip">最多 {t.max_conns} 人</span>}
                      {t.srv ? <span className="chip">SRV 权重 {t.weight}</span> : <span className="chip">不参与 SRV</span>}
                    </div>
                    {t.note && <div className="hint">{t.note}</div>}
                  </td>
                  <td className="mono tpath">
                    <div>
                      {t.remote_host}:{t.remote_port}
                    </div>
                    <div className="hint">
                      127.0.0.1:{t.local_port} → {t.service}:{t.target_port || '?'}
                    </div>
                  </td>
                  <td>
                    <div>
                      <StateBadge s={t} />
                    </div>
                    <div className="hint">
                      {t.state !== 'stopped' && t.remote_ok && t.latency_ms != null ? `${t.latency_ms} ms · ` : ''}
                      {t.probe_at ? `探测 ${new Date(t.probe_at * 1000).toLocaleTimeString('zh-CN', { hour12: false })}` : ''}
                      {t.mc_version ? ` · ${t.mc_version}` : ''}
                      {t.players_online != null ? ` · ${t.players_online}/${t.players_max ?? '?'} 人` : ''}
                    </div>
                    {t.last_error && <div className="hint bad-text">{t.last_error}</div>}
                    {t.probe_error && t.enabled && !t.remote_ok && <div className="hint bad-text">{t.probe_error}</div>}
                    {t.proxy_error && t.enabled && <div className="hint bad-text">{t.proxy_error}</div>}
                  </td>
                  <td>
                    <div>
                      <b>{t.conns}</b> 当前
                    </div>
                    <div className="hint">累计 {t.total_conns}</div>
                  </td>
                  <td>
                    <div>
                      <b>{t.month_total_label || '0 B'}</b>
                      {t.quota_gb > 0 && <span className="hint"> / {fmtQuota(t.quota_gb)}</span>}
                    </div>
                    {quota > 0 && (
                      <div className="quota-bar" title={`已用 ${(ratio * 100).toFixed(1)}%`}>
                        <div className={`quota-fill ${ratio > 0.8 ? 'danger' : ratio > 0.6 ? 'warn' : ''}`} style={{ width: `${Math.max(2, ratio * 100)}%` }} />
                      </div>
                    )}
                    {(t.rej_quota > 0 || t.rej_limit > 0) && (
                      <div className="hint warn-text">
                        {t.rej_quota > 0 ? `超额拒绝 ${t.rej_quota} 次` : ''}
                        {t.rej_quota > 0 && t.rej_limit > 0 ? ' · ' : ''}
                        {t.rej_limit > 0 ? `满员拒绝 ${t.rej_limit} 次` : ''}
                      </div>
                    )}
                  </td>
                  <td>
                    <div className="tunnel-actions">
                      <button className="btn small" disabled={busyId === t.id} onClick={() => void toggle(t)}>
                        {t.enabled ? '停用' : '启用'}
                      </button>
                      <button className="btn small" onClick={() => startEdit(t)}>
                        编辑
                      </button>
                      <button className="btn small danger" onClick={() => remove(t)}>
                        删除
                      </button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}

      {editing && (
        <div className="tunnel-form">
          <h4>{isNew ? '添加隧道' : `编辑隧道「${editing.name || editing.id}」`}</h4>
          <div className="form-grid">
            <div className="field">
              <label>隧道名称</label>
              <input className="txt" type="text" placeholder="例如 樱花 A / OpenFrp 国内" value={editing.name} onChange={(e) => setEditing({ ...editing, name: e.target.value })} />
            </div>
            <div className="field">
              <label>供应商</label>
              <input className="txt" type="text" placeholder="樱花穿透 / OpenFrp / playit.gg …" value={editing.provider} onChange={(e) => setEditing({ ...editing, provider: e.target.value })} />
            </div>
            <div className="field">
              <label>地域</label>
              <select className="txt" value={editing.region} onChange={(e) => setEditing({ ...editing, region: e.target.value })}>
                <option value="国内">国内</option>
                <option value="海外">海外</option>
                <option value="其他">其他</option>
              </select>
            </div>
            <div className="field">
              <label>目标 MC 服务</label>
              <select className="txt" value={editing.service} onChange={(e) => setEditing({ ...editing, service: e.target.value })}>
                {services.length === 0 && <option value={editing.service}>{editing.service}</option>}
                {services.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}（{s.id}，端口 {s.port ?? '未配置'}）
                  </option>
                ))}
              </select>
              <span className="hint">转发到该服务的端口{editingService ? `：${editingService.port ?? '未配置'}` : ''}</span>
            </div>
            <div className="field">
              <label>本机入口端口</label>
              <input className="txt" type="number" min={1024} max={65535} value={editing.local_port} onChange={(e) => setEditing({ ...editing, local_port: Math.max(0, Math.min(65535, parseInt(e.target.value, 10) || 0)) })} />
              <span className="hint">vined 监听它并转到 MC。供应商的隧道配置里 localIP 填 127.0.0.1、localPort 填这个端口</span>
            </div>
            <div className="field">
              <label>远端主机</label>
              <input className="txt" type="text" placeholder="供应商给的节点域名或 IP" value={editing.remote_host} onChange={(e) => setEditing({ ...editing, remote_host: e.target.value })} spellCheck={false} />
            </div>
            <div className="field">
              <label>远端端口</label>
              <input className="txt" type="number" min={1} max={65535} placeholder="供应商分配的对外端口" value={editing.remote_port} onChange={(e) => setEditing({ ...editing, remote_port: Math.max(0, Math.min(65535, parseInt(e.target.value, 10) || 0)) })} />
              <span className="hint">玩家填的「远端主机:远端端口」；vined 探测健康也连它</span>
            </div>
            <div className="field span-2">
              <label>隧道客户端程序（可选）</label>
              <input className="txt" type="text" placeholder="例如 C:\VineTurtleStudio\Tools\frpc\frpc.exe" value={editing.exe} onChange={(e) => setEditing({ ...editing, exe: e.target.value })} spellCheck={false} />
              <span className="hint">填了就让 vined 负责启动、监控并自动重启这个客户端；留空则客户端由你/供应商启动器管理，vined 只做代理、计数与探测</span>
            </div>
            <div className="field span-2">
              <label>启动参数</label>
              <input className="txt mono" type="text" placeholder='-c "C:\VineTurtleStudio\Tools\frpc\sakura-a.toml"' value={editing.args} onChange={(e) => setEditing({ ...editing, args: e.target.value })} spellCheck={false} />
              <span className="hint">带空格的路径用英文双引号括起来；输出写到 data\logs\tunnel-&lt;隧道ID&gt;.log</span>
            </div>
            <div className="field">
              <label>工作目录（可选）</label>
              <input className="txt" type="text" placeholder="客户端配置文件相对路径时的起始目录" value={editing.workdir} onChange={(e) => setEditing({ ...editing, workdir: e.target.value })} spellCheck={false} />
            </div>
            <div className="field">
              <label>带宽上限（kbps，0 = 不限）</label>
              <input className="txt" type="number" min={0} value={editing.bandwidth_kbps} onChange={(e) => setEditing({ ...editing, bandwidth_kbps: Math.max(0, parseInt(e.target.value, 10) || 0) })} />
              <span className="hint">上下行各自限速，给带宽小的免费洞兜底，避免被一个人占满</span>
            </div>
            <div className="field">
              <label>月流量配额（GB，0 = 不限；支持小数）</label>
              <input className="txt" type="number" min={0} step={0.1} value={editing.quota_gb} onChange={(e) => setEditing({ ...editing, quota_gb: Math.max(0, num(e.target.value)) })} />
              <span className="hint">按「上行 + 下行」估算，自然月自动清零；用满后这条洞拒绝新连接（在线玩家不掉）</span>
            </div>
            <div className="field">
              <label>最大同时连接（0 = 不限）</label>
              <input className="txt" type="number" min={0} value={editing.max_conns} onChange={(e) => setEditing({ ...editing, max_conns: Math.max(0, parseInt(e.target.value, 10) || 0) })} />
            </div>
            <div className="field">
              <label>调度权重（SRV weight，1–1000）</label>
              <input className="txt" type="number" min={1} max={1000} value={editing.weight} onChange={(e) => setEditing({ ...editing, weight: Math.max(1, parseInt(e.target.value, 10) || 100) })} />
              <span className="hint">数字越大，解析域名的玩家被分到这条洞的概率越高（例如主力洞 2、备用洞 1）</span>
            </div>
            <div className="field">
              <label>参与 SRV 调度</label>
              <label className="chk">
                <input type="checkbox" checked={editing.srv} onChange={(e) => setEditing({ ...editing, srv: e.target.checked })} />
                <span>{editing.srv ? '在线时自动写入域名 SRV 记录' : '不写入 SRV（只能手动填远端地址连接）'}</span>
              </label>
            </div>
            <div className="field span-2">
              <label>备注</label>
              <input className="txt" type="text" placeholder="例如 国内主用 / 海外给橙云玩家 / 不限流量小带宽" value={editing.note} onChange={(e) => setEditing({ ...editing, note: e.target.value })} />
            </div>
            <div className="field">
              <label>立即启用</label>
              <label className="chk">
                <input type="checkbox" checked={editing.enabled} onChange={(e) => setEditing({ ...editing, enabled: e.target.checked })} />
                <span>{editing.enabled ? '保存后立即启动并开始探测' : '只保存，不启动'}</span>
              </label>
            </div>
          </div>
          <div className="card-foot">
            <button className="btn" onClick={() => setEditing(null)}>
              取消
            </button>
            <button className="btn primary" disabled={saving} onClick={() => void save()}>
              {saving ? '保存中…' : isNew ? '添加隧道' : '保存修改'}
            </button>
          </div>
        </div>
      )}

      <details className="tunnel-catalog">
        <summary>推荐穿透服务（免费 / 付费 · 点击直达官网，额度与限速以各家官网为准）</summary>
        {CATALOG.map((g) => (
          <div className="cat-group" key={g.group}>
            <div className="cat-title">{g.group}</div>
            <div className="cat-items">
              {g.items.map((p) => (
                <div className="cat-item" key={p.name}>
                  <div className="cat-head">
                    <a href={p.url} target="_blank" rel="noreferrer">
                      {p.name}
                    </a>
                    <span className="chip">{p.tag}</span>
                    <button
                      className="link-btn"
                      onClick={() => startNew({ provider: p.name.split(' ')[0], name: `${p.name.split(' ')[0]} 隧道`, region: /海外|ngrok|playit|Tailscale|ZeroTier/.test(g.group + p.name) ? '海外' : '国内' })}
                    >
                      用此服务新建
                    </button>
                  </div>
                  <div className="hint">{p.desc}</div>
                </div>
              ))}
            </div>
          </div>
        ))}
        <div className="hint cat-foot">
          供应商的隧道客户端大多是标准 frpc：把它的配置里 localIP / localPort 改成本页「本机入口端口」，vined 就能托管它。Tailscale / ZeroTier 属于组网，不经过本页的转发链路（玩家直连你的 25565）。
        </div>
      </details>
    </section>
  );
}