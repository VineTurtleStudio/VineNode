import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, BuilderJob, EnvProbe, LoaderInfo, LoadersData, McVersionsData } from './api';

type Kind = 'mc' | 'vinechat' | 'filebridge' | 'custom';

type Props = {
  onDone: (serviceId?: string) => void;
  onNotice: (msg: string) => void;
};

const KIND_CARDS: { id: Kind; title: string; desc: string }[] = [
  { id: 'mc', title: 'Minecraft 服务器', desc: '原版 / Paper / Fabric / Arclight，从零下载并生成配置' },
  { id: 'vinechat', title: 'VineChat', desc: '把本机已部署的 VineChat 服务端登记进来托管' },
  { id: 'filebridge', title: 'FileBridge', desc: '把本机已部署的 FileBridge（Node）登记进来托管' },
  { id: 'custom', title: '自定义进程', desc: '任意可执行程序，自填参数、端口与就绪标记' },
];

const DIFFICULTIES = [
  ['peaceful', '和平'],
  ['easy', '简单'],
  ['normal', '普通'],
  ['hard', '困难'],
];

const GAMEMODES = [
  ['survival', '生存'],
  ['creative', '创造'],
  ['adventure', '冒险'],
  ['spectator', '旁观'],
];

/** Mirrors the heuristic in the daemon (builder::min_java_for_mc). */
function minJavaFor(mc: string): number {
  if (!mc) return 21;
  if (!mc.startsWith('1.')) return 25;
  const parts = mc.split('.').map((x) => parseInt(x.replace(/[^0-9].*$/, ''), 10));
  const minor = parts[1] ?? 0;
  const patch = parts[2] ?? 0;
  if (minor > 21 || (minor === 21 && patch >= 0)) return 21;
  if (minor === 20 && patch >= 5) return 21;
  if (minor >= 18) return 17;
  if (minor === 17) return 16;
  return 8;
}

const ID_RE = /^[a-z0-9][a-z0-9_-]{1,23}$/;

const EMPTY_JOB: BuilderJob = {
  active: false,
  job_id: 0,
  kind: '',
  title: '',
  state: 'idle',
  step: '',
  percent: 0,
  message: '',
  log: [],
  result: null,
  error: null,
  started_at: null,
  finished_at: null,
  service_id: null,
};

export default function CreateView({ onDone, onNotice }: Props) {
  const [kind, setKind] = useState<Kind>('mc');
  const [env, setEnv] = useState<EnvProbe | null>(null);
  const [envError, setEnvError] = useState('');

  // ---- shared job state ----
  const [job, setJob] = useState<BuilderJob | null>(null);
  const [polling, setPolling] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState('');
  const logRef = useRef<HTMLDivElement | null>(null);

  const refreshEnv = useCallback(async () => {
    const r = await api.envProbe();
    if (r.ok && r.data) {
      setEnv(r.data as EnvProbe);
      setEnvError('');
    } else {
      setEnvError(r.error ?? '环境探测失败');
    }
  }, []);

  useEffect(() => {
    void refreshEnv();
    // resume an already running job (e.g. reopened the window mid-install)
    void (async () => {
      const r = await api.builderStatus();
      if (r.ok && r.data) {
        const j = r.data as BuilderJob;
        if (j.state === 'running') {
          setJob(j);
          setPolling(true);
        }
      }
    })();
  }, [refreshEnv]);

  useEffect(() => {
    if (!polling) return;
    const t = window.setInterval(async () => {
      const r = await api.builderStatus();
      if (!r.ok || !r.data) return;
      const j = r.data as BuilderJob;
      setJob(j);
      if (j.state !== 'running') {
        setPolling(false);
        if (j.state === 'done' && j.kind === 'java') void refreshEnv();
      }
    }, 700);
    return () => window.clearInterval(t);
  }, [polling, refreshEnv]);

  useEffect(() => {
    if (logRef.current) logRef.current.scrollTop = logRef.current.scrollHeight;
  }, [job?.log.length]);

  const startJob = async (spec: Record<string, unknown>) => {
    setFormError('');
    setSubmitting(true);
    const r = await api.builderInstall(spec);
    setSubmitting(false);
    if (!r.ok) {
      setFormError(r.error ?? '无法开始任务');
      return;
    }
    setJob({ ...EMPTY_JOB, active: true, state: 'running', kind: String(spec.kind ?? ''), step: '准备中', log: [] });
    setPolling(true);
  };

  const resetJob = () => {
    setJob(null);
    setPolling(false);
    setFormError('');
  };

  // ================= Minecraft form =================
  const [versionsData, setVersionsData] = useState<McVersionsData | null>(null);
  const [versionsError, setVersionsError] = useState('');
  const [verFilter, setVerFilter] = useState<'release' | 'snapshot' | 'all'>('release');
  const [mcVersion, setMcVersion] = useState('');
  const [loaders, setLoaders] = useState<LoaderInfo[] | null>(null);
  const [loadersError, setLoadersError] = useState('');
  const [loadersBusy, setLoadersBusy] = useState(false);
  const [loader, setLoader] = useState('');

  const [mc, setMc] = useState({
    id: '',
    name: '',
    dir: '',
    port: '25565',
    xms: '2G',
    xmx: '4G',
    motd: 'A VineNode Minecraft Server',
    max_players: '20',
    difficulty: 'normal',
    gamemode: 'survival',
    online_mode: true,
    view_distance: '10',
    autostart: true,
    start_after: true,
    accept_eula: false,
    java: '',
  });
  const [dirTouched, setDirTouched] = useState(false);
  const patchMc = (p: Partial<typeof mc>) => setMc((f) => ({ ...f, ...p }));

  useEffect(() => {
    void (async () => {
      const r = await api.mcVersions();
      if (r.ok && r.data) {
        const d = r.data as McVersionsData;
        setVersionsData(d);
        setVersionsError('');
        setMcVersion((cur) => cur || d.latest?.release || d.versions?.[0]?.id || '');
      } else {
        setVersionsError(r.error ?? '获取 Minecraft 版本列表失败');
      }
    })();
  }, []);

  // keep the install dir in sync with id until the user types their own path
  useEffect(() => {
    if (dirTouched || !env) return;
    const id = mc.id.trim() || 'mc';
    const dir = `${env.dirs.mc_root}\\${id}`;
    setMc((f) => (f.dir === dir ? f : { ...f, dir }));
  }, [mc.id, env, dirTouched]);

  // loaders for the chosen Minecraft version
  useEffect(() => {
    if (!mcVersion) return;
    let cancelled = false;
    setLoadersBusy(true);
    setLoadersError('');
    void (async () => {
      const r = await api.mcLoaders(mcVersion);
      if (cancelled) return;
      setLoadersBusy(false);
      if (r.ok && r.data) {
        const list = (r.data as LoadersData).loaders ?? [];
        setLoaders(list);
        setLoader((cur) => {
          const curOk = list.find((l) => l.id === cur && l.available);
          if (curOk) return cur;
          const pref = ['paper', 'vanilla', 'fabric', 'arclight'].find((p) => list.find((l) => l.id === p && l.available));
          return pref ?? '';
        });
      } else {
        setLoaders(null);
        setLoadersError(r.error ?? '查询加载器失败');
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [mcVersion]);

  const versionOptions = useMemo(() => {
    const all = versionsData?.versions ?? [];
    if (verFilter === 'all') return all;
    if (verFilter === 'snapshot') return all.filter((v) => v.type === 'snapshot');
    return all.filter((v) => v.type === 'release');
  }, [versionsData, verFilter]);

  const needJava = minJavaFor(mcVersion);
  const javaList = env?.java ?? [];
  const chosenJava = javaList.find((j) => j.path === mc.java) ?? javaList[0] ?? null;
  const javaTooOld = chosenJava != null && chosenJava.major < needJava;

  const submitMc = () => {
    const id = mc.id.trim();
    if (!ID_RE.test(id)) {
      setFormError('服务标识只能用小写字母、数字、- 和 _，2–24 个字符，且以字母或数字开头');
      return;
    }
    if (!mcVersion) {
      setFormError('请选择 Minecraft 版本');
      return;
    }
    if (!loader) {
      setFormError('请选择一个可用的服务端加载器');
      return;
    }
    if (!mc.dir.trim()) {
      setFormError('请填写安装目录（绝对路径）');
      return;
    }
    if (!mc.accept_eula) {
      setFormError('需要勾选同意 Minecraft EULA 才能继续');
      return;
    }
    void startJob({
      kind: 'mc',
      id,
      name: mc.name.trim(),
      dir: mc.dir.trim(),
      mc_version: mcVersion,
      loader,
      port: parseInt(mc.port, 10) || 25565,
      xms: mc.xms.trim(),
      xmx: mc.xmx.trim(),
      motd: mc.motd,
      max_players: parseInt(mc.max_players, 10) || 20,
      difficulty: mc.difficulty,
      gamemode: mc.gamemode,
      online_mode: mc.online_mode,
      view_distance: parseInt(mc.view_distance, 10) || 10,
      autostart: mc.autostart,
      start_after: mc.start_after,
      accept_eula: mc.accept_eula,
      java: mc.java,
    });
  };

  const downloadJava = (major: number) => {
    setFormError('');
    void startJob({ kind: 'java', major });
  };

  // ================= VineChat form =================
  const [vc, setVc] = useState({
    id: 'vinechat',
    name: 'VineChat',
    dir: 'C:\\VineTurtleStudio\\VineChat',
    data_dir: '',
    backup_dir: 'D:\\VineChatBackups',
    port: '8080',
    autostart: true,
    start_after: true,
  });
  const submitVc = () => {
    if (!ID_RE.test(vc.id.trim())) {
      setFormError('服务标识格式不对（小写字母、数字、- 和 _，2–24 个字符）');
      return;
    }
    void startJob({
      kind: 'vinechat',
      id: vc.id.trim(),
      name: vc.name.trim(),
      dir: vc.dir.trim(),
      data_dir: vc.data_dir.trim(),
      backup_dir: vc.backup_dir.trim(),
      port: parseInt(vc.port, 10) || 8080,
      autostart: vc.autostart,
      start_after: vc.start_after,
    });
  };

  // ================= FileBridge form =================
  const [fb, setFb] = useState({
    id: 'filebridge',
    name: 'FileBridge',
    dir: 'C:\\VineTurtleStudio\\FileBridge',
    node: '',
    port: '',
    autostart: true,
    start_after: true,
  });
  const submitFb = () => {
    if (!ID_RE.test(fb.id.trim())) {
      setFormError('服务标识格式不对（小写字母、数字、- 和 _，2–24 个字符）');
      return;
    }
    void startJob({
      kind: 'filebridge',
      id: fb.id.trim(),
      name: fb.name.trim(),
      dir: fb.dir.trim(),
      node: fb.node.trim(),
      port: fb.port.trim() ? parseInt(fb.port, 10) : 0,
      autostart: fb.autostart,
      start_after: fb.start_after,
    });
  };

  // ================= Custom form =================
  const [cu, setCu] = useState({
    id: '',
    name: '',
    dir: '',
    program: '',
    args_text: '',
    port: '',
    startup_pattern: '',
    stop_command: '',
    autostart: true,
    start_after: false,
  });
  const submitCu = () => {
    if (!ID_RE.test(cu.id.trim())) {
      setFormError('服务标识格式不对（小写字母、数字、- 和 _，2–24 个字符）');
      return;
    }
    if (!cu.program.trim()) {
      setFormError('请填写要运行的程序');
      return;
    }
    void startJob({
      kind: 'custom',
      id: cu.id.trim(),
      name: cu.name.trim(),
      dir: cu.dir.trim(),
      program: cu.program.trim(),
      args_text: cu.args_text,
      port: cu.port.trim() ? parseInt(cu.port, 10) : 0,
      startup_pattern: cu.startup_pattern.trim(),
      stop_command: cu.stop_command.trim(),
      autostart: cu.autostart,
      start_after: cu.start_after,
    });
  };

  // ================= job panel =================
  const jobRunning = job?.state === 'running';
  const jobDone = job?.state === 'done';
  const jobError = job?.state === 'error';
  const jobFailed = job?.state === 'error';

  if (job && (jobRunning || jobDone || jobError)) {
    return (
      <div className="page create-page">
        <section className={`card job-card ${jobFailed ? 'job-failed' : jobDone ? 'job-done' : ''}`}>
          <h3>
            {job.title || '安装任务'}
            <span className={`pill ${jobDone ? 'st-running' : jobFailed ? 'st-crashed' : 'st-starting'}`}>
              {jobRunning ? '进行中' : jobDone ? '已完成' : '失败'}
            </span>
          </h3>

          {jobRunning && (
            <>
              <div className="progress">
                <div className="progress-bar" style={{ width: `${Math.max(2, Math.min(100, job.percent))}%` }} />
              </div>
              <div className="job-line">
                <span className="job-step">{job.step || '准备中'}</span>
                <span className="job-msg">{job.message}</span>
                <span className="job-pct">{job.percent}%</span>
              </div>
            </>
          )}

          {jobFailed && (
            <div className="err-box">
              <div className="err-title">安装失败</div>
              <div className="err-body">{job.error}</div>
            </div>
          )}

          {jobDone && job.result && (
            <div className="ok-box">
              {job.kind === 'java' ? (
                <div>
                  Java {job.result.major} 已就绪：<span className="mono">{job.result.path}</span>
                  {job.result.already ? '（已存在，未重复下载）' : `（版本 ${job.result.version}）`}
                </div>
              ) : (
                <>
                  <div>
                    服务 <b>{job.result.service_id}</b> 已登记{job.result.started ? '并已开始启动' : '（尚未启动）'}。
                  </div>
                  <div className="job-result-meta">
                    {job.result.dir && <span className="path">目录：{job.result.dir}</span>}
                    {job.result.jar && <span className="path">启动文件:{job.result.jar}</span>}
                    {job.result.port != null && <span className="path">端口：{job.result.port}</span>}
                  </div>
                  {Array.isArray(job.result.notes) && job.result.notes.length > 0 && (
                    <ul className="note-list">
                      {(job.result.notes as string[]).map((n, i) => (
                        <li key={i}>{n}</li>
                      ))}
                    </ul>
                  )}
                </>
              )}
            </div>
          )}

          <div className="job-log" ref={logRef}>
            {job.log.map((l, i) => (
              <div key={i} className="job-log-line">
                {l}
              </div>
            ))}
            {job.log.length === 0 && <div className="job-log-line dim">等待输出…</div>}
          </div>

          <div className="card-foot">
            {jobRunning && <span className="hint">任务在后台运行，切换到其他页面不会中断。</span>}
            {jobFailed && (
              <>
                <button className="btn" onClick={() => void navigator.clipboard?.writeText([job.error ?? '', ...job.log].join('\n'))}>
                  复制日志
                </button>
                <button className="btn primary" onClick={resetJob}>
                  返回修改
                </button>
              </>
            )}
            {jobDone &&
              (job.kind === 'java' ? (
                <button className="btn primary" onClick={resetJob}>
                  继续
                </button>
              ) : (
                <>
                  <button className="btn" onClick={resetJob}>
                    继续新建
                  </button>
                  <button className="btn primary" onClick={() => onDone(job.result?.service_id as string | undefined)}>
                    打开该服务
                  </button>
                </>
              ))}
          </div>
        </section>
      </div>
    );
  }

  // ================= form =================
  return (
    <div className="page create-page">
      <section className="card">
        <h3>新建服务</h3>
        <div className="type-grid">
          {KIND_CARDS.map((c) => (
            <button
              key={c.id}
              className={`type-card ${kind === c.id ? 'active' : ''}`}
              onClick={() => {
                setKind(c.id);
                setFormError('');
              }}
            >
              <span className="type-title">{c.title}</span>
              <span className="type-desc">{c.desc}</span>
            </button>
          ))}
        </div>
      </section>

      {formError && <div className="warn-box">{formError}</div>}

      {/* ---------------- Minecraft ---------------- */}
      {kind === 'mc' && (
        <>
          <section className="card">
            <h3>
              版本与加载器
              <span className="hint">选择服务端内核；不可用的加载器会置灰并说明原因</span>
            </h3>

            <div className="picker-row">
              <div className="field">
                <label>筛选</label>
                <div className="seg">
                  {(
                    [
                      ['release', '正式版'],
                      ['snapshot', '快照'],
                      ['all', '全部'],
                    ] as ['release' | 'snapshot' | 'all', string][]
                  ).map(([k, label]) => (
                    <button key={k} className={`seg-btn ${verFilter === k ? 'active' : ''}`} onClick={() => setVerFilter(k)}>
                      {label}
                    </button>
                  ))}
                </div>
              </div>
              <div className="field grow">
                <label>Minecraft 版本{versionsData?.latest?.release ? `（最新正式版 ${versionsData.latest.release}）` : ''}</label>
                <select value={mcVersion} onChange={(e) => setMcVersion(e.target.value)} disabled={!versionsData}>
                  {!versionsData && <option value="">加载版本列表…</option>}
                  {versionOptions.map((v) => (
                    <option key={v.id} value={v.id}>
                      {v.id}
                      {v.type === 'snapshot' ? '（快照）' : ''}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>该版本需要 Java</label>
                <div className="readonly">{needJava}+</div>
              </div>
            </div>
            {versionsError && <div className="warn-box">版本列表获取失败：{versionsError}</div>}

            <div className="loader-grid">
              {loadersBusy && <div className="empty">正在查询 {mcVersion} 可用的加载器…</div>}
              {loadersError && !loadersBusy && <div className="warn-box">加载器查询失败：{loadersError}</div>}
              {!loadersBusy &&
                loaders?.map((l) => (
                  <button
                    key={l.id}
                    className={`loader-card ${loader === l.id ? 'active' : ''} ${!l.available ? 'disabled' : ''}`}
                    disabled={!l.available}
                    onClick={() => setLoader(l.id)}
                    title={l.available ? l.note : l.detail || l.note}
                  >
                    <span className="loader-name">
                      {l.label}
                      {l.id === 'paper' && l.available && <span className="tag tag-dirty">推荐</span>}
                    </span>
                    <span className="loader-note">{l.available ? l.note : l.detail || '该版本暂无构建'}</span>
                  </button>
                ))}
            </div>
          </section>

          <section className="card">
            <h3>
              Java 运行时
              <button className="btn small" onClick={() => void refreshEnv()}>
                重新探测
              </button>
            </h3>
            {envError && <div className="warn-box">{envError}</div>}
            <div className="picker-row">
              <div className="field grow">
                <label>使用的 Java</label>
                <select value={mc.java} onChange={(e) => patchMc({ java: e.target.value })}>
                  <option value="">自动选择（优先最高版本）</option>
                  {javaList.map((j) => (
                    <option key={j.path} value={j.path}>
                      Java {j.version}（{j.major}）· {j.path}
                    </option>
                  ))}
                </select>
                {chosenJava && !javaTooOld && (
                  <span className="hint">
                    将使用 Java {chosenJava.version}：<span className="mono">{chosenJava.path}</span>
                  </span>
                )}
                {javaTooOld && (
                  <span className="hint warn-text">
                    当前最高只有 Java {chosenJava?.major}，{mcVersion} 需要 Java {needJava} 或更高，请先下载。
                  </span>
                )}
                {javaList.length === 0 && <span className="hint warn-text">没有检测到任何 Java，请先下载运行时。</span>}
              </div>
              <div className="field">
                <label>没有合适的版本？下载 Eclipse Temurin JRE</label>
                <div className="btn-row">
                  {[21, 25, 17].map((m) => (
                    <button key={m} className="btn" onClick={() => downloadJava(m)}>
                      下载 Java {m}
                    </button>
                  ))}
                </div>
                <span className="hint">存到 {env?.java_root ?? 'java'}，约 45–55 MB</span>
              </div>
            </div>
          </section>

          <section className="card">
            <h3>服务配置</h3>
            <div className="form-grid">
              <div className="field">
                <label>服务标识（ID）</label>
                <input className="txt" type="text" value={mc.id} placeholder="mc2" onChange={(e) => patchMc({ id: e.target.value.toLowerCase() })} />
                <span className="hint">小写字母、数字、- 和 _，2–24 个字符</span>
              </div>
              <div className="field">
                <label>显示名称</label>
                <input className="txt" type="text" value={mc.name} placeholder="留空则使用 ID" onChange={(e) => patchMc({ name: e.target.value })} />
              </div>
              <div className="field">
                <label>本地端口</label>
                <input className="txt" type="text" inputMode="numeric" value={mc.port} onChange={(e) => patchMc({ port: e.target.value })} />
                <span className="hint">走樱花穿透时需与隧道指向的本地端口一致（默认 25565）</span>
              </div>
              <div className="field span-2">
                <label>
                  安装目录
                  {dirTouched && (
                    <button className="link-btn" onClick={() => setDirTouched(false)}>
                      恢复默认
                    </button>
                  )}
                </label>
                <input
                  className="txt"
                  type="text"
                  value={mc.dir}
                  onChange={(e) => {
                    setDirTouched(true);
                    patchMc({ dir: e.target.value });
                  }}
                />
                <span className="hint">目录必须不存在或为空；已有存档的旧目录不会被覆盖</span>
              </div>
              <div className="field">
                <label>初始内存 Xms</label>
                <input className="txt" type="text" value={mc.xms} onChange={(e) => patchMc({ xms: e.target.value })} />
              </div>
              <div className="field">
                <label>最大内存 Xmx</label>
                <input className="txt" type="text" value={mc.xmx} onChange={(e) => patchMc({ xmx: e.target.value })} />
                <span className="hint">例如 2G / 4G，不能小于 Xms</span>
              </div>
              <div className="field span-2">
                <label>MOTD（服务器列表里显示的一句话）</label>
                <input className="txt" type="text" value={mc.motd} onChange={(e) => patchMc({ motd: e.target.value })} />
              </div>
              <div className="field">
                <label>最大玩家数</label>
                <input className="txt" type="text" inputMode="numeric" value={mc.max_players} onChange={(e) => patchMc({ max_players: e.target.value })} />
              </div>
              <div className="field">
                <label>难度</label>
                <select value={mc.difficulty} onChange={(e) => patchMc({ difficulty: e.target.value })}>
                  {DIFFICULTIES.map(([v, l]) => (
                    <option key={v} value={v}>
                      {l}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>默认游戏模式</label>
                <select value={mc.gamemode} onChange={(e) => patchMc({ gamemode: e.target.value })}>
                  {GAMEMODES.map(([v, l]) => (
                    <option key={v} value={v}>
                      {l}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label>视距（view-distance）</label>
                <input className="txt" type="text" inputMode="numeric" value={mc.view_distance} onChange={(e) => patchMc({ view_distance: e.target.value })} />
              </div>
              <div className="field">
                <label>其他选项</label>
                <div className="chk-col">
                  <label className="chk" title="开启后只有正版账号能进入">
                    <input type="checkbox" checked={mc.online_mode} onChange={(e) => patchMc({ online_mode: e.target.checked })} />
                    <span>正版验证（online-mode）</span>
                  </label>
                  <label className="chk" title="vined 启动时自动启动该服务">
                    <input type="checkbox" checked={mc.autostart} onChange={(e) => patchMc({ autostart: e.target.checked })} />
                    <span>随守护进程自动启动</span>
                  </label>
                  <label className="chk">
                    <input type="checkbox" checked={mc.start_after} onChange={(e) => patchMc({ start_after: e.target.checked })} />
                    <span>安装完成后立即启动</span>
                  </label>
                </div>
              </div>
            </div>

            <label className="chk eula-chk">
              <input type="checkbox" checked={mc.accept_eula} onChange={(e) => patchMc({ accept_eula: e.target.checked })} />
              <span>
                我已阅读并同意 Minecraft 最终用户许可协议（EULA），允许自动写入 <code>eula=true</code>
              </span>
            </label>

            {loader === 'arclight' && (
              <div className="warn-box">
                Arclight 首次启动时需要从 NeoForge 仓库下载依赖，国内网络可能较慢甚至失败；失败时先看日志，多试几次即可。已装好 NeoForge 的运行目录可以直接把已有 store 资产拷贝过来。
              </div>
            )}

            <div className="card-foot">
              <button className="btn primary" disabled={submitting} onClick={submitMc}>
                {submitting ? '正在提交…' : '开始安装并创建服务'}
              </button>
            </div>
          </section>
        </>
      )}

      {/* ---------------- VineChat ---------------- */}
      {kind === 'vinechat' && (
        <section className="card">
          <h3>
            登记 VineChat 服务
            <span className="hint">不重新下载程序，只把已有服务端收进 VineNode 托管</span>
          </h3>
          <div className="form-grid">
            <div className="field">
              <label>服务标识（ID）</label>
              <input className="txt" type="text" value={vc.id} onChange={(e) => setVc({ ...vc, id: e.target.value.toLowerCase() })} />
            </div>
            <div className="field">
              <label>显示名称</label>
              <input className="txt" type="text" value={vc.name} onChange={(e) => setVc({ ...vc, name: e.target.value })} />
            </div>
            <div className="field span-2">
              <label>程序目录（包含 bin\vinechat-server.exe）</label>
              <input className="txt" type="text" value={vc.dir} onChange={(e) => setVc({ ...vc, dir: e.target.value })} />
              {env && (
                <span className={`hint ${env.dirs.vinechat.exists ? '' : 'warn-text'}`}>
                  {env.dirs.vinechat.exists ? `已在该目录找到服务端程序：${env.dirs.vinechat.path}` : `默认位置未找到服务端：${env.dirs.vinechat.path}\bin\vinechat-server.exe`}
                </span>
              )}
            </div>
            <div className="field">
              <label>端口</label>
              <input className="txt" type="text" inputMode="numeric" value={vc.port} onChange={(e) => setVc({ ...vc, port: e.target.value })} />
            </div>
            <div className="field">
              <label>数据目录（留空 = 程序目录下 data）</label>
              <input className="txt" type="text" value={vc.data_dir} placeholder="C:\VineTurtleStudio\VineChat\data" onChange={(e) => setVc({ ...vc, data_dir: e.target.value })} />
            </div>
            <div className="field span-2">
              <label>异地备份目录（可选，-backup-offsite）</label>
              <input className="txt" type="text" value={vc.backup_dir} onChange={(e) => setVc({ ...vc, backup_dir: e.target.value })} />
            </div>
            <div className="field">
              <label>其他选项</label>
              <div className="chk-col">
                <label className="chk">
                  <input type="checkbox" checked={vc.autostart} onChange={(e) => setVc({ ...vc, autostart: e.target.checked })} />
                  <span>随守护进程自动启动</span>
                </label>
                <label className="chk">
                  <input type="checkbox" checked={vc.start_after} onChange={(e) => setVc({ ...vc, start_after: e.target.checked })} />
                  <span>登记完成后立即启动</span>
                </label>
              </div>
            </div>
          </div>
          <div className="card-foot">
            <button className="btn primary" disabled={submitting} onClick={submitVc}>
              登记服务
            </button>
          </div>
        </section>
      )}

      {/* ---------------- FileBridge ---------------- */}
      {kind === 'filebridge' && (
        <section className="card">
          <h3>
            登记 FileBridge 服务
            <span className="hint">用 Node 运行目录下的 server.js</span>
          </h3>
          <div className="form-grid">
            <div className="field">
              <label>服务标识（ID）</label>
              <input className="txt" type="text" value={fb.id} onChange={(e) => setFb({ ...fb, id: e.target.value.toLowerCase() })} />
            </div>
            <div className="field">
              <label>显示名称</label>
              <input className="txt" type="text" value={fb.name} onChange={(e) => setFb({ ...fb, name: e.target.value })} />
            </div>
            <div className="field span-2">
              <label>程序目录（包含 server.js）</label>
              <input className="txt" type="text" value={fb.dir} onChange={(e) => setFb({ ...fb, dir: e.target.value })} />
              {env && (
                <span className={`hint ${env.dirs.filebridge.exists ? '' : 'warn-text'}`}>
                  {env.dirs.filebridge.exists ? `已在该目录找到 server.js：${env.dirs.filebridge.path}` : `默认位置未找到 server.js：${env.dirs.filebridge.path}`}
                </span>
              )}
            </div>
            <div className="field span-2">
              <label>Node 可执行文件（留空 = 自动探测）</label>
              <input className="txt" type="text" value={fb.node} placeholder={env?.node?.path ?? '自动探测'} onChange={(e) => setFb({ ...fb, node: e.target.value })} />
              <span className="hint">{env?.node ? `已探测到 Node ${env.node.version}：${env.node.path}` : '没有探测到 Node.js'}</span>
            </div>
            <div className="field">
              <label>健康检查端口（留空 = 读取 config.json）</label>
              <input className="txt" type="text" inputMode="numeric" value={fb.port} placeholder="8787" onChange={(e) => setFb({ ...fb, port: e.target.value })} />
            </div>
            <div className="field">
              <label>其他选项</label>
              <div className="chk-col">
                <label className="chk">
                  <input type="checkbox" checked={fb.autostart} onChange={(e) => setFb({ ...fb, autostart: e.target.checked })} />
                  <span>随守护进程自动启动</span>
                </label>
                <label className="chk">
                  <input type="checkbox" checked={fb.start_after} onChange={(e) => setFb({ ...fb, start_after: e.target.checked })} />
                  <span>登记完成后立即启动</span>
                </label>
              </div>
            </div>
          </div>
          <div className="card-foot">
            <button className="btn primary" disabled={submitting} onClick={submitFb}>
              登记服务
            </button>
          </div>
        </section>
      )}

      {/* ---------------- Custom ---------------- */}
      {kind === 'custom' && (
        <section className="card">
          <h3>登记自定义进程</h3>
          <div className="form-grid">
            <div className="field">
              <label>服务标识（ID）</label>
              <input className="txt" type="text" value={cu.id} onChange={(e) => setCu({ ...cu, id: e.target.value.toLowerCase() })} />
            </div>
            <div className="field">
              <label>显示名称</label>
              <input className="txt" type="text" value={cu.name} onChange={(e) => setCu({ ...cu, name: e.target.value })} />
            </div>
            <div className="field span-2">
              <label>工作目录</label>
              <input className="txt" type="text" value={cu.dir} placeholder="C:\VineTurtleStudio\..." onChange={(e) => setCu({ ...cu, dir: e.target.value })} />
            </div>
            <div className="field span-2">
              <label>程序（完整路径，或工作目录内的相对路径）</label>
              <input className="txt" type="text" value={cu.program} placeholder="C:\Windows\System32\PING.EXE" onChange={(e) => setCu({ ...cu, program: e.target.value })} />
            </div>
            <div className="field span-3">
              <label>启动参数（每行一个）</label>
              <textarea className="txt area" rows={3} value={cu.args_text} onChange={(e) => setCu({ ...cu, args_text: e.target.value })} />
            </div>
            <div className="field">
              <label>端口（可选，用于健康检查）</label>
              <input className="txt" type="text" inputMode="numeric" value={cu.port} onChange={(e) => setCu({ ...cu, port: e.target.value })} />
            </div>
            <div className="field">
              <label>就绪日志标记（可选，出现即视为启动成功）</label>
              <input className="txt" type="text" value={cu.startup_pattern} placeholder="例如 Done (" onChange={(e) => setCu({ ...cu, startup_pattern: e.target.value })} />
            </div>
            <div className="field">
              <label>停止命令（可选，通过标准输入发送）</label>
              <input className="txt" type="text" value={cu.stop_command} placeholder="例如 stop / exit" onChange={(e) => setCu({ ...cu, stop_command: e.target.value })} />
            </div>
            <div className="field">
              <label>其他选项</label>
              <div className="chk-col">
                <label className="chk">
                  <input type="checkbox" checked={cu.autostart} onChange={(e) => setCu({ ...cu, autostart: e.target.checked })} />
                  <span>随守护进程自动启动</span>
                </label>
                <label className="chk">
                  <input type="checkbox" checked={cu.start_after} onChange={(e) => setCu({ ...cu, start_after: e.target.checked })} />
                  <span>登记完成后立即启动</span>
                </label>
              </div>
            </div>
          </div>
          <div className="card-foot">
            <button className="btn primary" disabled={submitting} onClick={submitCu}>
              登记服务
            </button>
          </div>
        </section>
      )}
    </div>
  );
}