import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, BuilderJob, EnvProbe, LoaderInfo, LoadersData, McVersionsData, portBusy, ServiceStatus } from './api';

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

/** 小白模式的玩法预设：对应服务端加载器 */
const PLAY_PRESETS: { id: 'vanilla' | 'paper' | 'fabric'; title: string; desc: string; tag?: string }[] = [
  { id: 'paper', title: '插件服', desc: '性能好、支持插件，服主最常用', tag: '推荐' },
  { id: 'vanilla', title: '原版生存', desc: '纯净原版，和朋友原样联机' },
  { id: 'fabric', title: '模组服', desc: 'Fabric 内核，可加模组' },
];

/** 小白模式的内存预设 */
const MEM_PRESETS: { label: string; xmx: string; xms: string }[] = [
  { label: '2 GB · 2–3 人小服', xmx: '2G', xms: '1G' },
  { label: '4 GB · 4–6 人（推荐）', xmx: '4G', xms: '2G' },
  { label: '8 GB · 10 人左右', xmx: '8G', xms: '4G' },
  { label: '12 GB · 大型模组/插件服', xmx: '12G', xms: '6G' },
];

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
  const [mcMode, setMcMode] = useState<'simple' | 'advanced' | 'import'>('simple');
  // ---- import existing server dir ----
  const [imp, setImp] = useState({ dir: '', id: '', name: '', jar: '', port: '', xms: '2G', xmx: '4G', java: '', eula: false, autostart: false, start: false });
  const [impScan, setImpScan] = useState<any | null>(null);
  const [impBusy, setImpBusy] = useState(false);
  const [impError, setImpError] = useState('');
  const scanImport = async () => {
    setImpBusy(true);
    setImpError('');
    const r = await api.importScan(imp.dir.trim());
    setImpBusy(false);
    if (!r.ok || !r.data) {
      setImpScan(null);
      setImpError(r.error ?? '扫描失败');
      return;
    }
    const d = r.data;
    setImpScan(d);
    setImp((prev) => ({
      ...prev,
      id: d.suggest_id ?? '',
      name: d.suggest_name ?? '',
      jar: d.jar ?? '',
      port: String(d.port ?? 25565),
      java: '',
    }));
  };
  const submitImport = async () => {
    setImpBusy(true);
    setImpError('');
    const r = await api.importService({
      id: imp.id.trim(),
      name: imp.name.trim(),
      dir: imp.dir.trim(),
      jar: imp.jar,
      port: Number(imp.port) || 25565,
      xms: imp.xms,
      xmx: imp.xmx,
      java: imp.java,
      eula: imp.eula,
      autostart: imp.autostart,
      start_after: imp.start,
    });
    setImpBusy(false);
    if (!r.ok) {
      setImpError(r.error ?? '导入失败');
      return;
    }
    onNotice(`已导入服务「${imp.name || imp.id}」，可在服务页查看`);
    onDone();
  };
  const [services, setServices] = useState<ServiceStatus[]>([]);
  const [simple, setSimple] = useState<{ name: string; play: 'vanilla' | 'paper' | 'fabric'; mem: number; eula: boolean }>({
    name: '',
    play: 'paper',
    mem: 1,
    eula: false,
  });

  useEffect(() => {
    void (async () => {
      const r = await api.status();
      if (r.ok && Array.isArray(r.data)) setServices(r.data as ServiceStatus[]);
    })();
  }, []);

  const autoId = useMemo(() => {
    const used = new Set(services.map((s) => s.id));
    if (!used.has('mc')) return 'mc';
    for (let i = 2; i < 100; i++) if (!used.has(`mc${i}`)) return `mc${i}`;
    return 'mc';
  }, [services]);

  const autoPort = useMemo(() => {
    const used = new Set(services.map((s) => s.port).filter((p): p is number => p != null));
    let p = 25565;
    while (used.has(p)) p++;
    return p;
  }, [services]);

  // 预览与实际安装共用的空闲端口：跳过其他服务已登记的端口，也跳过被本机进程占用的端口
  const [suggestedPort, setSuggestedPort] = useState<number | null>(null);
  useEffect(() => {
    if (kind !== 'mc') return;
    let alive = true;
    void (async () => {
      let p = autoPort;
      for (let i = 0; i < 50; i++) {
        const takenByService = services.some((s) => s.port === p);
        if (!takenByService && !(await portBusy(p))) break;
        p++;
      }
      if (alive) setSuggestedPort(p);
    })();
    return () => {
      alive = false;
    };
  }, [autoPort, services, kind]);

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

  // 简易模式：玩法预设直接对应加载器；该加载器不可用时保留自动选择的结果
  useEffect(() => {
    if (mcMode !== 'simple' || !loaders) return;
    const hit = loaders.find((l) => l.id === simple.play && l.available);
    if (hit) setLoader(hit.id);
  }, [loaders, simple.play, mcMode]);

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

  const simpleLoader = loaders?.find((l) => l.id === loader) ?? null;
  const simpleMem = MEM_PRESETS[simple.mem] ?? MEM_PRESETS[1];
  const simpleChosenJava = javaList.find((j) => j.major >= needJava) ?? javaList[0] ?? null;
  const simpleJavaOk = simpleChosenJava != null && simpleChosenJava.major >= needJava;
  const simpleVersionOptions = useMemo(
    () => (versionsData?.versions ?? []).filter((v) => v.type === 'release'),
    [versionsData],
  );

  /** 小白一键安装：ID、目录、端口、Java、EULA、配置、启动全部自动决定 */
  const submitSimple = async () => {
    setFormError('');
    if (!mcVersion) {
      setFormError('版本列表还在加载，请稍候再试');
      return;
    }
    if (!loader || !simpleLoader?.available) {
      setFormError(`${mcVersion} 暂时没有可用的服务端内核，请换一个游戏版本`);
      return;
    }
    if (!env) {
      setFormError('环境探测还没完成；如果一直失败，请切到高级模式手动填写');
      return;
    }
    if (!simple.eula) {
      setFormError('需要先勾选同意 Minecraft EULA 才能安装');
      return;
    }
    if (!simpleJavaOk) {
      setFormError('');
      // 小白模式：自动先下载缺失的 Java，下载完自动接着安装
      setPendingSimple(true);
      void downloadJava(needJava);
      return;
    }
    if (submitting) return;
    setSubmitting(true);
    // 自动挑端口：既不能是其他已登记服务在用的端口，也不能被本机别的进程占用
    let port = suggestedPort ?? autoPort;
    for (let i = 0; i < 50; i++) {
      const takenByService = services.some((s) => s.port === port);
      if (!takenByService && !(await portBusy(port))) break;
      port++;
    }
    setSubmitting(false);
    const name = simple.name.trim() || '我的世界服务器';
    void startJob({
      kind: 'mc',
      id: autoId,
      name,
      dir: `${env.dirs.mc_root}\\${autoId}`,
      mc_version: mcVersion,
      loader,
      port,
      xms: simpleMem.xms,
      xmx: simpleMem.xmx,
      motd: `${name} · VineNode`,
      max_players: 20,
      difficulty: 'normal',
      gamemode: 'survival',
      online_mode: true,
      view_distance: 10,
      autostart: true,
      start_after: true,
      accept_eula: true,
      java: simpleChosenJava!.path,
    });
  };

  /** 简易模式点了「一键安装」但缺 Java：记录一下，Java 下载完成后自动继续安装 */
  const [pendingSimple, setPendingSimple] = useState(false);
  useEffect(() => {
    if (!pendingSimple || polling || !simpleJavaOk || !env || !loader || !mcVersion) return;
    setPendingSimple(false);
    void submitSimple();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingSimple, polling, simpleJavaOk, env, loader, mcVersion]);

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

      {/* ---------------- Minecraft（简易模式：小白一键搭建） ---------------- */}
      {kind === 'mc' && mcMode === 'simple' && (
        <section className="card simple-build">
          <h3>
            一键搭建 Minecraft 服务器
            <button className="link-btn" onClick={() => setMcMode('import')}>
              导入已有服务端目录
            </button>
            <button className="link-btn" onClick={() => setMcMode('advanced')}>
              切换到高级模式（自定义端口 / 目录 / 难度 / MOTD 等）
            </button>
          </h3>
          <p className="hint">
            只要选好游戏版本、玩法和内存：服务标识、目录、端口、Java、EULA、基础配置和首次启动都会自动搞定；安装完直接在 VineNode 里托管，不需要碰命令行。
          </p>
          <div className="form-grid">
            <div className="field">
              <label>服务器名字（选填）</label>
              <input className="txt" value={simple.name} placeholder="我的世界服务器" onChange={(e) => setSimple({ ...simple, name: e.target.value })} />
            </div>
            <div className="field">
              <label>游戏版本</label>
              <select value={mcVersion} onChange={(e) => setMcVersion(e.target.value)} disabled={!versionsData}>
                {!versionsData && <option value="">加载版本列表…</option>}
                {simpleVersionOptions.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.id}
                    {v.id === versionsData?.latest?.release ? '（最新正式版）' : ''}
                  </option>
                ))}
              </select>
              <span className="hint">和朋友联机时选和他们一样的版本</span>
            </div>
            <div className="field span-3">
              <label>玩法</label>
              <div className="play-grid">
                {PLAY_PRESETS.map((p) => {
                  const av = loaders?.find((l) => l.id === p.id)?.available;
                  return (
                    <button
                      key={p.id}
                      className={`play-card ${simple.play === p.id ? 'active' : ''} ${av === false ? 'disabled' : ''}`}
                      disabled={av === false}
                      onClick={() => setSimple({ ...simple, play: p.id })}
                    >
                      <span className="play-title">
                        {p.title}
                        {p.tag && <span className="tag tag-dirty">{p.tag}</span>}
                      </span>
                      <span className="play-desc">
                        {p.desc}
                        {av === false ? ' · 该版本暂无此内核' : ''}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
            <div className="field span-2">
              <label>内存大小</label>
              <select value={simple.mem} onChange={(e) => setSimple({ ...simple, mem: parseInt(e.target.value, 10) })}>
                {MEM_PRESETS.map((m, i) => (
                  <option key={m.label} value={i}>
                    {m.label}
                  </option>
                ))}
              </select>
              <span className="hint">按同时在线人数选即可，以后可以在「配置」里改</span>
            </div>
          </div>

          <div className="simple-summary">
            <div>
              将自动完成：安装 <b>{simpleLoader?.label ?? '…'} {mcVersion}</b> → 写入 EULA 与基础配置 → 登记为服务「{autoId}」 → <b>启动并等你进服</b>
            </div>
            <div className="simple-meta">
              <span>
                端口 <b>{suggestedPort ?? autoPort}</b>
              </span>
              <span>
                目录 <span className="mono">{env ? `${env.dirs.mc_root}\\${autoId}` : '探测中…'}</span>
              </span>
              <span>
                内存 <b>{simpleMem.xmx}</b>
              </span>
              <span>
                Java <b>{simpleJavaOk ? `Java ${simpleChosenJava?.major}` : `缺少 Java ${needJava}`}</b>
              </span>
            </div>
          </div>

          {versionsError && <div className="warn-box">版本列表获取失败：{versionsError}（请检查网络后重试）</div>}
          {loadersError && !loadersBusy && <div className="warn-box">加载器查询失败：{loadersError}</div>}
          {!simpleJavaOk && (
            <div className="warn-box">
              这个版本需要 Java {needJava}，本机{javaList.length ? `最高只有 Java ${javaList[0]?.major}` : '没有检测到 Java'}。
              不用另外装：点下面按钮会自动下载 Temurin 运行时（约 45–55 MB），下载完自动继续安装并启动。
              <div className="btn-row" style={{ marginTop: 8 }}>
                <button
                  className="btn primary"
                  onClick={() => {
                    setPendingSimple(true);
                    downloadJava(needJava);
                  }}
                >
                  下载 Java {needJava} 并继续安装
                </button>
              </div>
            </div>
          )}

          <label className="chk eula-chk">
            <input type="checkbox" checked={simple.eula} onChange={(e) => setSimple({ ...simple, eula: e.target.checked })} />
            <span>
              我已阅读并同意 Minecraft 最终用户许可协议（EULA），允许自动写入 <code>eula=true</code>
            </span>
          </label>

          <div className="card-foot">
            <button
              className="btn primary big-btn"
              disabled={submitting || !mcVersion || !loader}
              onClick={() => void submitSimple()}
            >
              {submitting
                ? '正在准备…'
                : simpleJavaOk
                  ? `一键安装并启动${simpleLoader ? `（${simpleLoader.label} ${mcVersion}）` : ''}`
                  : `下载 Java ${needJava} 并一键安装${simpleLoader ? `（${simpleLoader.label} ${mcVersion}）` : ''}`}
            </button>
          </div>
        </section>
      )}

      {/* ---------------- Minecraft：导入已有服务端目录 ---------------- */}
      {kind === 'mc' && mcMode === 'import' && (
        <section className="card import-card">
          <h3>
            导入已有服务端
            <button className="link-btn" onClick={() => setMcMode('simple')}>
              返回简易模式
            </button>
            <button className="link-btn" onClick={() => setMcMode('advanced')}>
              从零新建
            </button>
          </h3>
          <p className="hint">
            目录里已经有搭好的服务端（Paper / Fabric / Forge / Arclight 等）时用这里：自动识别 jar、端口、世界与 Java，只登记进 VineNode，<b>不会改动里面的文件</b>（除非勾选补写缺失的 eula.txt）。
          </p>
          <div className="import-path">
            <input
              className="txt"
              value={imp.dir}
              placeholder="服务端目录，例如 C:\VineTurtleStudio\MinecraftServer"
              onChange={(e) => {
                setImp({ ...imp, dir: e.target.value });
                setImpScan(null);
              }}
            />
            <button className="btn" disabled={impBusy || !imp.dir.trim()} onClick={() => void scanImport()}>
              {impBusy ? '扫描中…' : '扫描目录'}
            </button>
          </div>
          {impError && <div className="warn-box">{impError}</div>}
          {impScan && (
            <>
              <div className="import-facts">
                <div><span>服务端类型</span><b>{impScan.loader}</b></div>
                <div><span>启动 jar</span><b>{impScan.jar ?? '未识别'}</b></div>
                <div><span>游戏版本</span><b>{impScan.mc_version ?? '未知'}</b></div>
                <div><span>监听端口</span><b>{impScan.port}</b></div>
                <div><span>主世界</span><b>{impScan.level_name}</b></div>
                <div><span>目录现状</span><b>{[impScan.worlds?.length ? `${impScan.worlds.length} 个世界` : '无世界', impScan.has_plugins ? '有插件' : '', impScan.has_mods ? '有模组' : ''].filter(Boolean).join(' · ')}</b></div>
                <div><span>EULA</span><b>{impScan.eula_ok ? '已同意' : '未同意'}</b></div>
                <div><span>最低 Java</span><b>Java {impScan.need_java}</b></div>
              </div>
              {impScan.managed_by?.length > 0 && (
                <div className="warn-box">目录 {impScan.dir} 已被服务「{impScan.managed_by.join('、')}」托管，不需要重复导入。</div>
              )}
              {impScan.jars?.length > 1 && (
                <div className="field">
                  <label>选择启动 jar（识别到多个）</label>
                  <select value={imp.jar} onChange={(e) => setImp({ ...imp, jar: e.target.value })}>
                    {impScan.jars.map((j: any) => (
                      <option key={j.name} value={j.name}>
                        {j.name}（{j.kind}，{(j.bytes / 1024 / 1024).toFixed(1)} MB）
                      </option>
                    ))}
                  </select>
                </div>
              )}
              <div className="form-grid">
                <div className="field">
                  <label>服务标识</label>
                  <input className="txt" value={imp.id} onChange={(e) => setImp({ ...imp, id: e.target.value.trim().toLowerCase() })} />
                  <span className="hint">小写字母/数字/-/_，2–24 位</span>
                </div>
                <div className="field">
                  <label>显示名称</label>
                  <input className="txt" value={imp.name} onChange={(e) => setImp({ ...imp, name: e.target.value })} />
                </div>
                <div className="field">
                  <label>监听端口</label>
                  <input className="txt" type="number" min={1} max={65535} value={imp.port} onChange={(e) => setImp({ ...imp, port: e.target.value })} />
                  <span className="hint">需与 server.properties 一致，仅用于健康检查</span>
                </div>
                <div className="field">
                  <label>Java 运行时</label>
                  <select value={imp.java} onChange={(e) => setImp({ ...imp, java: e.target.value })}>
                    <option value="">自动选择满足要求的最新 Java</option>
                    {(impScan.javas ?? []).map((j: any) => (
                      <option key={j.path} value={j.path}>
                        Java {j.major}（{j.version}）{j.ok ? '' : ' · 版本偏低'} — {j.path}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label>初始内存 Xms</label>
                  <input className="txt" value={imp.xms} onChange={(e) => setImp({ ...imp, xms: e.target.value.toUpperCase() })} />
                </div>
                <div className="field">
                  <label>最大内存 Xmx</label>
                  <input className="txt" value={imp.xmx} onChange={(e) => setImp({ ...imp, xmx: e.target.value.toUpperCase() })} />
                </div>
              </div>
              <label className="check-row">
                <input type="checkbox" checked={imp.autostart} onChange={(e) => setImp({ ...imp, autostart: e.target.checked })} />
                <span>VineNode 启动时自动启动这个服务</span>
              </label>
              <label className="check-row">
                <input type="checkbox" checked={imp.start} onChange={(e) => setImp({ ...imp, start: e.target.checked })} />
                <span>导入后立即启动（若该目录已有一个进程在跑，请先停掉，否则会端口冲突）</span>
              </label>
              {!impScan.eula_ok && (
                <label className="check-row">
                  <input type="checkbox" checked={imp.eula} onChange={(e) => setImp({ ...imp, eula: e.target.checked })} />
                  <span>该目录的 eula.txt 尚未同意 EULA，我同意并让 VineNode 补写 eula.txt</span>
                </label>
              )}
              <div className="card-foot">
                <button
                  className="btn primary"
                  disabled={impBusy || !impScan.has_jar || impScan.managed_by?.length > 0 || (!impScan.eula_ok && !imp.eula)}
                  onClick={() => void submitImport()}
                >
                  {impBusy ? '导入中…' : '导入为托管服务'}
                </button>
              </div>
            </>
          )}
        </section>
      )}

      {/* ---------------- Minecraft（高级模式） ---------------- */}
      {kind === 'mc' && mcMode === 'advanced' && (
        <>
          <section className="card">
            <h3>
              版本与加载器
              <button className="link-btn" onClick={() => setMcMode('simple')}>
                返回简易模式
              </button>
              <button className="link-btn" onClick={() => setMcMode('import')}>
                导入已有服务端
              </button>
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