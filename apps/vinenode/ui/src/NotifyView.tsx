import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, NotifyConfig } from './api';

type Props = { onNotice: (msg: string) => void };

const EMPTY: NotifyConfig = {
  enabled: false,
  webhook_url: '',
  webhook_kind: 'auto',
  notify_players: false,
};

const KIND_LABEL: Record<string, string> = {
  auto: '自动识别（按地址判断企业微信 / 钉钉 / 飞书）',
  wecom: '企业微信 群机器人',
  dingtalk: '钉钉 群机器人',
  feishu: '飞书 群机器人',
};

export default function NotifyView({ onNotice }: Props) {
  const [cfg, setCfg] = useState<NotifyConfig | null>(null);
  const [draft, setDraft] = useState<NotifyConfig>(EMPTY);
  const [showUrl, setShowUrl] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);

  const load = useCallback(async () => {
    const r = await api.notifyConfig();
    if (r.ok && r.data) {
      const c = r.data as NotifyConfig;
      setCfg(c);
      setDraft(c);
    } else {
      onNotice(r.error ?? '读取通知设置失败');
    }
  }, [onNotice]);

  useEffect(() => {
    void load();
  }, [load]);

  const dirtyFields = useMemo(() => {
    if (!cfg) return [] as (keyof NotifyConfig)[];
    return (Object.keys(draft) as (keyof NotifyConfig)[]).filter((k) => draft[k] !== cfg[k]);
  }, [cfg, draft]);

  const save = async () => {
    setSaving(true);
    const r = await api.setNotifyConfig({
      enabled: draft.enabled,
      webhook_url: draft.webhook_url.trim(),
      webhook_kind: draft.webhook_kind,
      notify_players: draft.notify_players,
    });
    setSaving(false);
    if (r.ok && r.data) {
      const c = r.data as NotifyConfig;
      setCfg(c);
      setDraft(c);
      onNotice(draft.enabled ? '通知设置已保存，事件会推送到 Webhook' : '通知设置已保存（当前关闭）');
    } else {
      onNotice(r.error ?? '保存失败');
    }
  };

  const sendTest = async () => {
    if (dirtyFields.length > 0) {
      onNotice('有未保存的修改，请先保存再发送测试');
      return;
    }
    setTesting(true);
    const r = await api.notifyTest();
    setTesting(false);
    onNotice(r.ok ? '测试通知已发送，请查看群消息' : r.error ?? '发送失败');
  };

  return (
    <div className="page">
      <section className="card">
        <h3>
          离线通知（Webhook）
          <span className="hint">由 vined 守护直接发送，VineNode 窗口没开也能收到</span>
        </h3>
        <div className="form-grid">
          <div className="field">
            <label>开启离线通知</label>
            <label className="chk">
              <input type="checkbox" checked={draft.enabled} onChange={(e) => setDraft({ ...draft, enabled: e.target.checked })} />
              <span>{draft.enabled ? '开启：服务异常、备份失败、卡顿等事件推送到群机器人' : '关闭（只能在 VineNode 开着时看桌面通知）'}</span>
            </label>
            <span className="hint">崩溃 / 熔断 / 外部进程退出 / 疑似卡死 / 低 TPS / 高 MSPT / 定时与重启前备份失败时会各推一条</span>
          </div>
          <div className="field">
            <label>推送玩家进出服</label>
            <label className="chk">
              <input type="checkbox" checked={draft.notify_players} onChange={(e) => setDraft({ ...draft, notify_players: e.target.checked })} />
              <span>{draft.notify_players ? '开启：有人加入 / 离开服务器时推送一条' : '关闭：只推服务异常类事件'}</span>
            </label>
            <span className="hint">进服、退服各一条，玩家多的时候会比较吵，按需打开</span>
          </div>
          <div className="field span-2">
            <label>
              Webhook 地址
              <button className="link-btn" onClick={() => setShowUrl((v) => !v)}>
                {showUrl ? '隐藏' : '显示'}
              </button>
            </label>
            <input
              className="txt"
              type={showUrl ? 'text' : 'password'}
              placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…"
              value={draft.webhook_url}
              autoComplete="off"
              onChange={(e) => setDraft({ ...draft, webhook_url: e.target.value })}
            />
            <span className="hint">在群机器人里复制 Webhook 地址粘贴过来；只保存在本机 data\notify.toml，不会写进日志或提交到代码仓库</span>
          </div>
          <div className="field">
            <label>机器人类型</label>
            <select className="txt" value={draft.webhook_kind} onChange={(e) => setDraft({ ...draft, webhook_kind: e.target.value })}>
              {Object.entries(KIND_LABEL).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
            <span className="hint">一般保持「自动识别」即可；识别不了时按企业微信格式发送</span>
          </div>
        </div>
        <div className="card-foot">
          {dirtyFields.length > 0 && <span className="dirty">已修改 {dirtyFields.length} 项</span>}
          <button className="btn" disabled={dirtyFields.length === 0 || saving} onClick={() => cfg && setDraft(cfg)}>
            放弃
          </button>
          <button className="btn" disabled={testing || saving || !cfg?.webhook_url} onClick={() => void sendTest()}>
            {testing ? '发送中…' : '发送测试通知'}
          </button>
          <button className="btn primary" disabled={dirtyFields.length === 0 || saving} onClick={() => void save()}>
            {saving ? '保存中…' : '保存设置'}
          </button>
        </div>
      </section>

      <section className="card">
        <h3>
          怎么拿 Webhook 地址
          <span className="hint">任选一个群机器人，把地址填到上面</span>
        </h3>
        <div className="sub-block">
          <div className="kv">
            <span>企业微信</span>
            <b>群聊 → 右上角「…」→ 添加群机器人 → 新创建一个 → 复制 Webhook 地址</b>
          </div>
          <div className="kv">
            <span>钉钉</span>
            <b>群设置 → 机器人 → 添加机器人 → 自定义 → 安全设置选「自定义关键词」并填 VineNode → 复制 Webhook 地址</b>
          </div>
          <div className="kv">
            <span>飞书</span>
            <b>群设置 → 群机器人 → 添加机器人 → 自定义机器人 → 复制 Webhook 地址</b>
          </div>
          <div className="hint">消息标题统一以「【VineNode】」开头；钉钉若设了关键词校验，关键词填 VineNode 即可通过。</div>
        </div>
      </section>
    </div>
  );
}