import { useCallback, useEffect, useState } from 'react';
import { api, BackupsData, fmtBytes, ServiceStatus } from './api';

type Props = {
  service: ServiceStatus;
  onNotice: (msg: string) => void;
  ask: (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
};

export default function BackupView({ service, onNotice, ask }: Props) {
  const [data, setData] = useState<BackupsData | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    const res = await api.backups(service.id);
    if (res.ok && res.data) {
      setData(res.data as BackupsData);
      setError('');
    } else {
      setError(res.error ?? '读取备份列表失败');
    }
  }, [service.id]);

  useEffect(() => {
    void load();
  }, [load]);

  const create = async () => {
    setBusy(true);
    const res = await api.createBackup(service.id);
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '备份失败');
      return;
    }
    onNotice(`已创建 ${res.data.file}（${fmtBytes(res.data.bytes)}，${res.data.files} 个文件）`);
    await load();
  };

  const askRestore = (file: string) =>
    ask({
      title: `从 ${file} 恢复世界？`,
      body: '当前世界目录会被改名为 world.before-restore-<时间> 留底，然后解压备份替换。恢复完成后需要重新启动服务。',
      confirmLabel: '恢复',
      danger: true,
      onConfirm: async () => {
        const res = await api.restoreBackup(service.id, file);
        if (!res.ok) {
          onNotice(res.error ?? '恢复失败');
          return;
        }
        onNotice(`已恢复 ${file}；原世界留在 ${res.data.previous_world ?? '（无）'}`);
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
          世界备份
          {data && <span className="hint path">{data.dir}</span>}
        </h3>
        <p className="hint">
          备份会打包服务端的世界目录（路径取自 server.properties 的 level-name，跳过 session.lock）。服务运行中也能备份；恢复必须先停止服务。
        </p>
        {error && <div className="warn-box">{error}</div>}
        <div className="card-foot">
          <span className="hint">服务状态：{service.status === 'running' ? '运行中（可创建备份；恢复需先停止）' : '已停止'}</span>
          <button className="btn primary" disabled={busy} onClick={() => void create()}>
            {busy ? '备份中…' : '立即备份世界'}
          </button>
        </div>
        {data && data.items.length === 0 && <div className="empty">还没有备份。</div>}
        {data && data.items.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>备份文件</th>
                <th>大小</th>
                <th>时间</th>
                <th style={{ width: 160 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.items.map((b) => (
                <tr key={b.file}>
                  <td className="mono">{b.file}</td>
                  <td>{fmtBytes(b.bytes)}</td>
                  <td>{b.modified ? new Date(b.modified).toLocaleString() : '—'}</td>
                  <td>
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
      </section>
    </div>
  );
}