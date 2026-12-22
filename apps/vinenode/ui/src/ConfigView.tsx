import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, JavaInfo, PropEntry, PropsData, ServiceStatus, SettingsData } from './api';

type AskDialog = (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;

type Props = {
  service: ServiceStatus;
  onNotice: (msg: string) => void;
  onChanged: () => void;
  ask: AskDialog;
  onRemoved: () => void;
};

const POLICY_LABEL: Record<string, string> = {
  'on-failure': '异常退出时重启（推荐）',
  always: '总是重启',
  never: '不自动重启',
};

export default function ConfigView({ service, onNotice, onChanged, ask, onRemoved }: Props) {
  const [propsData, setPropsData] = useState<PropsData | null>(null);
  const [propsError, setPropsError] = useState('');
  const [draft, setDraft] = useState<Record<string, string>>({});
  const [settings, setSettings] = useState<SettingsData | null>(null);
  const [settingsError, setSettingsError] = useState('');
  const [cfgDraft, setCfgDraft] = useState<{ xms: string; xmx: string; policy: string; autostart: boolean; java: string } | null>(null);
  const [javas, setJavas] = useState<JavaInfo[]>([]);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    const [p, s] = await Promise.all([api.props(service.id), api.settings(service.id)]);
    if (p.ok && p.data) {
      setPropsData(p.data as PropsData);
      setPropsError('');
      const d: Record<string, string> = {};
      for (const e of p.data.entries as PropEntry[]) d[e.key] = e.value;
      setDraft(d);
    } else {
      setPropsData(null);
      setPropsError(p.error ?? '读取 server.properties 失败');
    }
    if (s.ok && s.data) {
      const sd = s.data as SettingsData;
      setSettings(sd);
      setCfgDraft({ xms: sd.xms ?? '', xmx: sd.xmx ?? '', policy: sd.policy, autostart: sd.autostart, java: sd.java ?? '' });
      setSettingsError('');
    } else {
      setSettings(null);
      setSettingsError(s.error ?? '读取服务设置失败');
    }
  }, [service.id]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    void (async () => {
      const r = await api.envProbe();
      if (r.ok && r.data) setJavas((r.data as { java?: JavaInfo[] }).java ?? []);
    })();
  }, [service.id]);

  const changes = useMemo(() => {
    const out: Record<string, string> = {};
    if (!propsData) return out;
    for (const e of propsData.entries) {
      if ((draft[e.key] ?? e.value) !== e.value) out[e.key] = draft[e.key] ?? e.value;
    }
    return out;
  }, [propsData, draft]);

  const settingsDirty = useMemo(() => {
    if (!settings || !cfgDraft) return false;
    return (
      cfgDraft.xms !== (settings.xms ?? '') ||
      cfgDraft.xmx !== (settings.xmx ?? '') ||
      cfgDraft.policy !== settings.policy ||
      cfgDraft.autostart !== settings.autostart ||
      cfgDraft.java !== (settings.java ?? '')
    );
  }, [settings, cfgDraft]);

  const saveProps = async () => {
    const keys = Object.keys(changes);
    if (keys.length === 0) return;
    setBusy(true);
    const res = await api.setProps(service.id, changes);
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '保存失败');
      return;
    }
    const backup = res.data?.backup ? `，原文件已备份为 ${res.data.backup}` : '';
    onNotice(`已保存 ${keys.length} 项${backup}。重启服务后生效。`);
    await load();
    // 服务在跑：直接问要不要现在重启，省得再切到顶部点重启
    if (service.status === 'running' || service.status === 'starting') {
      ask({
        title: '已保存，是否立即重启生效？',
        body: '端口、游戏模式、白名单开关等设置需要重启服务才会生效。当前有玩家在线时，重启会让他们暂时断线。',
        confirmLabel: '立即重启',
        onConfirm: async () => {
          const r = await api.restart(service.id);
          if (!r.ok) {
            onNotice(r.error ?? '重启失败');
          } else {
            onNotice('正在重启服务，稍候生效。');
            onChanged();
          }
        },
      });
    }
  };

  /** 保存修改并直接重启（不需要再确认一次） */
  const savePropsAndRestart = async () => {
    const keys = Object.keys(changes);
    if (keys.length === 0) return;
    setBusy(true);
    const res = await api.setProps(service.id, changes);
    if (!res.ok) {
      setBusy(false);
      onNotice(res.error ?? '保存失败');
      return;
    }
    const r = await api.restart(service.id);
    setBusy(false);
    if (!r.ok) {
      onNotice(r.error ?? '重启失败');
    } else {
      onNotice(`已保存 ${keys.length} 项并重启，稍候生效。`);
    }
    await load();
    onChanged();
  };

  const saveSettings = async () => {
    if (!cfgDraft || !settings) return;
    setBusy(true);
    const patch: { xms?: string; xmx?: string; policy?: string; autostart?: boolean; java?: string } = {};
    if (cfgDraft.xms !== (settings.xms ?? '')) patch.xms = cfgDraft.xms;
    if (cfgDraft.xmx !== (settings.xmx ?? '')) patch.xmx = cfgDraft.xmx;
    if (cfgDraft.policy !== settings.policy) patch.policy = cfgDraft.policy;
    if (cfgDraft.autostart !== settings.autostart) patch.autostart = cfgDraft.autostart;
    if (cfgDraft.java !== (settings.java ?? '')) patch.java = cfgDraft.java;
    const res = await api.setSettings(service.id, patch);
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '保存失败');
      return;
    }
    onNotice('服务设置已保存。内存参数在下次启动生效，重启策略立即生效。');
    await load();
    onChanged();
  };

  const groups: { name: string; entries: PropEntry[] }[] = [];
  if (propsData) {
    const order = [...propsData.groups, '其他'];
    for (const g of order) {
      const entries = propsData.entries.filter((e) => e.group === g);
      if (entries.length > 0) groups.push({ name: g, entries });
    }
  }

  const renderControl = (e: PropEntry) => {
    const val = draft[e.key] ?? e.value;
    const set = (v: string) => setDraft((d) => ({ ...d, [e.key]: v }));
    switch (e.kind.type) {
      case 'bool':
        return (
          <label className="chk">
            <input type="checkbox" checked={val === 'true'} onChange={(ev) => set(ev.target.checked ? 'true' : 'false')} />
            <span>{val === 'true' ? '开启' : '关闭'}</span>
          </label>
        );
      case 'enum':
        return (
          <select value={val} onChange={(ev) => set(ev.target.value)}>
            {e.kind.options.map((o) => (
              <option key={o} value={o}>
                {o}
              </option>
            ))}
          </select>
        );
      case 'int':
        return <input className="num" type="text" inputMode="numeric" value={val} onChange={(ev) => set(ev.target.value)} />;
      default:
        return <input className="txt" type="text" value={val} onChange={(ev) => set(ev.target.value)} />;
    }
  };

  return (
    <div className="page">
      <section className="card">
        <h3>运行设置（service.toml）</h3>
        {settings && cfgDraft ? (
          <div className="form-grid">
            {service.kind === 'mc-java' && (
              <>
                <div className="field">
                  <label>初始内存 Xms</label>
                  <input className="txt" type="text" value={cfgDraft.xms} placeholder="2G" onChange={(e) => setCfgDraft({ ...cfgDraft, xms: e.target.value })} />
                  <span className="hint">格式 512M / 2G</span>
                </div>
                <div className="field">
                  <label>最大内存 Xmx</label>
                  <input className="txt" type="text" value={cfgDraft.xmx} placeholder="6G" onChange={(e) => setCfgDraft({ ...cfgDraft, xmx: e.target.value })} />
                  <span className="hint">不能超过本机空闲内存，且 ≥ Xms</span>
                </div>
                <div className="field">
                  <label>Java 运行时</label>
                  <select value={cfgDraft.java} onChange={(e) => setCfgDraft({ ...cfgDraft, java: e.target.value })}>
                    <option value="">自动选择（推荐）</option>
                    {javas.map((j) => (
                      <option key={j.path} value={j.path}>
                        Java {j.major}（{j.version}）· {j.path}
                      </option>
                    ))}
                    {cfgDraft.java && !javas.some((j) => j.path === cfgDraft.java) && (
                      <option value={cfgDraft.java}>{cfgDraft.java}</option>
                    )}
                  </select>
                  <span className="hint">
                    {javas.length > 0 ? `本机探测到 ${javas.length} 个 Java；` : '还没探测到 Java；'}换 Java 后需重启服务生效
                  </span>
                </div>
              </>
            )}
            <div className="field">
              <label>退出后重启策略</label>
              <select value={cfgDraft.policy} onChange={(e) => setCfgDraft({ ...cfgDraft, policy: e.target.value })}>
                {Object.entries(POLICY_LABEL).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
              <span className="hint">连续失败 {settings.max_failures} 次后熔断；退避 {settings.backoff.join('/')} 秒</span>
            </div>
            <div className="field">
              <label>启动守护时自动启动</label>
              <label className="chk">
                <input type="checkbox" checked={cfgDraft.autostart} onChange={(e) => setCfgDraft({ ...cfgDraft, autostart: e.target.checked })} />
                <span>{cfgDraft.autostart ? '是' : '否'}</span>
              </label>
            </div>
            <div className="field">
              <label>工作目录</label>
              <span className="readonly mono">{settings.workdir}</span>
              <span className="hint">端口 {settings.port ?? '未配置'} · 就绪标记 {settings.startup_pattern ?? '无'}</span>
            </div>
          </div>
        ) : (
          <div className="empty">{settingsError || "读取服务设置失败"}</div>
        )}
        {cfgDraft && settings && (
          <div className="card-foot">
            {settingsDirty && <span className="dirty">有未保存的修改</span>}
            <button className="btn" disabled={!settingsDirty || busy} onClick={() => settings && setCfgDraft({ xms: settings.xms ?? '', xmx: settings.xmx ?? '', policy: settings.policy, autostart: settings.autostart, java: settings.java ?? '' })}>
              放弃
            </button>
            <button className="btn primary" disabled={!settingsDirty || busy} onClick={() => void saveSettings()}>
              保存运行设置
            </button>
          </div>
        )}
      </section>

      <section className="card">
        <h3>
          server.properties
          {propsData && <span className="hint path">{propsData.path}</span>}
        </h3>
        {propsError && <div className="warn-box">{propsError}</div>}
        {!propsData && !propsError && <div className="empty">加载中…</div>}
        {groups.map((g) => (
          <div key={g.name} className="prop-group">
            <div className="prop-group-title">{g.name}</div>
            {g.entries.map((e) => (
              <div key={e.key} className="prop-row">
                <div className="prop-meta">
                  <div className="prop-label">
                    {e.label}
                    {e.restart && <span className="tag">需重启</span>}
                    {(draft[e.key] ?? e.value) !== e.value && <span className="tag tag-dirty">已修改</span>}
                  </div>
                  <div className="prop-key">
                    <code>{e.key}</code>
                    {e.desc && <span className="prop-desc">{e.desc}</span>}
                  </div>
                </div>
                <div className="prop-ctrl">{renderControl(e)}</div>
              </div>
            ))}
          </div>
        ))}
        {propsData && (
          <div className="card-foot sticky">
            {Object.keys(changes).length > 0 && <span className="dirty">已修改 {Object.keys(changes).length} 项（保存前会自动备份原文件）</span>}
            <button
              className="btn"
              disabled={Object.keys(changes).length === 0 || busy}
              onClick={() => {
                const d: Record<string, string> = {};
                for (const e of propsData.entries) d[e.key] = e.value;
                setDraft(d);
              }}
            >
              放弃修改
            </button>
            {(service.status === 'running' || service.status === 'starting') && (
              <button className="btn primary" disabled={Object.keys(changes).length === 0 || busy} onClick={() => void savePropsAndRestart()}>
                保存并重启
              </button>
            )}
            <button
              className={`btn ${service.status === 'running' || service.status === 'starting' ? '' : 'primary'}`}
              disabled={Object.keys(changes).length === 0 || busy}
              onClick={() => void saveProps()}
            >
              保存修改
            </button>
          </div>
        )}
      </section>

      <section className="card danger-card">
        <h3>从 VineNode 移除</h3>
        <p className="hint">
          只删除 VineNode 里的服务定义（data\services\{service.id}），不会删除工作目录、程序文件和世界存档；已有的备份目录如果非空会保留。
          {service.status !== 'stopped' && service.status !== 'crashed' ? ' 该服务正在运行或正在切换状态，请先停止后再移除。' : ''}
        </p>
        <div className="card-foot">
          <button
            className="btn danger"
            disabled={busy || (service.status !== 'stopped' && service.status !== 'crashed')}
            onClick={() =>
              ask({
                title: `从 VineNode 移除 ${service.name}？`,
                body: `将删除服务定义 data\\services\\${service.id}，之后 VineNode 不再管理它。工作目录里的文件和存档不受影响，可以以后再登记回来。`,
                confirmLabel: '移除服务',
                danger: true,
                onConfirm: async () => {
                  setBusy(true);
                  const res = await api.removeService(service.id);
                  setBusy(false);
                  if (!res.ok) {
                    onNotice(res.error ?? '移除失败');
                    return;
                  }
                  onNotice(`已移除服务 ${service.name}（文件未删除）`);
                  onRemoved();
                },
              })
            }
          >
            移除该服务
          </button>
        </div>
      </section>
    </div>
  );
}