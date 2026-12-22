import { useEffect, useMemo, useRef, useState, ReactNode } from 'react';
import { api, LogLine, ServiceStatus } from './api';

type Entry = { key: number; svc: string; text: string };

const MAX_LINES = 3000;
const POLL_MS = 500;
const PALETTE = ['#3ddc97', '#7aa2ff', '#f5c451', '#d58bff', '#ff9a76', '#5fd4d6'];

type Props = { services: ServiceStatus[]; onNotice?: (msg: string) => void };

/** 跨服务聚合日志：轮询每个服务的 logs 增量，按到达顺序拼在一起，带服务标签。 */
export default function LogsView({ services, onNotice }: Props) {
  const [exporting, setExporting] = useState(false);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [only, setOnly] = useState<string>('all');
  const [kw, setKw] = useState('');
  const [paused, setPaused] = useState(false);
  const [stick, setStick] = useState(true);
  const viewRef = useRef<HTMLDivElement>(null);
  const seqs = useRef<Record<string, number>>({});
  const keyRef = useRef(0);
  const pausedRef = useRef(false);

  const idsKey = services.map((s) => s.id).join('|');
  const ids = useMemo(() => (idsKey ? idsKey.split('|') : []), [idsKey]);

  useEffect(() => {
    pausedRef.current = paused;
  }, [paused]);

  useEffect(() => {
    let alive = true;
    let busy = false;
    let inited = false;
    seqs.current = {};

    // 切换服务集合（新增/移除服务）时重新取每个服务的尾部
    void (async () => {
      const results = await Promise.all(ids.map((id) => api.logs(id, { lines: 200 })));
      if (!alive) return;
      const fresh: Entry[] = [];
      results.forEach((res, i) => {
        const id = ids[i];
        if (res.ok && res.data) {
          for (const l of (res.data.lines ?? []) as LogLine[]) {
            fresh.push({ key: ++keyRef.current, svc: id, text: l.text });
          }
          seqs.current[id] = res.data.next ?? 0;
        } else {
          seqs.current[id] = 0;
        }
      });
      setEntries(fresh.slice(-MAX_LINES));
      inited = true;
    })();

    const timer = window.setInterval(async () => {
      if (!inited || pausedRef.current || busy) return;
      busy = true;
      try {
        for (const id of ids) {
          if (seqs.current[id] === undefined) continue;
          const after = seqs.current[id];
          const res = await api.logs(id, { after });
          if (!alive || !res.ok || !res.data) continue;
          const next: number = res.data.next ?? after;
          if (next < after) {
            // vined 重启过，序号归零
            seqs.current[id] = 0;
            continue;
          }
          const lines = (res.data.lines ?? []) as LogLine[];
          seqs.current[id] = next;
          if (lines.length === 0) continue;
          const add: Entry[] = lines.map((l) => ({ key: ++keyRef.current, svc: id, text: l.text }));
          setEntries((cur) => {
            const merged = cur.concat(add);
            return merged.length > MAX_LINES ? merged.slice(merged.length - MAX_LINES) : merged;
          });
        }
      } finally {
        busy = false;
      }
    }, POLL_MS);

    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [idsKey]);

  const q = kw.trim().toLowerCase();
  const shown = useMemo(
    () => entries.filter((e) => (only === 'all' || e.svc === only) && (!q || e.text.toLowerCase().includes(q))),
    [entries, only, q],
  );

  useEffect(() => {
    if (!stick) return;
    const el = viewRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [shown, stick]);

  const colorOf = (id: string) => PALETTE[Math.max(0, ids.indexOf(id)) % PALETTE.length];

  return (
    <div className="logs-page">
      <div className="log-toolbar">
        <div className="log-chips">
          <button className={`chip ${only === 'all' ? 'on' : ''}`} onClick={() => setOnly('all')}>
            全部
          </button>
          {services.map((s) => (
            <button key={s.id} className={`chip ${only === s.id ? 'on' : ''}`} onClick={() => setOnly(s.id)}>
              <span className="log-chip-dot" style={{ background: colorOf(s.id) }} />
              {s.name}
            </button>
          ))}
        </div>
        <div className="log-tools">
          <input
            className="log-search"
            value={kw}
            onChange={(e) => setKw(e.target.value)}
            placeholder="按关键字过滤，如 ERROR / join / Done"
            spellCheck={false}
          />
          <button className={`btn small ${paused ? 'primary' : ''}`} onClick={() => setPaused((p) => !p)}>
            {paused ? '继续' : '暂停'}
          </button>
          <button className="btn small" onClick={() => setEntries([])}>
            清空
          </button>
          <button
            className="btn small"
            disabled={exporting}
            title="把守护日志、各服务日志尾部、脱敏后的配置与最近崩溃诊断打成一个 zip，放到 data\diag 目录"
            onClick={async () => {
              setExporting(true);
              try {
                const res = await api.diagnoseExport();
                if (res.ok && res.data) {
                  const kb = Math.max(1, Math.round(res.data.bytes / 1024));
                  onNotice?.(`诊断包已导出：${res.data.path}（${kb} KB，共 ${res.data.files} 个文件）`);
                } else {
                  onNotice?.(res.error ?? '导出诊断包失败');
                }
              } finally {
                setExporting(false);
              }
            }}
          >
            {exporting ? '导出中…' : '导出诊断包'}
          </button>
          <span className="log-count">
            {shown.length} / {entries.length} 行
          </span>
        </div>
      </div>

      <div
        className="log-view"
        ref={viewRef}
        onScroll={(e) => {
          const el = e.currentTarget;
          setStick(el.scrollHeight - el.scrollTop - el.clientHeight < 40);
        }}
      >
        {services.length === 0 && <div className="log-empty">还没有服务，先在「＋ 新建服务」里登记或安装一个。</div>}
        {services.length > 0 && shown.length === 0 && (
          <div className="log-empty">
            {entries.length === 0 ? (paused ? '已暂停，点「继续」后显示新输出。' : '还没有日志输出。') : '没有匹配当前筛选条件的行。'}
          </div>
        )}
        {shown.map((e) => (
          <div className="log-line" key={e.key}>
            <span className="log-tag" style={{ color: colorOf(e.svc), borderColor: colorOf(e.svc) + '55' }}>
              {e.svc}
            </span>
            <span className="log-text">{highlight(e.text, q)}</span>
          </div>
        ))}
      </div>

      {!stick && (
        <button
          className="log-jump"
          onClick={() => {
            setStick(true);
            const el = viewRef.current;
            if (el) el.scrollTop = el.scrollHeight;
          }}
        >
          ↓ 跳到最新
        </button>
      )}
    </div>
  );
}

function highlight(text: string, q: string): ReactNode {
  if (!q) return text;
  const lower = text.toLowerCase();
  const parts: ReactNode[] = [];
  let from = 0;
  let at = lower.indexOf(q, from);
  let n = 0;
  while (at >= 0) {
    if (at > from) parts.push(text.slice(from, at));
    parts.push(
      <mark className="log-hit" key={n++}>
        {text.slice(at, at + q.length)}
      </mark>,
    );
    from = at + q.length;
    at = lower.indexOf(q, from);
  }
  if (from < text.length) parts.push(text.slice(from));
  return parts;
}