import { useCallback, useEffect, useRef, useState } from 'react';
import { api, getRconConfig, McPing, mcPing, PlayerAction, PlayersData, randomPassword, rconCall, RconConfig, ServiceStatus } from './api';

type Props = {
  service: ServiceStatus;
  onNotice: (msg: string) => void;
  ask: (d: { title: string; body: string; confirmLabel: string; danger?: boolean; onConfirm: () => Promise<void> | void }) => void;
};

const NAME_RE = /^[A-Za-z0-9_]{1,16}$/;

function validIp(s: string): boolean {
  // 简单校验：IPv4 四段 0-255，或含冒号的 IPv6
  if (s.includes(':')) return /^[0-9a-fA-F:]+$/.test(s);
  const parts = s.split('.');
  return parts.length === 4 && parts.every((p) => /^\d{1,3}$/.test(p) && Number(p) <= 255);
}

function parseList(output: string): string[] {
  // 原版 / Paper 的 list 输出：There are 1 of a max of 20 players online: Steve
  // 模组服可能带 "[RCON: ...]" 前缀，取最后一个冒号之后的部分
  const idx = output.lastIndexOf(':');
  if (idx < 0) return [];
  return output
    .slice(idx + 1)
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
}

function fmtCreated(s?: string): string {
  if (!s) return '—';
  // MC 的格式：2026-12-22 10:00:00 +0800
  const m = s.match(/^(\d{4}-\d{2}-\d{2})[ T](\d{2}:\d{2})/);
  return m ? `${m[1]} ${m[2]}` : s;
}

export default function PlayersView({ service, onNotice, ask }: Props) {
  const [data, setData] = useState<PlayersData | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [ping, setPing] = useState<McPing | null>(null);

  const [wlName, setWlName] = useState('');
  const [opName, setOpName] = useState('');
  const [opLevel, setOpLevel] = useState(4);
  const [banName, setBanName] = useState('');
  const [banReason, setBanReason] = useState('');
  const [ipAddr, setIpAddr] = useState('');
  const [ipReason, setIpReason] = useState('');
  const [rconCfg, setRconCfg] = useState<RconConfig | null>(null);
  const [online, setOnline] = useState<string[]>([]);
  const [selectedPlayer, setSelectedPlayer] = useState('');
  const [msg, setMsg] = useState('');
  const [rconTick, setRconTick] = useState(0);

  const running = service.pid != null && service.status !== 'external';
  const consoleOk = service.status === 'running' && service.pid != null;

  const reloadRcon = useCallback(async () => {
    const c = await getRconConfig(service.id);
    setRconCfg(c);
  }, [service.id]);

  useEffect(() => {
    void reloadRcon();
    const t = window.setInterval(() => void reloadRcon(), 8000);
    return () => window.clearInterval(t);
  }, [reloadRcon, running]);

  // 运行中且开了 RCON：每 5 秒用 list 命令拿在线名单
  const onlineBusyRef = useRef(false);
  useEffect(() => {
    if (!running || !rconCfg?.enabled) {
      setOnline([]);
      return;
    }
    let alive = true;
    const tick = async () => {
      if (onlineBusyRef.current) return;
      onlineBusyRef.current = true;
      const r = await rconCall(rconCfg.port, rconCfg.password, 'list');
      onlineBusyRef.current = false;
      if (!alive) return;
      if (r.ok) {
        const names = parseList(r.output);
        setOnline(names);
        setSelectedPlayer((cur) => (cur && names.includes(cur) ? cur : names[0] ?? ''));
      } else {
        setOnline([]);
      }
    };
    void tick();
    const t = window.setInterval(() => void tick(), 5000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [running, rconCfg?.enabled, rconCfg?.port, rconCfg?.password, rconTick]);

  /** 一键开启 RCON：随机密码写入 server.properties，然后询问是否立即重启 */
  const enableRcon = async () => {
    setBusy(true);
    const pw = randomPassword(16);
    const res = await api.setProps(service.id, {
      'enable-rcon': 'true',
      'rcon.port': '25575',
      'rcon.password': pw,
      'broadcast-rcon-to-ops': 'false',
    });
    setBusy(false);
    if (!res.ok) {
      onNotice(res.error ?? '开启 RCON 失败');
      return;
    }
    onNotice('已开启 RCON（端口 25575，密码随机生成）。重启服务后生效。');
    await reloadRcon();
    ask({
      title: '启用 RCON 需要重启服务',
      body: 'RCON 设置已写入 server.properties，重启服务后生效。在线玩家会被短暂断开；重启完成后这里会自动显示在线名单。',
      confirmLabel: '立即重启',
      onConfirm: async () => {
        const r = await api.restart(service.id);
        if (!r.ok) onNotice(r.error ?? '重启失败');
        else onNotice('正在重启服务，稍候即可看到在线名单。');
      },
    });
  };

  const sendRaw = async (line: string, okMsg: string) => {
    const res = await api.send(service.id, line);
    if (!res.ok) {
      onNotice(res.error ?? '发送失败');
      return false;
    }
    onNotice(okMsg);
    return true;
  };

  const sendMsg = async () => {
    const text = msg.trim();
    if (!selectedPlayer || !text) return;
    if (await sendRaw(`tell ${selectedPlayer} ${text}`, `已私信 ${selectedPlayer}`)) {
      setMsg('');
      setRconTick((n) => n + 1);
    }
  };

  const broadcast = async () => {
    const text = msg.trim();
    if (!text) {
      onNotice('先在上面的输入框里写公告内容');
      return;
    }
    if (await sendRaw(`say ${text}`, '已发送全服公告')) {
      setMsg('');
      setRconTick((n) => n + 1);
    }
  };

  const askKick = (name: string) => {
    ask({
      title: `踢出玩家 ${name}？`,
      body: '玩家会被断开连接，但可以立即重新进入。要阻止他再进，请使用「封禁」。',
      confirmLabel: '踢出',
      danger: true,
      onConfirm: async () => {
        if (await sendRaw(`kick ${name} Kicked by operator`, `已踢出 ${name}`)) {
          setRconTick((n) => n + 1);
        }
      },
    });
  };

  const askBanOnline = (name: string) => {
    ask({
      title: `封禁在线玩家 ${name}？`,
      body: '该玩家会被踢出并加入封禁名单，之后无法再进入服务器。可以在下方「封禁玩家」里解封。',
      confirmLabel: '封禁',
      danger: true,
      onConfirm: async () => {
        const res = await api.playerAction(service.id, 'ban', name, { reason: 'Banned by an operator' });
        if (!res.ok) onNotice(res.error ?? '封禁失败');
        else onNotice(`已封禁 ${name}`);
        setRconTick((n) => n + 1);
        await load();
      },
    });
  };

  const load = useCallback(async () => {
    const res = await api.players(service.id);
    if (res.ok && res.data) {
      setData(res.data as PlayersData);
      setError('');
    } else {
      setError(res.error ?? '读取玩家列表失败');
    }
  }, [service.id]);

  useEffect(() => {
    void load();
  }, [load]);

  // 运行中定时刷新（服务器自己也会改这些文件，例如刚进服的玩家触发了 whitelist add 的回显）
  useEffect(() => {
    const t = window.setInterval(() => void load(), 5000);
    return () => window.clearInterval(t);
  }, [load]);

  // 服务在跑时顺带 ping 一下，显示实时在线人数
  const pingBusy = useRef(false);
  useEffect(() => {
    let alive = true;
    const tick = async () => {
      if (!running || service.port == null || pingBusy.current) return;
      pingBusy.current = true;
      const p = await mcPing(service.port);
      pingBusy.current = false;
      if (alive) setPing(p);
    };
    void tick();
    const t = window.setInterval(() => void tick(), 5000);
    return () => {
      alive = false;
      window.clearInterval(t);
      setPing(null);
    };
  }, [running, service.port]);

  const act = async (
    action: PlayerAction,
    target: string,
    opts: { level?: number; reason?: string; confirm?: { title: string; body: string; label: string } } = {},
    onDone?: () => void,
  ) => {
    const exec = async () => {
      setBusy(true);
      const res = await api.playerAction(service.id, action, target, { level: opts.level, reason: opts.reason });
      setBusy(false);
      if (!res.ok) {
        onNotice(res.error ?? '操作失败');
        return;
      }
      const via = res.data?.via;
      onNotice(
        via === 'console'
          ? `已发送到服务器控制台：${res.data.command}`
          : `已写入配置文件（服务未运行，下次启动生效）`,
      );
      onDone?.();
      // 控制台命令发出后服务器要过一小会儿才把列表写回 json，稍等再刷新
      if (via === 'console') await new Promise((r) => window.setTimeout(r, 700));
      await load();
    };
    if (opts.confirm) {
      ask({
        title: opts.confirm.title,
        body: opts.confirm.body,
        confirmLabel: opts.confirm.label,
        danger: true,
        onConfirm: exec,
      });
    } else {
      await exec();
    }
  };

  const addWhitelist = () => {
    const n = wlName.trim();
    if (!NAME_RE.test(n)) {
      onNotice('玩家名只能是 1–16 位字母、数字或下划线');
      return;
    }
    void act('whitelist-add', n, {}, () => setWlName(''));
  };

  const addOp = () => {
    const n = opName.trim();
    if (!NAME_RE.test(n)) {
      onNotice('玩家名只能是 1–16 位字母、数字或下划线');
      return;
    }
    void act('op', n, { level: running ? 4 : opLevel }, () => setOpName(''));
  };

  const addBan = () => {
    const n = banName.trim();
    if (!NAME_RE.test(n)) {
      onNotice('玩家名只能是 1–16 位字母、数字或下划线');
      return;
    }
    const reason = banReason.trim();
    void act(
      'ban',
      n,
      {
        reason,
        confirm: {
          title: `封禁玩家 ${n}？`,
          body: `封禁后该玩家将无法进入服务器${reason ? `，原因：${reason}` : ''}。可以随时在下方列表里解封。`,
          label: '封禁',
        },
      },
      () => {
        setBanName('');
        setBanReason('');
      },
    );
  };

  const addBanIp = () => {
    const ip = ipAddr.trim();
    if (!validIp(ip)) {
      onNotice('请填写合法的 IP 地址，例如 192.168.1.10');
      return;
    }
    const reason = ipReason.trim();
    void act(
      'ban-ip',
      ip,
      {
        reason,
        confirm: {
          title: `封禁 IP ${ip}？`,
          body: `该 IP 上的所有玩家都会被拒绝进入${reason ? `，原因：${reason}` : ''}。`,
          label: '封禁 IP',
        },
      },
      () => {
        setIpAddr('');
        setIpReason('');
      },
    );
  };

  return (
    <div className="page players-page">
      {error && <div className="warn-box">{error}</div>}

      {data && (
        <div className="adopt-note">
          {running ? (
            <>
              <b>服务运行中</b>
              这里的操作会作为控制台命令发给服务器，立即生效{data.online_mode ? '' : '。当前是离线模式，UUID 按玩家名计算'}。
              {service.status === 'starting' && ' 服务正在启动，等进入「运行中」再操作。'}
            </>
          ) : (
            <>
              <b>服务未运行</b>
              这里的操作会直接改写服务端目录下的玩家列表文件，下次启动生效。
            </>
          )}
          <span className="path">{data.dir}</span>
        </div>
      )}

      {ping?.ok && (
        <section className="card ping-card">
          <div className="ping-row">
            <div className="ping-main">
              <span className="ping-online">
                {ping.players_online ?? '?'}
                <span className="ping-max"> / {ping.players_max ?? '?'}</span>
              </span>
              <span className="ping-label">在线玩家</span>
            </div>
            <div className="ping-meta">
              {ping.version && <span className="chip on">{ping.version}</span>}
              {ping.latency_ms != null && <span className="chip">{ping.latency_ms} ms</span>}
              {ping.description && <span className="ping-motd">{ping.description}</span>}
            </div>
          </div>
          {ping.sample.length > 0 && (
            <div className="ping-sample">
              在线名单：{ping.sample.join('、')}
            </div>
          )}
        </section>
      )}
      {running && ping && !ping.ok && (
        <div className="hint">
          服务器已启动但还没有响应状态查询{ping.error ? `（${ping.error}）` : ''}，可能还在加载世界。
        </div>
      )}

      {running && (
        <section className="card online-card">
          <h3>
            在线玩家
            <span className="hint">{rconCfg?.enabled ? '通过 RCON 每 5 秒刷新在线名单' : '未启用 RCON，只能看到人数'}</span>
          </h3>
          {!rconCfg?.enabled && (
            <div className="rcon-setup">
              <p className="hint">
                开启远程控制台（RCON）后，这里能实时看到在线名单，并直接对在线玩家发消息、踢出、封禁；外部进程托管时终端也能用 RCON 发命令。
                一键开启会自动写入 <code>enable-rcon=true</code>、端口 25575 和随机密码，重启服务后生效。
              </p>
              <button className="btn primary" disabled={busy} onClick={() => void enableRcon()}>
                一键启用 RCON
              </button>
            </div>
          )}
          {rconCfg?.enabled && (
            <>
              <div className="online-chips">
                {online.length === 0 && <span className="hint">当前没有玩家在线。</span>}
                {online.map((name) => (
                  <button
                    key={name}
                    className={`player-chip ${selectedPlayer === name ? 'active' : ''}`}
                    onClick={() => setSelectedPlayer(name)}
                  >
                    {name}
                  </button>
                ))}
              </div>
              {online.length > 0 && (
                <div className="card-foot online-actions">
                  <div className="field grow">
                    <label>对 {selectedPlayer || '（先选一名在线玩家）'} 发消息</label>
                    <input
                      className="txt"
                      placeholder="输入消息内容，回车或点「私信」发送"
                      value={msg}
                      onChange={(e) => setMsg(e.target.value)}
                      onKeyDown={(e) => e.key === 'Enter' && void sendMsg()}
                    />
                  </div>
                  <button className="btn small primary" disabled={!selectedPlayer || !msg.trim()} onClick={() => void sendMsg()}>
                    私信
                  </button>
                  <button className="btn small" disabled={!msg.trim()} onClick={() => void broadcast()}>
                    全服公告
                  </button>
                  <button className="btn small danger" disabled={!selectedPlayer} onClick={() => askKick(selectedPlayer)}>
                    踢出
                  </button>
                  <button className="btn small danger" disabled={!selectedPlayer} onClick={() => askBanOnline(selectedPlayer)}>
                    封禁
                  </button>
                </div>
              )}
            </>
          )}
        </section>
      )}

      <section className="card">
        <h3>
          白名单 <span className="hint">whitelist.json</span>
        </h3>
        <p className="hint">
          只在 server.properties 的 <code>white-list=true</code> 时生效。正版服务器会自动向 Mojang 查询 UUID。
        </p>
        <div className="card-foot">
          <div className="field">
            <label>玩家名</label>
            <input
              className="txt"
              placeholder="例如 Steve"
              value={wlName}
              onChange={(e) => setWlName(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && addWhitelist()}
            />
          </div>
          <button className="btn primary" disabled={busy} onClick={addWhitelist}>
            加入白名单
          </button>
        </div>
        {data && data.whitelist.length === 0 && <div className="empty">白名单为空。</div>}
        {data && data.whitelist.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>玩家</th>
                <th>UUID</th>
                <th style={{ width: 100 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.whitelist.map((p) => (
                <tr key={p.uuid || p.name}>
                  <td>{p.name}</td>
                  <td className="mono">{p.uuid || '—'}</td>
                  <td>
                    <button
                      className="btn small danger"
                      disabled={busy}
                      onClick={() =>
                        void act('whitelist-remove', p.name, {
                          confirm: {
                            title: `把 ${p.name} 移出白名单？`,
                            body: '如果服务器开启了白名单，该玩家下次进入时会被拒绝。',
                            label: '移出白名单',
                          },
                        })
                      }
                    >
                      移除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      <section className="card">
        <h3>
          管理员（OP） <span className="hint">ops.json</span>
        </h3>
        <p className="hint">
          服务器运行中只能授予默认的 4 级（完整权限）；需要 1–3 级请先停止服务，再在这里设置。
        </p>
        <div className="card-foot">
          <div className="field">
            <label>玩家名</label>
            <input
              className="txt"
              placeholder="例如 Steve"
              value={opName}
              onChange={(e) => setOpName(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && addOp()}
            />
          </div>
          <div className="field">
            <label>权限等级</label>
            <select
              className="txt"
              value={running ? 4 : opLevel}
              disabled={running}
              title={running ? '服务器运行中命令不支持等级参数，只能授予默认的 4 级；需要 1–3 级请先停止服务再设置' : undefined}
              onChange={(e) => setOpLevel(Number(e.target.value))}
            >
              <option value={1}>1 · 可传送、修改出生点</option>
              <option value={2}>2 · 可 kick、ban、/give</option>
              <option value={3}>3 · 可管理玩家与管理命令</option>
              <option value={4}>4 · 完整权限（默认）</option>
            </select>
          </div>
          <button className="btn primary" disabled={busy} onClick={addOp}>
            设为管理员
          </button>
        </div>
        {data && data.ops.length === 0 && <div className="empty">还没有管理员。</div>}
        {data && data.ops.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>玩家</th>
                <th>权限等级</th>
                <th>UUID</th>
                <th style={{ width: 100 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.ops.map((p) => (
                <tr key={p.uuid || p.name}>
                  <td>{p.name}</td>
                  <td>等级 {p.level}</td>
                  <td className="mono">{p.uuid || '—'}</td>
                  <td>
                    <button
                      className="btn small danger"
                      disabled={busy}
                      onClick={() =>
                        void act('deop', p.name, {
                          confirm: {
                            title: `取消 ${p.name} 的管理员权限？`,
                            body: '取消后该玩家不再拥有 OP 命令权限。',
                            label: '取消 OP',
                          },
                        })
                      }
                    >
                      取消 OP
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      <section className="card">
        <h3>
          封禁玩家 <span className="hint">banned-players.json</span>
        </h3>
        <div className="card-foot">
          <div className="field">
            <label>玩家名</label>
            <input
              className="txt"
              placeholder="例如 Griefer"
              value={banName}
              onChange={(e) => setBanName(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && addBan()}
            />
          </div>
          <div className="field grow">
            <label>原因（可选）</label>
            <input className="txt" placeholder="例如 破坏建筑" value={banReason} onChange={(e) => setBanReason(e.target.value)} />
          </div>
          <button className="btn danger" disabled={busy} onClick={addBan}>
            封禁
          </button>
        </div>
        {data && data.banned_players.length === 0 && <div className="empty">没有被封禁的玩家。</div>}
        {data && data.banned_players.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>玩家</th>
                <th>原因</th>
                <th>时间</th>
                <th style={{ width: 100 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.banned_players.map((p) => (
                <tr key={p.uuid || p.name}>
                  <td>{p.name}</td>
                  <td>{p.reason || '—'}</td>
                  <td>{fmtCreated(p.created)}</td>
                  <td>
                    <button
                      className="btn small"
                      disabled={busy}
                      onClick={() => void act('pardon', p.name)}
                    >
                      解封
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      <section className="card">
        <h3>
          封禁 IP <span className="hint">banned-ips.json</span>
        </h3>
        <div className="card-foot">
          <div className="field">
            <label>IP 地址</label>
            <input
              className="txt"
              placeholder="例如 192.168.1.10"
              value={ipAddr}
              onChange={(e) => setIpAddr(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && addBanIp()}
            />
          </div>
          <div className="field grow">
            <label>原因（可选）</label>
            <input className="txt" placeholder="例如 开挂" value={ipReason} onChange={(e) => setIpReason(e.target.value)} />
          </div>
          <button className="btn danger" disabled={busy} onClick={addBanIp}>
            封禁 IP
          </button>
        </div>
        {data && data.banned_ips.length === 0 && <div className="empty">没有被封禁的 IP。</div>}
        {data && data.banned_ips.length > 0 && (
          <table className="tbl">
            <thead>
              <tr>
                <th>IP</th>
                <th>原因</th>
                <th>时间</th>
                <th style={{ width: 100 }}>操作</th>
              </tr>
            </thead>
            <tbody>
              {data.banned_ips.map((b) => (
                <tr key={b.ip}>
                  <td className="mono">{b.ip}</td>
                  <td>{b.reason || '—'}</td>
                  <td>{fmtCreated(b.created)}</td>
                  <td>
                    <button className="btn small" disabled={busy} onClick={() => void act('unban-ip', b.ip)}>
                      解除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      {!consoleOk && running === false && service.status !== 'stopped' && service.status !== 'crashed' && (
        <div className="hint">服务处于「{service.status}」状态，此时的操作会直接写文件。</div>
      )}
    </div>
  );
}