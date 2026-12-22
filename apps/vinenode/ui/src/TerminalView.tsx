import { useEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { api, getRconConfig, LogLine, RconConfig, rconCall } from './api';

type Props = {
  serviceId: string;
  kind: string;
  running: boolean;
  /** 认领到的外部进程：能看日志，但没法写 stdin */
  external?: boolean;
  onNotice: (msg: string) => void;
};

/** Minecraft 常用指令，省得每次手敲；都是纯文本进 stdin，和手打完全等价。 */
const MC_QUICK: { label: string; line: string; hint: string }[] = [
  { label: '玩家列表', line: 'list', hint: '列出在线玩家与延迟' },
  { label: '保存世界', line: 'save-all flush', hint: '立即写盘，备份前建议先执行' },
  { label: '关闭自动保存', line: 'save-off', hint: '做冷备份时临时关闭' },
  { label: '打开自动保存', line: 'save-on', hint: '备份完成后记得打开' },
  { label: 'TPS', line: 'tps', hint: 'Arclight / Paper 才有这个命令' },
  { label: '白名单开', line: 'whitelist on', hint: '只允许白名单内玩家进入' },
  { label: '白名单关', line: 'whitelist off', hint: '允许任意正版玩家进入' },
];

function paint(text: string): string {
  // xterm renders ANSI; tint stderr / echoed input / lifecycle markers.
  if (text.startsWith('[stderr]')) return `\x1b[31m${text}\x1b[0m`;
  if (text.startsWith('> ')) return `\x1b[36m${text}\x1b[0m`;
  if (text.startsWith('--- ')) return `\x1b[33m${text}\x1b[0m`;
  return text;
}

export default function TerminalView({ serviceId, kind, running, external, onNotice }: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const [input, setInput] = useState('');
  const [history, setHistory] = useState<string[]>([]);
  const histIdx = useRef<number>(-1);
  const inputRef = useRef<HTMLInputElement>(null);
  const [rconCfg, setRconCfg] = useState<RconConfig | null>(null);

  // 外部进程没有 stdin，但若服务器开了 RCON 仍可以发命令：定期读取 server.properties 里的 RCON 设置
  useEffect(() => {
    let alive = true;
    const load = async () => {
      const c = await getRconConfig(serviceId);
      if (alive) setRconCfg(c);
    };
    void load();
    const t = window.setInterval(() => void load(), 8000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [serviceId, running]);

  const rconUsable = !!external && !!rconCfg?.enabled;
  const canSend = running || rconUsable;

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    host.innerHTML = '';

    const term = new Terminal({
      convertEol: true,
      cursorBlink: false,
      disableStdin: true,
      fontSize: 13,
      fontFamily: 'Consolas, "Cascadia Mono", "Microsoft YaHei Mono", monospace',
      scrollback: 10000,
      theme: { background: '#0b1220', foreground: '#d7e0ea', cursor: '#0b1220' },
    });
    termRef.current = term;
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    try {
      fit.fit();
    } catch {
      /* container not laid out yet */
    }
    const ro = new ResizeObserver(() => {
      try {
        fit.fit();
      } catch {
        /* ignore */
      }
    });
    ro.observe(host);

    let seq = 0;
    let alive = true;
    const write = (lines: LogLine[]) => {
      for (const l of lines) term.writeln(paint(l.text));
    };

    (async () => {
      const res = await api.logs(serviceId, { lines: 500 });
      if (!alive) return;
      if (res.ok && res.data) {
        write(res.data.lines ?? []);
        seq = res.data.next ?? 0;
      }
    })();

    const timer = window.setInterval(async () => {
      const res = await api.logs(serviceId, { after: seq });
      if (!alive || !res.ok || !res.data) return;
      const next = res.data.next ?? seq;
      if (next < seq) {
        // daemon restarted and sequence reset
        seq = 0;
        return;
      }
      write(res.data.lines ?? []);
      seq = next;
    }, 350);

    return () => {
      alive = false;
      termRef.current = null;
      window.clearInterval(timer);
      ro.disconnect();
      term.dispose();
    };
  }, [serviceId]);

  /** 发给服务：运行中走 stdin；外部进程 + 已开 RCON 走远程控制台 */
  const dispatch = async (line: string): Promise<boolean> => {
    if (running) {
      const res = await api.send(serviceId, line);
      if (!res.ok) {
        onNotice(res.error ?? '发送失败');
        return false;
      }
      return true;
    }
    if (rconUsable && rconCfg) {
      const term = termRef.current;
      term?.writeln(`\x1b[36m> ${line}  \x1b[90m（RCON）\x1b[0m`);
      const r = await rconCall(rconCfg.port, rconCfg.password, line);
      if (!r.ok) {
        onNotice(r.error ?? 'RCON 发送失败');
        term?.writeln(`\x1b[31m[RCON] ${r.error ?? '失败'}\x1b[0m`);
        return false;
      }
      if (r.output) {
        for (const l of r.output.split(/\r?\n/)) term?.writeln(`\x1b[90m${l}\x1b[0m`);
      }
      return true;
    }
    onNotice(external ? '外部进程没有输入管道；在「配置」里把 enable-rcon 设为 true 并重启后，可用 RCON 发命令' : '服务未运行，启动后再发送');
    return false;
  };

  const submit = async () => {
    const line = input.trim();
    if (!line) return;
    const ok = await dispatch(line);
    if (!ok) return;
    setHistory((h) => [...h.slice(-99), line]);
    histIdx.current = -1;
    setInput('');
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      void submit();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (history.length === 0) return;
      const idx = histIdx.current < 0 ? history.length - 1 : Math.max(0, histIdx.current - 1);
      histIdx.current = idx;
      setInput(history[idx]);
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (histIdx.current < 0) return;
      const idx = histIdx.current + 1;
      if (idx >= history.length) {
        histIdx.current = -1;
        setInput('');
      } else {
        histIdx.current = idx;
        setInput(history[idx]);
      }
    }
  };

  const sendLine = async (line: string) => {
    await dispatch(line);
  };

  return (
    <div className="terminal-wrap">
      {kind === 'mc-java' && (
        <div className="quick-bar">
          <span className="quick-label">快捷指令</span>
          {MC_QUICK.map((q) => (
            <button
              key={q.line}
              className="chip"
              title={canSend ? q.hint : external ? '外部进程无法发送指令（可在配置里开启 RCON）' : '服务未运行，启动后可用'}
              disabled={!canSend}
              onClick={() => void sendLine(q.line)}
            >
              {q.label}
            </button>
          ))}
          {rconUsable && <span className="chip on">RCON 远程控制台已连接</span>}
        </div>
      )}
      <div className="terminal-host" ref={hostRef} onClick={() => inputRef.current?.focus()} />
      <div className="terminal-input">
        <span className="prompt">›</span>
        <input
          ref={inputRef}
          value={input}
          placeholder={
            running
              ? '输入命令后回车，发送到服务 stdin（↑/↓ 翻历史）'
              : rconUsable
                ? '外部进程：通过 RCON 发送命令（↑/↓ 翻历史）'
                : external
                  ? '外部进程：只能查看输出；在配置里开启 RCON 后可发命令'
                  : '服务未运行，启动后可发送命令'
          }
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={onKeyDown}
          spellCheck={false}
          autoComplete="off"
        />
        <button onClick={() => void submit()} disabled={!input.trim() || !canSend}>
          发送
        </button>
      </div>
    </div>
  );
}