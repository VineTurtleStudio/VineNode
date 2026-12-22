//! Network overview: Cloudflare DNS zone, SRV consistency, SakuraFrp tunnel
//! and DDNS public-IP comparison. All calls are blocking; the daemon runs them
//! on a blocking thread.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// 主域名（Cloudflare zone 名）
    pub domain: String,
    pub zone_id: String,
    pub api_token: String,
    /// 玩家用的 MC 域名，例如 mc.grapeleafi.top
    pub mc_host: String,
    /// SRV 记录名（在 zone 内），例如 _minecraft._tcp.mc
    pub srv_name: String,
    /// SRV 记录里的目标主机（樱花隧道的远端节点）
    pub srv_target: String,
    pub srv_port: u16,
    /// 樱花隧道 ID（仅展示）
    pub tunnel_id: u64,
    /// MC 本地端口
    pub local_port: u16,
    /// 需要 DDNS 同步的 A 记录名
    pub ddns_record: String,
    /// 守护后台定时比对公网 IP 并自动更新 A 记录
    pub ddns_auto: bool,
    /// 自动同步间隔（分钟，1–1440）
    pub ddns_interval_mins: u64,
    /// 多洞 SRV 自动调度：由 vined 按隧道健康状态维护 _minecraft._tcp 下的多条 SRV 记录
    pub srv_auto: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            domain: "grapeleafi.top".into(),
            zone_id: String::new(),
            api_token: String::new(),
            mc_host: "mc.grapeleafi.top".into(),
            srv_name: "_minecraft._tcp.mc".into(),
            srv_target: "frp-net.com".into(),
            srv_port: 19029,
            tunnel_id: 0,
            local_port: 25565,
            ddns_record: "mc.grapeleafi.top".into(),
            ddns_auto: false,
            ddns_interval_mins: 10,
            srv_auto: false,
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("network.toml")
}

pub fn load_or_init(data_dir: &Path) -> NetworkConfig {
    let p = config_path(data_dir);
    let exists = p.is_file();
    let mut cfg = std::fs::read_to_string(&p)
        .ok()
        .and_then(|raw| toml::from_str::<NetworkConfig>(&raw).ok())
        .unwrap_or_default();
    // 首次运行（或密钥还是空的）：尝试从本机现有的 ddns 配置导入（避免把密钥写进源码）
    if cfg.api_token.trim().is_empty() || cfg.zone_id.trim().is_empty() {
        if fill_from_legacy(&mut cfg) {
            let _ = save(data_dir, &cfg);
        } else if !exists {
            let _ = save(data_dir, &cfg);
        }
    }
    cfg
}

fn fill_from_legacy(cfg: &mut NetworkConfig) -> bool {
    let legacy = Path::new(r"C:\VineTurtleStudio\MinecraftServer\ddns\config.json");
    let Ok(raw) = std::fs::read_to_string(legacy) else { return false };
    let raw = raw.trim_start_matches('\u{feff}');
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return false };
    let mut changed = false;
    let mut take = |dst: &mut String, key: &str| {
        if dst.trim().is_empty() {
            if let Some(s) = v[key].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                *dst = s;
                changed = true;
            }
        }
    };
    take(&mut cfg.api_token, "apiToken");
    take(&mut cfg.zone_id, "zoneId");
    take(&mut cfg.domain, "zoneName");
    take(&mut cfg.ddns_record, "recordName");
    take(&mut cfg.mc_host, "recordName");
    changed
}

pub fn save(data_dir: &Path, cfg: &NetworkConfig) -> Result<(), String> {
    let _ = std::fs::create_dir_all(data_dir);
    let p = config_path(data_dir);
    let body = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&p, body).map_err(|e| format!("写入 {} 失败: {e}", p.display()))
}

pub fn apply_patch(data_dir: &Path, patch: &Value) -> Result<NetworkConfig, String> {
    let mut cfg = load_or_init(data_dir);
    let obj = patch.as_object().ok_or("patch 必须是对象")?;
    for (k, v) in obj {
        let s = || v.as_str().map(|x| x.trim().to_string()).unwrap_or_default();
        match k.as_str() {
            "domain" => cfg.domain = s(),
            "zone_id" => cfg.zone_id = s(),
            "api_token" => cfg.api_token = s(),
            "mc_host" => cfg.mc_host = s(),
            "srv_name" => cfg.srv_name = s(),
            "srv_target" => cfg.srv_target = s(),
            "srv_auto" => cfg.srv_auto = v.as_bool().unwrap_or_else(|| v.as_str().map(|x| x == "true" || x == "1").unwrap_or(false)),
            "ddns_record" => cfg.ddns_record = s(),
            "ddns_auto" => cfg.ddns_auto = v.as_bool().unwrap_or_else(|| v.as_str().map(|x| x == "true" || x == "1").unwrap_or(false)),
            "ddns_interval_mins" => {
                let n = v
                    .as_u64()
                    .or_else(|| v.as_str().and_then(|x| x.trim().parse::<u64>().ok()))
                    .ok_or("ddns_interval_mins 非法")?;
                if !(1..=1440).contains(&n) {
                    return Err("自动同步间隔必须在 1–1440 分钟之间".into());
                }
                cfg.ddns_interval_mins = n;
            }
            "srv_port" => cfg.srv_port = v.as_u64().and_then(|n| u16::try_from(n).ok()).or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())).ok_or("srv_port 非法")?,
            "local_port" => cfg.local_port = v.as_u64().and_then(|n| u16::try_from(n).ok()).or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())).ok_or("local_port 非法")?,
            "tunnel_id" => cfg.tunnel_id = v.as_u64().or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())).ok_or("tunnel_id 非法")?,
            _ => {}
        }
    }
    save(data_dir, &cfg)?;
    Ok(cfg)
}

pub fn config_json(data_dir: &Path) -> Value {
    serde_json::to_value(load_or_init(data_dir)).unwrap_or(Value::Null)
}

// ---------- HTTP helpers ----------

fn cf_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .user_agent("VineNode/0.2 (+https://grapeleafi.top)")
        .build()
}

fn cf_error(v: &Value) -> String {
    let msgs: Vec<String> = v["errors"]
        .as_array()
        .map(|a| a.iter().filter_map(|e| e["message"].as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    if msgs.is_empty() {
        "Cloudflare 返回失败".into()
    } else {
        msgs.join("；")
    }
}

pub(crate) fn cf_call(cfg: &NetworkConfig, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    if cfg.api_token.trim().is_empty() {
        return Err("尚未配置 Cloudflare API Token".into());
    }
    if cfg.zone_id.trim().is_empty() {
        return Err("尚未配置 Zone ID".into());
    }
    let url = format!("https://api.cloudflare.com/client/v4{path}");
    let req = cf_agent()
        .request(method, &url)
        .set("Authorization", &format!("Bearer {}", cfg.api_token.trim()));
    let res = match body {
        Some(b) => req.send_json(b),
        None => req.call(),
    };
    match res {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| format!("解析 Cloudflare 响应失败: {e}"))?;
            if v["success"].as_bool() == Some(true) {
                Ok(v)
            } else {
                Err(cf_error(&v))
            }
        }
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text).ok().map(|v| cf_error(&v)).unwrap_or_else(|| format!("HTTP {code}"));
            Err(format!("Cloudflare: {msg}"))
        }
        Err(e) => Err(format!("请求 Cloudflare 失败: {e}")),
    }
}

pub(crate) fn simplify_records(v: &Value) -> Vec<Value> {
    v["result"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let data = &r["data"];
            json!({
                "id": r["id"], "name": r["name"], "type": r["type"], "content": r["content"],
                "proxied": r["proxied"], "ttl": r["ttl"],
                "priority": data["priority"], "weight": data["weight"], "port": data["port"], "target": data["target"],
            })
        })
        .collect()
}

pub(crate) fn norm(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn fqdn(cfg: &NetworkConfig, name: &str) -> String {
    let n = norm(name);
    let d = norm(&cfg.domain);
    if n == d || n.ends_with(&format!(".{d}")) || d.is_empty() {
        n
    } else {
        format!("{n}.{d}")
    }
}

fn proc_running(image: &str) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains(&image.to_ascii_lowercase()),
        Err(_) => false,
    }
}

fn tcp_open(host: &str, port: u16, timeout: Duration) -> bool {
    let addrs = match (host, port).to_socket_addrs() {
        Ok(a) => a.collect::<Vec<SocketAddr>>(),
        Err(_) => return false,
    };
    for addr in addrs.into_iter().take(2) {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return true;
        }
    }
    false
}

pub fn public_ip() -> Result<String, String> {
    let agent = cf_agent();
    let urls = ["https://ipv4.icanhazip.com", "https://api.ipify.org", "https://ifconfig.me/ip"];
    let mut last = String::new();
    for u in urls {
        match agent.get(u).call() {
            Ok(r) => {
                let mut s = String::new();
                if r.into_reader().take(64).read_to_string(&mut s).is_ok() {
                    let ip = s.trim().to_string();
                    if ip.parse::<std::net::Ipv4Addr>().is_ok() {
                        return Ok(ip);
                    }
                    last = format!("{u} 返回了意外的内容");
                }
            }
            Err(e) => last = format!("{u}: {e}"),
        }
    }
    Err(format!("无法获取公网 IP（{last}）"))
}

// ---------- status ----------

pub fn status(data_dir: &Path) -> Value {
    let cfg = load_or_init(data_dir);
    let cf = cloudflare_status(&cfg);
    let records: Vec<Value> = cf
        .as_ref()
        .ok()
        .and_then(|v| v["records"].as_array().cloned())
        .unwrap_or_default();

    // SakuraFrp
    let frpc = proc_running("frpc.exe");
    let sakura_service = proc_running("SakuraFrpService.exe");
    let local_port_open = tcp_open("127.0.0.1", cfg.local_port, Duration::from_millis(1200));
    let target = format!("{}:{}", cfg.srv_target, cfg.srv_port);
    let remote_ok = tcp_open(&cfg.srv_target, cfg.srv_port, Duration::from_millis(3500));

    // DDNS
    let ip = public_ip();
    let ddns_fqdn = fqdn(&cfg, &cfg.ddns_record);
    let a_record = records
        .iter()
        .find(|r| r["type"] == "A" && norm(r["name"].as_str().unwrap_or("")) == ddns_fqdn)
        .cloned();

    // 站点可达性（只查主域名）
    let apex_status: Value = match cf_agent().get(&format!("https://{}", cfg.domain)).call() {
        Ok(r) => json!({"url": format!("https://{}", cfg.domain), "ok": true, "status": r.status()}),
        Err(ureq::Error::Status(code, _)) => json!({"url": format!("https://{}", cfg.domain), "ok": code < 500, "status": code}),
        Err(e) => json!({"url": format!("https://{}", cfg.domain), "ok": false, "error": e.to_string()}),
    };

    let connect_addr = if cfg.srv_name.trim().is_empty() { format!("{}:{}", cfg.mc_host, cfg.local_port) } else { cfg.mc_host.clone() };

    json!({
        "config_file": config_path(data_dir).display().to_string(),
        "domain": cfg.domain,
        "mc_host": cfg.mc_host,
        "srv_auto": cfg.srv_auto,
        "connect": {
            "address": connect_addr,
            "srv": if cfg.srv_name.is_empty() { Value::Null } else { json!({"name": fqdn(&cfg, &cfg.srv_name), "target": cfg.srv_target, "port": cfg.srv_port}) },
            "hint": if cfg.srv_name.is_empty() { "没有配置 SRV 记录：玩家需要填写 地址:端口" } else { "玩家在游戏里添加服务器时只填域名，端口留空（由 SRV 记录指向隧道）" },
        },
        "cloudflare": match cf {
            Ok(v) => v,
            Err(e) => json!({"ok": false, "error": e}),
        },
        "sakura": {
            "frpc_running": frpc,
            "service_running": sakura_service,
            "tunnel_id": cfg.tunnel_id,
            "target": target,
            "target_reachable": remote_ok,
            "local_port": cfg.local_port,
            "local_port_open": local_port_open,
            "tunnel_up": remote_ok && frpc,
        },
        "ddns": {
            "record": ddns_fqdn,
            "public_ip": ip.as_ref().ok().cloned(),
            "record_ip": a_record.as_ref().and_then(|r| r["content"].as_str()).map(|s| s.to_string()),
            "match": match (&ip, &a_record) {
                (Ok(ip), Some(r)) => r["content"].as_str() == Some(ip.as_str()),
                _ => false,
            },
            "error": ip.as_ref().err().cloned(),
        },
        "http": [apex_status],
    })
}

fn cloudflare_status(cfg: &NetworkConfig) -> Result<Value, String> {
    let zone = cf_call(cfg, "GET", &format!("/zones/{}", cfg.zone_id), None)?;
    let zr = &zone["result"];
    let rec = cf_call(cfg, "GET", &format!("/zones/{}/dns_records?per_page=100", cfg.zone_id), None)?;
    let records = simplify_records(&rec);

    let want_srv = fqdn(cfg, &cfg.srv_name);
    let srv_rec = records
        .iter()
        .find(|r| r["type"] == "SRV" && norm(r["name"].as_str().unwrap_or("")) == want_srv)
        .cloned();
    let srv_match = srv_rec.as_ref().map(|r| {
        r["port"].as_u64() == Some(cfg.srv_port as u64)
            && r["target"].as_str().map(|t| norm(t) == norm(&cfg.srv_target)).unwrap_or(false)
    });

    Ok(json!({
        "ok": true,
        "zone": {
            "name": zr["name"], "status": zr["status"], "plan": zr["plan"]["name"],
            "nameservers": zr["name_servers"],
        },
        "records": records,
        "srv": {
            "name": want_srv,
            "expected": {"target": cfg.srv_target, "port": cfg.srv_port},
            "record": srv_rec,
            "match": srv_match,
        },
    }))
}

// ---------- SRV apply (one-click fix) ----------

/// 按当前网络设置把 SRV 记录写入 Cloudflare：没有就新建，参数不一致就改成设置里的目标与端口。
pub fn apply_dns(data_dir: &Path) -> Result<Value, String> {
    let cfg = load_or_init(data_dir);
    let want = fqdn(&cfg, &cfg.srv_name);
    if cfg.srv_name.trim().is_empty() {
        return Err("还没有填写 SRV 记录名（例如 _minecraft._tcp.mc）".into());
    }
    if cfg.srv_target.trim().is_empty() || cfg.srv_target.chars().any(|c| c.is_whitespace()) {
        return Err("SRV 目标主机为空或包含空格".into());
    }
    if cfg.srv_port == 0 {
        return Err("SRV 目标端口不能为 0".into());
    }
    let rec = cf_call(&cfg, "GET", &format!("/zones/{}/dns_records?per_page=100&type=SRV&name={want}", cfg.zone_id), None)?;
    let existing = simplify_records(&rec)
        .into_iter()
        .find(|r| r["type"] == "SRV" && norm(r["name"].as_str().unwrap_or("")) == want);
    let data = json!({"type": 1, "priority": 0, "weight": 5, "port": cfg.srv_port, "target": cfg.srv_target});
    match existing {
        Some(r) => {
            let same = r["port"].as_u64() == Some(cfg.srv_port as u64)
                && r["target"].as_str().map(|t| norm(t) == norm(&cfg.srv_target)).unwrap_or(false);
            if same {
                return Ok(json!({
                    "changed": false, "record": want, "target": cfg.srv_target, "port": cfg.srv_port,
                    "message": format!("SRV 记录已一致：{want} → {}:{}，无需修改", cfg.srv_target, cfg.srv_port)
                }));
            }
            let id = r["id"].as_str().unwrap_or("").to_string();
            cf_call(
                &cfg,
                "PATCH",
                &format!("/zones/{}/dns_records/{id}", cfg.zone_id),
                Some(json!({"type": "SRV", "name": want, "data": data, "ttl": 1})),
            )?;
            Ok(json!({
                "changed": true, "record": want, "target": cfg.srv_target, "port": cfg.srv_port,
                "previous": {"target": r["target"], "port": r["port"]},
                "message": format!("SRV 记录已修正为 {want} → {}:{}", cfg.srv_target, cfg.srv_port)
            }))
        }
        None => {
            let d = norm(&cfg.domain);
            let relative = want.trim_end_matches(&format!(".{d}")).to_string();
            let created = cf_call(
                &cfg,
                "POST",
                &format!("/zones/{}/dns_records", cfg.zone_id),
                Some(json!({"type": "SRV", "name": relative, "data": data, "ttl": 1})),
            )?;
            Ok(json!({
                "changed": true, "created": true, "record": want, "target": cfg.srv_target, "port": cfg.srv_port,
                "record_id": created["result"]["id"],
                "message": format!("已新建 SRV 记录：{want} → {}:{}", cfg.srv_target, cfg.srv_port)
            }))
        }
    }
}

// ---------- DDNS sync ----------

pub fn ddns_sync(data_dir: &Path) -> Result<Value, String> {
    let cfg = load_or_init(data_dir);
    let ip = public_ip()?;
    let target = fqdn(&cfg, &cfg.ddns_record);
    let rec = cf_call(&cfg, "GET", &format!("/zones/{}/dns_records?per_page=100&type=A&name={target}", cfg.zone_id), None)?;
    let existing = simplify_records(&rec).into_iter().find(|r| norm(r["name"].as_str().unwrap_or("")) == target);
    match existing {
        Some(r) => {
            if r["content"].as_str() == Some(ip.as_str()) {
                Ok(json!({"changed": false, "ip": ip, "record": target, "record_id": r["id"], "message": format!("A 记录已经是 {ip}，无需修改")}))
            } else {
                let id = r["id"].as_str().unwrap_or("").to_string();
                cf_call(
                    &cfg,
                    "PATCH",
                    &format!("/zones/{}/dns_records/{id}", cfg.zone_id),
                    Some(json!({"type": "A", "name": target, "content": ip, "ttl": 60, "proxied": false})),
                )?;
                Ok(json!({"changed": true, "ip": ip, "record": target, "record_id": id, "previous": r["content"], "message": format!("A 记录已更新为 {ip}")}))
            }
        }
        None => {
            let relative = target.trim_end_matches(&format!(".{}", norm(&cfg.domain))).to_string();
            let created = cf_call(
                &cfg,
                "POST",
                &format!("/zones/{}/dns_records", cfg.zone_id),
                Some(json!({"type": "A", "name": relative, "content": ip, "ttl": 60, "proxied": false})),
            )?;
            Ok(json!({"changed": true, "created": true, "ip": ip, "record": target, "record_id": created["result"]["id"], "message": format!("已新建 A 记录指向 {ip}")}))
        }
    }
}
// ---------- DDNS 自动同步（守护后台） ----------

/// 守护启动时拉起：每 30 秒看一次设置，到了间隔就比对公网 IP，变了才更新 Cloudflare 的 A 记录。
pub fn ddns_auto_loop(data_dir: PathBuf) {
    tokio::spawn(async move {
        let mut last: Option<std::time::Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let cfg = load_or_init(&data_dir);
            if !cfg.ddns_auto || cfg.api_token.trim().is_empty() || cfg.zone_id.trim().is_empty() || cfg.ddns_record.trim().is_empty() {
                last = None;
                continue;
            }
            let interval = Duration::from_secs(cfg.ddns_interval_mins.clamp(1, 1440) * 60);
            if last.map(|t| t.elapsed() >= interval).unwrap_or(true) {
                last = Some(std::time::Instant::now());
                let dir = data_dir.clone();
                let res = tokio::task::spawn_blocking(move || ddns_sync(&dir)).await.unwrap_or_else(|e| Err(format!("task failed: {e}")));
                match res {
                    Ok(v) => {
                        if v["changed"].as_bool() == Some(true) {
                            let msg = v["message"].as_str().unwrap_or("").to_string();
                            crate::supervisor::log_daemon(&data_dir, &format!("[ddns] 公网 IP 变化，已自动同步：{msg}"));
                            crate::supervisor::audit(&data_dir, "network", &format!("ddns auto sync: {msg}"));
                        }
                    }
                    Err(e) => {
                        crate::supervisor::log_daemon(&data_dir, &format!("[ddns] 自动同步失败：{e}"));
                    }
                }
            }
        }
    });
}