import { useCallback, useEffect, useState } from 'react';
import { AddonSearchData, AddonsData, AddonUpdateItem, api, fmtBytes, ModrinthHit, ServiceStatus } from './api';

type Props = {
  service: ServiceStatus;
  onNotice: (msg: string) => void;
  ask: (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
  onChanged: () => void;
};

export default function AddonsView({ service, onNotice, ask, onChanged }: Props) {
  const [data, setData] = useState<AddonsData | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState(false);

  const [query, setQuery] = useState('');
  const [searching, setSearching] = useState(false);
  const [searchErr, setSearchErr] = useState('');
  const [search, setSearch] = useState<AddonSearchData | null>(null);
  const [installingId, setInstallingId] = useState('');

  const [url, setUrl] = useState('');
  const [urlName, setUrlName] = useState('');
  const [urlBusy, setUrlBusy] = useState(false);

  // ---- update check (Modrinth sha1 lookup) ----
  const [updChecking, setUpdChecking] = useState(false);
  const [updMap, setUpdMap] = useState<Record<string, AddonUpdateItem>>({});
  const [updNote, setUpdNote] = useState('');
  const [updating, setUpdating] = useState('');

  const load = useCallback(async () => {
    const res = await api.addons(service.id);
    if (res.ok && res.data) {
      setData(res.data as AddonsData);
      setError('');
    } else {
      setError(res.error ?? '读取插件列表失败');
    }
  }, [service.id]);

  useEffect(() => {
    void load();
  }, [load]);

  const running = service.pid != null && service.status !== 'external';

  const doSearch = async () => {
    const q = query.trim();
    if (!q) return;
    setSearching(true);
    setSearchErr('');
    const res = await api.addonSearch(service.id, q);
    setSearching(false);
    if (res.ok && res.data) {
      setSearch(res.data as AddonSearchData);
    } else {
      setSearch(null);
      setSearchErr(res.error ?? '搜索失败');
    }
  };

  const installFromModrinth = async (hit: ModrinthHit) => {
    setInstallingId(hit.project_id);
    const res = await api.addonInstall(service.id, hit.project_id);
    setInstallingId('');
    if (!res.ok) {
      onNotice(res.error ?? '安装失败');
      return;
    }
    const ver = res.data?.version ? `（版本 ${res.data.version}）` : '';
    onNotice(`已下载 ${res.data?.file ?? hit.title}${ver}，${running ? '重启服务后生效' : '下次启动生效'}`);
    setPending(true);
    await load();
  };

  const installFromUrl = async () => {
    const u = url.trim();
    if (!u) return;
    setUrlBusy(true);
    const res = await api.addonInstallUrl(service.id, u, urlName.trim());
    setUrlBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '安装失败');
      return;
    }
    onNotice(`已下载 ${res.data?.file ?? '文件'}（${fmtBytes(res.data?.bytes ?? 0)}），${running ? '重启服务后生效' : '下次启动生效'}`);
    setUrl('');
    setUrlName('');
    setPending(true);
    await load();
  };

  const toggle = async (file: string) => {
    setBusy(true);
    const res = await api.addonToggle(service.id, file);
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '操作失败');
      return;
    }
    onNotice(`${res.data?.enabled ? '已启用' : '已禁用'} ${res.data?.name ?? file}，${running ? '重启服务后生效' : '下次启动生效'}`);
    setPending(true);
    await load();
  };

  const askDelete = (file: string) =>
    ask({
      title: `删除 ${file}？`,
      body: '文件会从磁盘上删除，无法恢复（如需保留可以先禁用）。',
      confirmLabel: '删除',
      danger: true,
      onConfirm: async () => {
        setBusy(true);
        const res = await api.addonDelete(service.id, file);
        setBusy(false);
        if (!res.ok) {
          onNotice(res.error ?? '删除失败');
          return;
        }
        setPending(true);
        await load();
      },
    });

  const checkUpdates = async () => {
    setUpdChecking(true);
    setUpdNote('');
    const res = await api.addonCheckUpdates(service.id);
    setUpdChecking(false);
    if (!res.ok || !res.data) {
      onNotice(res.error ?? '检查更新失败');
      return;
    }
    const list = (res.data.updates ?? []) as AddonUpdateItem[];
    const map: Record<string, AddonUpdateItem> = {};
    for (const u of list) map[u.file] = u;
    setUpdMap(map);
    setUpdNote(list.length === 0 ? '已是最新：Modrinth 上没有查到适配当前版本的新版本。' : `发现 ${list.length} 个可更新。`);
  };

  const updateOne = async (file: string) => {
    setUpdating(file);
    const res = await api.addonUpdate(service.id, file);
    setUpdating('');
    if (!res.ok) {
      onNotice(res.error ?? '更新失败');
      return;
    }
    onNotice(`已更新 ${res.data?.file ?? file} 到 ${res.data?.version ?? '新版'}，${running ? '重启服务后生效' : '下次启动生效'}`);
    setUpdMap((m) => {
      const n = { ...m };
      delete n[file];
      return n;
    });
    setPending(true);
    await load();
  };

  const restartNow = async () => {
    const r = await api.restart(service.id);
    if (!r.ok) {
      onNotice(r.error ?? '重启失败');
      return;
    }
    setPending(false);
    onNotice('正在重启服务，稍候生效。');
    onChanged();
  };

  const kindLabel = data?.kind === 'mods' ? '模组（mods）' : '插件（plugins）';
  const loaderLabel = data?.loader === 'fabric' ? 'Fabric' : 'Paper / Spigot';

  return (
    <div className="page addons-page">
      {error && <div className="warn-box">{error}</div>}
      {data && (
        <div className="adopt-note">
          <b>{kindLabel}</b>
          识别为 {loaderLabel}{data.mc_version ? ` · Minecraft ${data.mc_version}` : ''}{data.exists ? '' : '（目录还不存在，安装第一个后自动创建）'}。
          启用/禁用通过改文件名（<code>.jar</code> ↔ <code>.jar.disabled</code>）实现，改动需要重启服务生效。
          <span className="path">{data.dir}</span>
        </div>
      )}

      {pending && running && (
        <div className="warn-box pending-bar">
          插件/模组有改动，需要重启服务才会生效。
          <button className="btn primary small" onClick={() => void restartNow()}>
            立即重启服务
          </button>
        </div>
      )}

      <section className="card">
        <h3>
          已安装 <span className="hint">{data ? `${data.items.length} 个` : ''}</span>
          {data && data.items.length > 0 && (
            <button className="link-btn" disabled={updChecking} onClick={() => void checkUpdates()}>
              {updChecking ? '正在向 Modrinth 核对…' : '检查更新'}
            </button>
          )}
        </h3>
        {updNote && <div className="adopt-note">{updNote}</div>}
        {data && data.items.length === 0 && <div className="empty">还没有安装任何{data.kind === 'mods' ? '模组' : '插件'}。</div>}
        {data && data.items.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>{data.kind === 'mods' ? '模组文件' : '插件文件'}</th>
                <th style={{ width: 90 }}>状态</th>
                <th style={{ width: 100 }}>大小</th>
                <th style={{ width: 140 }}>修改时间</th>
                <th style={{ width: 160 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.items.map((it) => {
                const upd = updMap[it.name];
                return (
                <tr key={it.name}>
                  <td className="mono">
                    {it.name.replace(/\.disabled$/i, '')}
                    {upd && (
                      <span className="upd-tag" title={`新版 ${upd.latest_file}`}>
                        可更新 → {upd.version}
                      </span>
                    )}
                  </td>
                  <td>
                    <span className={`chip ${it.enabled ? 'on' : ''}`}>{it.enabled ? '启用' : '已禁用'}</span>
                  </td>
                  <td>{fmtBytes(it.bytes)}</td>
                  <td>{it.modified ?? '—'}</td>
                  <td>
                    {upd && (
                      <button className="btn small primary" disabled={updating !== ''} onClick={() => void updateOne(it.name)}>
                        {updating === it.name ? '更新中…' : '更新'}
                      </button>
                    )}
                    <button className="btn small" disabled={busy} onClick={() => void toggle(it.name)}>
                      {it.enabled ? '禁用' : '启用'}
                    </button>
                    <button className="btn small danger" disabled={busy} onClick={() => askDelete(it.name)}>
                      删除
                    </button>
                  </td>
                </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </section>

      <section className="card">
        <h3>
          从 Modrinth 安装
          <span className="hint">
            {search?.mc_version ? `优先安装适配 Minecraft ${search.mc_version} 的版本` : '按名称搜索插件/模组，一键下载到对应目录'}
          </span>
        </h3>
        <div className="card-foot">
          <div className="field grow">
            <label>搜索名称</label>
            <input
              className="txt"
              placeholder={data?.kind === 'mods' ? '例如 Sodium、Lithium' : '例如 EssentialsX、LuckPerms'}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && void doSearch()}
            />
          </div>
          <button className="btn primary" disabled={searching || !query.trim()} onClick={() => void doSearch()}>
            {searching ? '搜索中…' : '搜索 Modrinth'}
          </button>
        </div>
        {searchErr && <div className="warn-box">{searchErr}</div>}
        {search && search.hits.length === 0 && <div className="empty">没有搜到相关结果，换个关键词试试。</div>}
        {search && search.hits.length > 0 && (
          <div className="modrinth-list">
            {search.hits.map((h) => (
              <div key={h.project_id} className="modrinth-item">
                {h.icon_url ? <img className="modrinth-icon" src={h.icon_url} alt="" /> : <div className="modrinth-icon placeholder">🧩</div>}
                <div className="modrinth-meta">
                  <div className="modrinth-title">
                    {h.title} <span className="hint">by {h.author} · {h.downloads.toLocaleString()} 次下载</span>
                  </div>
                  <div className="modrinth-desc">{h.description}</div>
                </div>
                <button
                  className="btn small primary"
                  disabled={installingId !== ''}
                  onClick={() => void installFromModrinth(h)}
                >
                  {installingId === h.project_id ? '安装中…' : '安装'}
                </button>
              </div>
            ))}
          </div>
        )}
      </section>

      <section className="card">
        <h3>
          从链接安装 <span className="hint">SpigotMC / GitHub Releases / 其他直链的 .jar 下载地址</span>
        </h3>
        <div className="card-foot">
          <div className="field grow">
            <label>下载地址（https）</label>
            <input className="txt" placeholder="https://…/plugin.jar" value={url} onChange={(e) => setUrl(e.target.value)} />
          </div>
          <div className="field">
            <label>保存文件名（选填）</label>
            <input className="txt" placeholder="默认取链接里的文件名" value={urlName} onChange={(e) => setUrlName(e.target.value)} />
          </div>
          <button className="btn primary" disabled={urlBusy || !url.trim()} onClick={() => void installFromUrl()}>
            {urlBusy ? '下载中…' : '下载并安装'}
          </button>
        </div>
        <p className="hint">SpigotMC 等需要登录/跳转的页面拿不到直链时，可以先把 .jar 下载到本机，再把下载直链贴到这里；安装同名文件前会先提示。</p>
      </section>
    </div>
  );
}