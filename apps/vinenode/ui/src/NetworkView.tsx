import { ReactNode, useCallback, useEffect, useMemo, useState } from 'react';
import { api, DnsRecord, NetworkConfig, NetworkStatus } from './api';
import TunnelsCard from './TunnelsCard';

type Ask = (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
type Props = { onNotice: (msg: string) => void; ask: Ask };

const EMPTY_DRAFT: NetworkConfig = {
  domain: '',
  zone_id: '',
  api_token: '',
  mc_host: '',
  srv_name: '',
  srv_target: '',
  srv_port: 19029,
  tunnel_id: 0,
  local_port: 25565,
  ddns_record: '',
  ddns_auto: false,
  ddns_interval_mins: 10,
};

function Badge({ ok, warn, children }: { ok: boolean; warn?: boolean; children: ReactNode }) {
  return <span className={`badge ${ok ? 'ok' : warn ? 'warn' : 'bad'}`}>{children}</span>;
}

export default function NetworkView({ onNotice, ask }: Props) {
  const [status, setStatus] = useState<NetworkStatus | null>(null);
  const [statusError, setStatusError] = useState('');
  const [loading, setLoading] = useState(false);
  const [lastAt, setLastAt] = useState('');
  const [copied, setCopied] = useState(false);

  const [cfg, setCfg] = useState<NetworkConfig | null>(null);
  const [draft, setDraft] = useState<NetworkConfig>(EMPTY_DRAFT);
  const [showToken, setShowToken] = useState(false);
  const [saving, setSaving] = useState(false);
  const [ddnsBusy, setDdnsBusy] = useState(false);
  const [dnsBusy, setDnsBusy] = useState(false);
  const [recFilter, setRecFilter] = useState('');

  const refresh = useCallback(async () => {
    setLoading(true);
    const r = await api.networkStatus();
    setLoading(false);
    if (r.ok && r.data) {
      setStatus(r.data as NetworkStatus);
      setStatusError('');
      setLastAt(new Date().toLocaleTimeString('zh-CN', { hour12: false }));
    } else {
      setStatusError(r.error ?? '读取网络状态失败');
    }
  }, []);

  const loadConfig = useCallback(async () => {
    const r = await api.networkConfig();
    if (r.ok && r.data) {
      const c = r.data as NetworkConfig;
      setCfg(c);
      setDraft(c);
    }
  }, []);

  useEffect(() => {
    void loadConfig();
    void refresh();
  }, [loadConfig, refresh]);

  const dirtyFields = useMemo(() => {
    if (!cfg) return [] as (keyof NetworkConfig)[];
    return (Object.keys(draft) as (keyof NetworkConfig)[]).filter((k) => draft[k] !== cfg[k]);
  }, [cfg, draft]);

  const saveConfig = async () => {
    if (!cfg) return;
    const patch: Record<string, unknown> = {};
    for (const k of dirtyFields) patch[k] = draft[k];
    if (Object.keys(patch).length === 0) return;
    setSaving(true);
    const r = await api.setNetworkConfig(patch);
    setSaving(false);
    if (!r.ok) {
      onNotice(r.error ?? '保存失败');
      return;
    }
    onNotice('网络设置已保存，正在重新检查状态…');
    if (r.data) {
      setCfg(r.data as NetworkConfig);
      setDraft(r.data as NetworkConfig);
    }
    void refresh();
  };

  const runDdns = async () => {
    setDdnsBusy(true);
    const r = await api.ddnsSync();
    setDdnsBusy(false);
    if (!r.ok) {
      onNotice(r.error ?? '同步失败');
      return;
    }
    onNotice(r.data?.message ?? '已同步');
    void refresh();
  };

  const runApplyDns = async () => {
    setDnsBusy(true);
    const r = await api.networkApplyDns();
    setDnsBusy(false);
    if (!r.ok) {
      onNotice(r.error ?? '写入 SRV 记录失败');
      return;
    }
    onNotice(r.data?.message ?? 'SRV 记录已处理');
    void refresh();
  };

  const copyAddress = async () => {
    const addr = status?.connect.address ?? '';
    if (!addr) return;
    try {
      await navigator.clipboard.writeText(addr);
    } catch {
      const ta = document.createElement('textarea');
      ta.value = addr;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  };

  const records: DnsRecord[] = status?.cloudflare.ok ? status.cloudflare.records : [];
  const shownRecords = records.filter((r) => {
    const q = recFilter.trim().toLowerCase();
    if (!q) return true;
    return `${r.name} ${r.type} ${r.content} ${r.target ?? ''}`.toLowerCase().includes(q);
  });

  const cf = status?.cloudflare;
  const srv = cf && cf.ok ? cf.srv : null;
  const sakura = status?.sakura;
  const ddns = status?.ddns;

  return (
    <div className="page network-page">
      {statusError && <div className="warn-box">读取网络状态失败：{statusError}</div>}

      {/* ---- connect card ---- */}
      <section className="card">
        <h3>
          玩家连接地址
          <span className="hint">Minecraft 多人游戏 → 添加服务器，只填域名，端口留空</span>
          <button className="btn small" onClick={() => void refresh()} disabled={loading}>
            {loading ? '检查中…' : '刷新状态'}
          </button>
          {lastAt && <span className="hint">上次检查 {lastAt}</span>}
        </h3>
        {status ? (
          <>
            <div className="connect-row">
              <span className="connect-addr mono">{status.connect.address}</span>
              <button className="btn" onClick={() => void copyAddress()}>
                {copied ? '已复制' : '复制地址'}
              </button>
            </div>
            <div className="hint">{status.connect.hint}</div>
            {ddns && ddns.record_ip == null && srv?.match === true && (
              <div className="hint">
                当前靠 SRV 指向樱花隧道，不需要 A 记录即可进服；如果之后想走直连（樱花隧道不通时），再点下方 DDNS 的「新建 A 记录指向公网 IP」，朋友用 <span className="mono">{status.mc_host}:{draft.local_port}</span> 也能进。
              </div>
            )}
            {status.connect.srv && (
              <div className="srv-line">
                SRV 记录 <span className="mono">{status.connect.srv.name}</span> → <span className="mono">{status.connect.srv.target}:{status.connect.srv.port}</span>
              </div>
            )}
          </>
        ) : (
          <div className="empty">{loading ? '正在检查网络状态…' : '暂无数据'}</div>
        )}
      </section>

      {status && (
        <section className="card">
          <h3>
            链路状态
            <span className="hint">按玩家进服的实际路径依次检查：DNS → 樱花隧道 → 本地端口</span>
          </h3>
          <div className="status-grid">
            {/* Cloudflare */}
            <div className="status-item">
              <div className="status-head">
                <span className="status-name">Cloudflare 域名</span>
                {cf?.ok ? <Badge ok>正常</Badge> : <Badge ok={false}>异常</Badge>}
              </div>
              {cf?.ok ? (
                <div className="status-body">
                  <div>
                    <b>{cf.zone.name}</b> · {cf.zone.status} · {cf.zone.plan}
                  </div>
                  <div className="hint">共 {cf.records.length} 条 DNS 记录</div>
                </div>
              ) : (
                <div className="status-body bad-text">{cf?.error ?? '未获取到状态'}</div>
              )}
            </div>

            {/* SRV */}
            <div className="status-item">
              <div className="status-head">
                <span className="status-name">SRV 记录</span>
                {srv?.match === true && <Badge ok>一致</Badge>}
                {srv?.match === false && <Badge ok={false}>不一致</Badge>}
                {srv?.match == null && <Badge ok={false} warn>缺少记录</Badge>}
              </div>
              {srv && (
                <div className="status-body">
                  {srv.record ? (
                    <div className="mono">
                      {srv.record.name} → {srv.record.target}:{srv.record.port}（优先级 {srv.record.priority ?? 0}，权重 {srv.record.weight ?? 0}）
                    </div>
                  ) : (
                    <div>没有任何 SRV 记录指向 {srv.name}</div>
                  )}
                  <div className="hint">
                    期望：{srv.expected.target}:{srv.expected.port}
                    {srv.match === false ? '（与当前记录不同，点下面的按钮可一键改成设置里的参数）' : ''}
                  </div>
                </div>
              )}
              {cf?.ok && srv && (
                <div className="status-actions">
                  <button
                    className={`btn small ${srv.match === true ? '' : 'primary'}`}
                    disabled={dnsBusy || srv.match === true || dirtyFields.some((k) => ['domain', 'srv_name', 'srv_target', 'srv_port', 'zone_id', 'api_token'].includes(k))}
                    title={
                      dirtyFields.some((k) => ['domain', 'srv_name', 'srv_target', 'srv_port', 'zone_id', 'api_token'].includes(k))
                        ? '下方网络设置里有未保存的修改，请先保存设置再写入'
                        : srv.match === true
                          ? 'SRV 记录已经和设置一致'
                          : '在 Cloudflare 里新建或修正 SRV 记录，指向设置里的目标与端口'
                    }
                    onClick={() => void runApplyDns()}
                  >
                    {dnsBusy ? '写入中…' : srv.match === true ? 'SRV 已一致' : srv.record ? '修正 SRV 记录' : '一键写入 SRV 记录'}
                  </button>
                </div>
              )}
            </div>

            {/* Sakura */}
            <div className="status-item">
              <div className="status-head">
                <span className="status-name">樱花穿透</span>
                {sakura?.tunnel_up ? <Badge ok>隧道在线</Badge> : <Badge ok={false}>隧道未连通</Badge>}
              </div>
              {sakura && (
                <div className="status-body">
                  <div className="kv">
                    <span>frpc 进程</span>
                    <b className={sakura.frpc_running ? 'ok-text' : 'bad-text'}>{sakura.frpc_running ? '运行中' : '未运行'}</b>
                  </div>
                  <div className="kv">
                    <span>SakuraFrpService</span>
                    <b className={sakura.service_running ? 'ok-text' : 'bad-text'}>{sakura.service_running ? '运行中' : '未运行'}</b>
                  </div>
                  <div className="kv">
                    <span>本地端口 {sakura.local_port}</span>
                    <b className={sakura.local_port_open ? 'ok-text' : 'bad-text'}>{sakura.local_port_open ? '已监听' : '无程序监听'}</b>
                  </div>
                  <div className="kv">
                    <span>远端节点 {sakura.target}</span>
                    <b className={sakura.target_reachable ? 'ok-text' : 'bad-text'}>{sakura.target_reachable ? '可连接' : '连接失败'}</b>
                  </div>
                  {!sakura.local_port_open && sakura.frpc_running && <div className="hint warn-text">隧道是通的，但本地 {sakura.local_port} 上没有服务：请先在「服务」里启动 Minecraft 服务器。</div>}
                  {!sakura.frpc_running && <div className="hint warn-text">frpc 没在运行：打开 SakuraFrp 启动器并启动隧道。</div>}
                </div>
              )}
            </div>

            {/* DDNS */}
            <div className="status-item">
              <div className="status-head">
                <span className="status-name">DDNS（A 记录）</span>
                {cfg?.ddns_auto && <Badge ok>自动同步 · 每 {cfg.ddns_interval_mins} 分钟</Badge>}
                {ddns && ddns.record_ip == null && <Badge ok={false} warn>未设置</Badge>}
                {ddns && ddns.record_ip != null && ddns.match && <Badge ok>一致</Badge>}
                {ddns && ddns.record_ip != null && !ddns.match && <Badge ok={false}>不一致</Badge>}
              </div>
              {ddns && (
                <div className="status-body">
                  <div className="kv">
                    <span>当前公网 IP</span>
                    <b className="mono">{ddns.public_ip ?? ddns.error ?? '获取失败'}</b>
                  </div>
                  <div className="kv">
                    <span>{ddns.record} 的 A 记录</span>
                    <b className="mono">{ddns.record_ip ?? '（没有）'}</b>
                  </div>
                  <div className="hint">
                    {ddns.record_ip == null
                      ? '目前只靠 SRV 指向樱花隧道，不需要 A 记录也能连；只有当隧道不可用、想直连家里公网 IP 时才需要新建。'
                      : ddns.match
                        ? 'A 记录与公网 IP 一致。'
                        : 'A 记录落后于当前公网 IP，可点击右侧按钮更新。'}
                  </div>
                </div>
              )}
              <div className="status-actions">
                <button className="btn small" disabled={ddnsBusy || !ddns?.public_ip} onClick={() => void runDdns()}>
                  {ddnsBusy ? '同步中…' : ddns?.record_ip == null ? '新建 A 记录指向公网 IP' : '同步公网 IP'}
                </button>
              </div>
            </div>

            {/* HTTP */}
            <div className="status-item">
              <div className="status-head">
                <span className="status-name">站点访问</span>
                {status.http.every((h) => h.ok) ? <Badge ok>可访问</Badge> : <Badge ok={false}>异常</Badge>}
              </div>
              <div className="status-body">
                {status.http.map((h) => (
                  <div className="kv" key={h.url}>
                    <span className="mono">{h.url}</span>
                    <b className={h.ok ? 'ok-text' : 'bad-text'}>{h.status != null ? `HTTP ${h.status}` : h.error ?? '无法访问'}</b>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </section>
      )}

      {/* ---- multi tunnel ---- */}
      <TunnelsCard onNotice={onNotice} ask={ask} />

      {/* ---- DNS records ---- */}
      {cf?.ok && (
        <section className="card">
          <h3>
            DNS 记录
            <span className="hint">{cf.zone.name} · NS：{cf.zone.nameservers.join(' / ')}</span>
            <input className="txt rec-filter" type="text" placeholder="筛选：名称 / 类型 / 内容" value={recFilter} onChange={(e) => setRecFilter(e.target.value)} />
          </h3>
          <table className="tbl">
            <thead>
              <tr>
                <th>类型</th>
                <th>名称</th>
                <th>内容</th>
                <th>代理</th>
                <th>TTL</th>
              </tr>
            </thead>
            <tbody>
              {shownRecords.map((r) => (
                <tr key={r.id}>
                  <td>
                    <span className={`rtype rtype-${r.type.toLowerCase()}`}>{r.type}</span>
                  </td>
                  <td className="mono">{r.name}</td>
                  <td className="mono rec-content">
                    {r.type === 'SRV' ? `${r.target}:${r.port}（优先级 ${r.priority ?? 0} / 权重 ${r.weight ?? 0}）` : r.type === 'MX' ? `${r.content}（优先级 ${r.priority ?? 0}）` : r.content}
                  </td>
                  <td>{r.proxied ? '已代理' : '仅 DNS'}</td>
                  <td>{r.ttl === 1 ? '自动' : `${r.ttl}s`}</td>
                </tr>
              ))}
              {shownRecords.length === 0 && (
                <tr>
                  <td colSpan={5} className="hint">
                    没有匹配的记录
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </section>
      )}

      {/* ---- settings ---- */}
      <section className="card">
        <h3>
          网络设置
          <span className="hint">{status?.config_file}</span>
        </h3>
        <div className="form-grid">
          <div className="field">
            <label>主域名（Cloudflare Zone）</label>
            <input className="txt" type="text" value={draft.domain} onChange={(e) => setDraft({ ...draft, domain: e.target.value })} />
          </div>
          <div className="field">
            <label>Zone ID</label>
            <input className="txt" type="text" value={draft.zone_id} onChange={(e) => setDraft({ ...draft, zone_id: e.target.value })} />
          </div>
          <div className="field span-2">
            <label>
              Cloudflare API Token（Zone DNS:Edit）
              <button className="link-btn" onClick={() => setShowToken((v) => !v)}>
                {showToken ? '隐藏' : '显示'}
              </button>
            </label>
            <input className="txt" type={showToken ? 'text' : 'password'} value={draft.api_token} autoComplete="off" onChange={(e) => setDraft({ ...draft, api_token: e.target.value })} />
            <span className="hint">只保存在本机 data\network.toml，不会写进日志或提交到代码仓库</span>
          </div>
          <div className="field">
            <label>玩家连接的域名</label>
            <input className="txt" type="text" value={draft.mc_host} onChange={(e) => setDraft({ ...draft, mc_host: e.target.value })} />
          </div>
          <div className="field">
            <label>SRV 记录名</label>
            <input className="txt" type="text" value={draft.srv_name} onChange={(e) => setDraft({ ...draft, srv_name: e.target.value })} />
            <span className="hint">标准写法 _minecraft._tcp.子域名；留空则要求玩家填写 域名:端口</span>
          </div>
          <div className="field">
            <label>SRV 目标主机</label>
            <input className="txt" type="text" value={draft.srv_target} onChange={(e) => setDraft({ ...draft, srv_target: e.target.value })} />
          </div>
          <div className="field">
            <label>SRV 目标端口</label>
            <input className="txt" type="text" inputMode="numeric" value={draft.srv_port} onChange={(e) => setDraft({ ...draft, srv_port: parseInt(e.target.value, 10) || 0 })} />
          </div>
          <div className="field">
            <label>Minecraft 本地端口</label>
            <input className="txt" type="text" inputMode="numeric" value={draft.local_port} onChange={(e) => setDraft({ ...draft, local_port: parseInt(e.target.value, 10) || 0 })} />
            <span className="hint">隧道要转发到的本机端口，应与服务器端口一致</span>
          </div>
          <div className="field">
            <label>樱花隧道 ID（仅展示）</label>
            <input className="txt" type="text" inputMode="numeric" value={draft.tunnel_id} onChange={(e) => setDraft({ ...draft, tunnel_id: parseInt(e.target.value, 10) || 0 })} />
          </div>
          <div className="field">
            <label>DDNS 记录名</label>
            <input className="txt" type="text" value={draft.ddns_record} onChange={(e) => setDraft({ ...draft, ddns_record: e.target.value })} />
            <span className="hint">同步 A 记录时使用的名字，默认与玩家连接的域名相同</span>
          </div>
          <div className="field">
            <label>DDNS 自动同步</label>
            <label className="chk">
              <input type="checkbox" checked={draft.ddns_auto} onChange={(e) => setDraft({ ...draft, ddns_auto: e.target.checked })} />
              <span>{draft.ddns_auto ? `开启，每 ${draft.ddns_interval_mins} 分钟检查一次` : '关闭（只能手动点同步）'}</span>
            </label>
            <span className="hint">守护后台定时比对公网 IP，只有 IP 变了才去改 Cloudflare 的 A 记录，并写入审计日志</span>
          </div>
          <div className="field">
            <label>自动同步间隔（分钟）</label>
            <input
              className="txt"
              type="text"
              inputMode="numeric"
              value={draft.ddns_interval_mins}
              onChange={(e) => {
                const n = parseInt(e.target.value.replace(/[^0-9]/g, ''), 10);
                setDraft({ ...draft, ddns_interval_mins: Number.isFinite(n) ? Math.min(1440, n) : 1 });
              }}
            />
            <span className="hint">1–1440 分钟，默认 10 分钟；宽带重拨换 IP 后最多这么久自动修正</span>
          </div>
        </div>
        <div className="card-foot">
          {dirtyFields.length > 0 && <span className="dirty">已修改 {dirtyFields.length} 项</span>}
          <button className="btn" disabled={dirtyFields.length === 0 || saving} onClick={() => cfg && setDraft(cfg)}>
            放弃
          </button>
          <button className="btn primary" disabled={dirtyFields.length === 0 || saving} onClick={() => void saveConfig()}>
            {saving ? '保存中…' : '保存设置'}
          </button>
        </div>
      </section>
    </div>
  );
}