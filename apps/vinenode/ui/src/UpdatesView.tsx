import { useCallback, useEffect, useState } from 'react';
import { api, ServiceStatus, UpdateCheckData } from './api';

type Ask = (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
type Props = { service: ServiceStatus; onNotice: (msg: string) => void; ask: Ask; onChanged?: () => void };

function fmtTime(iso: string | null | undefined): string {
  if (!iso) return '—';
  const d = new Date(iso);
  return isNaN(d.getTime()) ? iso : d.toLocaleString();
}

/** MC 服务的「更新」页：服务端本体（Paper / 原版 / Arclight）与已装插件模组的更新检测。 */
export default function UpdatesView({ service, onNotice, ask, onChanged }: Props) {
  const [data, setData] = useState<UpdateCheckData | null>(null);
  const [checking, setChecking] = useState(false);
  const [applying, setApplying] = useState(false);
  const [busyAddon, setBusyAddon] = useState('');

  const loadCached = useCallback(async () => {
    const r = await api.updateCached(service.id);
    if (r.ok && r.data?.cached) setData(r.data.cached as UpdateCheckData);
  }, [service.id]);

  const check = useCallback(
    async (manual: boolean) => {
      setChecking(true);
      const r = await api.updateCheck(service.id);
      setChecking(false);
      if (r.ok && r.data) {
        setData(r.data as UpdateCheckData);
        if (manual) {
          const d = r.data as UpdateCheckData;
          const parts: string[] = [];
          if (d.server.update_available) parts.push(`服务端有新版本：${d.server.latest_label}`);
          const n = d.addons.updates?.length ?? 0;
          if (n > 0) parts.push(`${n} 个插件 / 模组可更新`);
          onNotice(parts.length > 0 ? `检测完成：${parts.join('；')}` : '检测完成：服务端与插件 / 模组都是最新版本');
        }
      } else if (manual) {
        onNotice(r.error ?? '检测失败');
      }
    },
    [service.id, onNotice],
  );

  useEffect(() => {
    setData(null);
    void loadCached().then(() => void check(false));
  }, [loadCached, check]);

  const applyServer = () => {
    const s = data?.server;
    if (!s) return;
    ask({
      title: `更新服务端到 ${s.latest_label}？`,
      body: `将下载新版并校验完整性，替换 ${s.jar}（旧 jar 会备份到服务端目录的 vine-old-jars\\，可随时换回）。当前服务已停止，更新完成后点「启动」即可生效。`,
      confirmLabel: '下载并替换',
      onConfirm: async () => {
        setApplying(true);
        const r = await api.updateApply(service.id);
        setApplying(false);
        if (r.ok && r.data) {
          onNotice(`服务端已更新到 ${r.data.new_label}；旧 jar 已备份：${r.data.backup}。启动服务后生效。`);
          onChanged?.();
          await check(false);
        } else {
          onNotice(r.error ?? '更新失败');
        }
      },
    });
  };

  const updateAddon = async (file: string) => {
    setBusyAddon(file);
    const r = await api.addonUpdate(service.id, file);
    setBusyAddon('');
    if (r.ok) {
      onNotice(`已更新 ${file}，重启服务后生效`);
      onChanged?.();
      await check(false);
    } else {
      onNotice(r.error ?? '更新失败');
    }
  };

  const s = data?.server;
  const addons = data?.addons;
  const running = service.status === 'running' || service.status === 'starting' || service.status === 'external' || service.status === 'backoff';
  const addonUpdates = addons?.updates ?? [];

  return (
    <div className="page">
      <section className="card">
        <h3>
          服务端更新
          {s?.type_label && <span className="kind-tag">{s.type_label}</span>}
          {s?.mc_version && <span className="chip">MC {s.mc_version}</span>}
          <span className="hint upd-head-right">
            {data ? `上次检查 ${fmtTime(data.checked_at)}` : '还没有检测记录'}
            <button className="btn small" disabled={checking} onClick={() => void check(true)}>
              {checking ? '检测中…' : '检查更新'}
            </button>
          </span>
        </h3>

        {!data && <div className="empty">{checking ? '正在检测服务端与插件版本…' : '还没有检测结果，点右上角「检查更新」。'}</div>}

        {s && (
          <>
            <div className="upd-row">
              <span className="hint">启动 jar</span>
              <b className="mono">{s.jar || '—'}</b>
              {s.current_label && (
                <>
                  <span className="hint">当前版本</span>
                  <b>{s.current_label}</b>
                </>
              )}
            </div>

            {s.error && <div className="warn-box">检测出错：{s.error}</div>}

            {s.supported && !s.error && !s.update_available && (
              <div className="upd-status ok">
                ✓ 已是最新版本{s.current_label ? `（${s.current_label}）` : ''}
              </div>
            )}

            {s.supported && s.update_available && (
              <div className="upd-status new">
                <div>
                  <b>发现新版本：{s.latest_label}</b>
                  <span className="upd-sub">
                    当前 {s.current_label} → 最新 {s.latest_label}
                  </span>
                  {s.apply_note && <div className="hint">{s.apply_note}</div>}
                </div>
                {s.can_apply ? (
                  <button
                    className="btn primary"
                    disabled={applying || checking || running}
                    title={running ? '请先停止服务再替换 jar（运行中的进程占用着文件）' : ''}
                    onClick={applyServer}
                  >
                    {applying ? '下载替换中…' : '一键更新'}
                  </button>
                ) : (
                  s.download_url && (
                    <span className="hint">
                      手动下载：<a href={s.download_url} target="_blank" rel="noreferrer">打开下载页</a>
                    </span>
                  )
                )}
              </div>
            )}

            {!s.supported && !s.error && s.note && <div className="hint upd-note">{s.note}</div>}
          </>
        )}
      </section>

      <section className="card">
        <h3>
          插件 / 模组更新
          {addons?.loader && <span className="kind-tag">{addons.kind === 'mods' ? '模组' : '插件'} · {addons.loader}</span>}
        </h3>
        {!data && <div className="empty">等待检测…</div>}
        {addons && !addons.ok && <div className="warn-box">检查失败：{addons.error ?? '未知错误'}</div>}
        {addons && addons.ok && addonUpdates.length === 0 && <div className="upd-status ok">✓ 已安装的插件 / 模组都是最新版本</div>}
        {addons && addons.ok && addonUpdates.length > 0 && (
          <>
            <p className="hint">
              按 jar 的 SHA-1 在 Modrinth 核对，有 {addonUpdates.length} 个可更新。服务运行中也可以更新，重启后生效；更细的管理（禁用 / 删除 / 搜索安装）在「插件」页。
            </p>
            <table className="tbl">
              <thead>
                <tr>
                  <th>当前文件</th>
                  <th>新版本文件</th>
                  <th style={{ width: 120 }}>操作</th>
                </tr>
              </thead>
              <tbody>
                {addonUpdates.map((u) => (
                  <tr key={u.file}>
                    <td className="mono">{u.file}</td>
                    <td className="mono">{u.latest_file}</td>
                    <td>
                      <button className="btn small primary" disabled={busyAddon === u.file} onClick={() => void updateAddon(u.file)}>
                        {busyAddon === u.file ? '更新中…' : '更新'}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </>
        )}
      </section>

      <p className="hint">
        vined 会按顶部「设置」页里「更新检测间隔」在后台自动检测（默认 24 小时，0 表示关闭），发现新版本会写日志并发 Webhook 通知。
      </p>
    </div>
  );
}