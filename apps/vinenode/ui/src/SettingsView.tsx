import { useCallback, useEffect, useMemo, useState } from 'react';
import { api, GlobalSettings } from './api';

type Props = { onNotice: (msg: string) => void };

const EMPTY: GlobalSettings = {
  backup_recheck_enabled: true,
  backup_recheck_days: 7,
  cloud_enabled: false,
  cloud_url: '',
  cloud_username: '',
  cloud_password: '',
  cloud_keep: 5,
  update_check_hours: 24,
};

export default function SettingsView({ onNotice }: Props) {
  const [cfg, setCfg] = useState<GlobalSettings | null>(null);
  const [draft, setDraft] = useState<GlobalSettings>(EMPTY);
  const [showPass, setShowPass] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);

  const load = useCallback(async () => {
    const r = await api.globalSettings();
    if (r.ok && r.data) {
      const c = r.data as GlobalSettings;
      setCfg(c);
      setDraft(c);
    } else {
      onNotice(r.error ?? '读取全局设置失败');
    }
  }, [onNotice]);

  useEffect(() => {
    void load();
  }, [load]);

  const dirtyFields = useMemo(() => {
    if (!cfg) return [] as (keyof GlobalSettings)[];
    return (Object.keys(draft) as (keyof GlobalSettings)[]).filter((k) => draft[k] !== cfg[k]);
  }, [cfg, draft]);

  const save = async () => {
    setSaving(true);
    const r = await api.setGlobalSettings({
      backup_recheck_enabled: draft.backup_recheck_enabled,
      backup_recheck_days: Number(draft.backup_recheck_days) || 7,
      cloud_enabled: draft.cloud_enabled,
      cloud_url: draft.cloud_url.trim(),
      cloud_username: draft.cloud_username.trim(),
      cloud_password: draft.cloud_password,
      cloud_keep: Number(draft.cloud_keep) || 0,
      update_check_hours: Number(draft.update_check_hours) || 0,
    });
    setSaving(false);
    if (r.ok && r.data) {
      const c = r.data as GlobalSettings;
      setCfg(c);
      setDraft(c);
      onNotice('全局设置已保存，立即生效');
    } else {
      onNotice(r.error ?? '保存失败');
    }
  };

  const testCloud = async () => {
    setTesting(true);
    const r = await api.cloudTest({
      cloud_url: draft.cloud_url.trim(),
      cloud_username: draft.cloud_username.trim(),
      cloud_password: draft.cloud_password,
    });
    setTesting(false);
    if (r.ok && r.data) onNotice(`WebDAV ${r.data.message ?? '连接成功'}`);
    else onNotice(r.error ?? '连接失败');
  };

  return (
    <div className="page">
      <section className="card">
        <h3>
          旧备份定时复检
          <span className="hint">守护后台自动执行，不用一直开着窗口</span>
        </h3>
        <div className="form-grid">
          <div className="field">
            <label>开启定时复检</label>
            <label className="chk">
              <input
                type="checkbox"
                checked={draft.backup_recheck_enabled}
                onChange={(e) => setDraft({ ...draft, backup_recheck_enabled: e.target.checked })}
              />
              <span>{draft.backup_recheck_enabled ? '开启：隔一段时间把旧备份重新完整校验一遍' : '关闭：只保留每次备份后的自动校验和手动「校验」'}</span>
            </label>
            <span className="hint">
              守护每 10 分钟看一次，把距上次校验超过下面天数（或从没校验过）的备份重新逐条 CRC 校验、核对清单；未通过会写日志并发 Webhook 通知。每次校验的结果会记在备份列表里。
            </span>
          </div>
          <div className="field">
            <label>复检周期（天）</label>
            <input
              className="txt"
              type="number"
              min={1}
              max={90}
              value={draft.backup_recheck_days}
              onChange={(e) => setDraft({ ...draft, backup_recheck_days: Math.max(1, Math.min(90, Number(e.target.value) || 7)) })}
            />
            <span className="hint">同一份备份在这段时间内校验过就不再重复校验（1–90 天，默认 7 天）</span>
          </div>
        </div>
      </section>

      <section className="card">
        <h3>
          WebDAV 云备份
          <span className="hint">每次备份完成后自动上传一份到远端，多一份异地保障</span>
        </h3>
        <div className="form-grid">
          <div className="field span-2">
            <label>开启云备份</label>
            <label className="chk">
              <input type="checkbox" checked={draft.cloud_enabled} onChange={(e) => setDraft({ ...draft, cloud_enabled: e.target.checked })} />
              <span>{draft.cloud_enabled ? '开启：手动 / 定时 / 重启前 / 每日任务备份完成后都会上传' : '关闭（只保留本机与异地目录副本）'}</span>
            </label>
            <span className="hint">
              支持坚果云、Nextcloud、群晖、Alist 等标准 WebDAV 服务。上传失败不影响本地备份，只在日志和提示里标出；远端文件同名覆盖。
            </span>
          </div>
          <div className="field span-2">
            <label>WebDAV 目录地址</label>
            <input
              className="txt"
              type="text"
              placeholder="https://dav.jianguoyun.com/dav/VineNode"
              value={draft.cloud_url}
              spellCheck={false}
              onChange={(e) => setDraft({ ...draft, cloud_url: e.target.value })}
            />
            <span className="hint">到文件夹一级即可，备份会上传到「这个地址/备份文件名」；目录需要先在网盘里建好</span>
          </div>
          <div className="field">
            <label>用户名</label>
            <input
              className="txt"
              type="text"
              autoComplete="off"
              placeholder="坚果云填邮箱，群晖填 DSM 账号"
              value={draft.cloud_username}
              onChange={(e) => setDraft({ ...draft, cloud_username: e.target.value })}
            />
          </div>
          <div className="field">
            <label>
              密码 / 应用密码
              <button className="link-btn" onClick={() => setShowPass((v) => !v)}>
                {showPass ? '隐藏' : '显示'}
              </button>
            </label>
            <input
              className="txt"
              type={showPass ? 'text' : 'password'}
              autoComplete="off"
              placeholder={draft.cloud_password_set ? '已设置（留空不改）' : '应用密码'}
              value={draft.cloud_password}
              onFocus={(e) => {
                if (draft.cloud_password_set && draft.cloud_password === '••••••••') {
                  e.currentTarget.select();
                }
              }}
              onChange={(e) => setDraft({ ...draft, cloud_password: e.target.value })}
            />
            <span className="hint">只保存在本机 data\settings.toml；不点「显示」时界面上是掩码，点保存时不改动已存的密码</span>
          </div>
          <div className="field">
            <label>远端保留份数</label>
            <input
              className="txt"
              type="number"
              min={0}
              max={200}
              value={draft.cloud_keep}
              onChange={(e) => setDraft({ ...draft, cloud_keep: Math.max(0, Math.min(200, Number(e.target.value) || 0)) })}
            />
            <span className="hint">上传后按文件名保留最新 N 份，更早的远端 world-*.zip 会被自动删除；0 表示不清理远端（建议同时保留 5 份以上）</span>
          </div>
        </div>
        <div className="card-foot">
          {dirtyFields.length > 0 && <span className="dirty">已修改 {dirtyFields.length} 项</span>}
          <button className="btn" disabled={dirtyFields.length === 0 || saving} onClick={() => cfg && setDraft(cfg)}>
            放弃
          </button>
          <button className="btn" disabled={testing || saving || !draft.cloud_url.trim()} onClick={() => void testCloud()}>
            {testing ? '测试中…' : '测试连接'}
          </button>
        </div>
      </section>

      <section className="card">
        <h3>
          更新检测
          <span className="hint">后台自动检查 MC 服务端与插件 / 模组是否有新版本</span>
        </h3>
        <div className="form-grid">
          <div className="field span-2">
            <label>检测间隔（小时）</label>
            <input
              className="txt"
              type="number"
              min={0}
              max={168}
              value={draft.update_check_hours}
              onChange={(e) => setDraft({ ...draft, update_check_hours: Math.max(0, Math.min(168, Number(e.target.value) || 0)) })}
            />
            <span className="hint">
              0–168 小时（默认 24）。到点后 vined 自动为每个 MC 服务检查：Paper / 原版服务端对比官方最新版，Arclight 对比 GitHub Releases，插件 / 模组按 sha1 在 Modrinth 核对。发现可更新且和上次通知的情况不同，会写日志并发 Webhook 通知（需在上方「通知」页配好 Webhook）。每个服务的检测结果在它自己的「更新」标签页随时可看、可手动刷新。
            </span>
          </div>
        </div>
      </section>

      <div className="settings-foot">
        <span className="hint">设置保存在本机 data\settings.toml，保存后立即生效，无需重启 vined。</span>
        <button className="btn primary" disabled={dirtyFields.length === 0 || saving} onClick={() => void save()}>
          {saving ? '保存中…' : '保存设置'}
        </button>
      </div>
    </div>
  );
}