//! Known `server.properties` fields with Chinese labels, grouped for the config page.
//! Unknown keys still show up (under "其他"), they just don't get a label or a typed editor.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "options", rename_all = "lowercase")]
pub enum FieldKind {
    Bool,
    Int,
    Str,
    Enum(&'static [&'static str]),
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldMeta {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub kind: FieldKind,
    pub desc: &'static str,
    pub restart: bool,
}

macro_rules! f {
    ($key:literal, $label:literal, $group:expr, $kind:expr, $restart:expr, $desc:literal) => {
        FieldMeta { key: $key, label: $label, group: $group, kind: $kind, desc: $desc, restart: $restart }
    };
}

const G_GEN: &str = "常规";
const G_WORLD: &str = "世界";
const G_PERF: &str = "性能";
const G_NET: &str = "网络与管理";
const G_ADV: &str = "高级";

pub static SCHEMA: &[FieldMeta] = &[
    // 常规
    f!("motd", "服务器描述 (MOTD)", G_GEN, FieldKind::Str, false, "服务器列表里显示的一句话"),
    f!("max-players", "最大玩家数", G_GEN, FieldKind::Int, false, "同时在线的玩家上限"),
    f!("difficulty", "难度", G_GEN, FieldKind::Enum(&["peaceful", "easy", "normal", "hard"]), false, "和平 / 简单 / 普通 / 困难"),
    f!("gamemode", "默认游戏模式", G_GEN, FieldKind::Enum(&["survival", "creative", "adventure", "spectator"]), false, "新玩家进入时的模式"),
    f!("force-gamemode", "强制游戏模式", G_GEN, FieldKind::Bool, false, "每次进服都重置为默认游戏模式"),
    f!("hardcore", "极限模式", G_GEN, FieldKind::Bool, false, "死亡后变为旁观者"),
    f!("pvp", "允许 PVP", G_GEN, FieldKind::Bool, false, "玩家之间能否互相伤害"),
    f!("pause-when-empty-seconds", "空服暂停秒数", G_GEN, FieldKind::Int, false, "0 = 不暂停。非 0 时空服达到该秒数后服务端会暂停，强烈建议保持 0"),
    f!("player-idle-timeout", "挂机踢出分钟数", G_GEN, FieldKind::Int, false, "0 = 不踢出"),
    f!("white-list", "启用白名单", G_GEN, FieldKind::Bool, false, "只有白名单里的玩家能进服"),
    f!("enforce-whitelist", "强制白名单", G_GEN, FieldKind::Bool, false, "踢出不在白名单里的已在线玩家"),
    f!("online-mode", "正版验证", G_GEN, FieldKind::Bool, true, "关闭后允许离线（非正版）客户端进入"),
    f!("enforce-secure-profile", "要求安全聊天签名", G_GEN, FieldKind::Bool, false, "开启后未签名聊天会被拒绝，离线服建议关闭"),
    f!("allow-flight", "允许飞行", G_GEN, FieldKind::Bool, false, "允许带飞行插件或模组的玩家飞"),
    f!("allow-nether", "允许下界", G_GEN, FieldKind::Bool, false, "是否开启下界维度"),
    f!("spawn-monsters", "生成怪物", G_GEN, FieldKind::Bool, false, "是否生成敌对生物"),
    f!("enable-command-block", "启用命令方块", G_GEN, FieldKind::Bool, false, ""),
    f!("hide-online-players", "隐藏在线玩家列表", G_GEN, FieldKind::Bool, false, ""),
    f!("enable-status", "服务器列表可见", G_GEN, FieldKind::Bool, false, "关闭后服务器列表显示为离线"),
    f!("require-resource-pack", "强制资源包", G_GEN, FieldKind::Bool, false, "玩家必须接受资源包才能进服"),
    f!("resource-pack", "资源包地址", G_GEN, FieldKind::Str, false, "资源包的 HTTP 下载地址，可留空"),
    f!("resource-pack-prompt", "资源包提示语", G_GEN, FieldKind::Str, false, ""),

    // 世界
    f!("level-name", "世界目录名", G_WORLD, FieldKind::Str, true, "默认 world"),
    f!("level-seed", "世界种子", G_WORLD, FieldKind::Str, true, "只对新世界生效，留空为随机"),
    f!("level-type", "世界类型", G_WORLD, FieldKind::Str, true, "minecraft:normal 等"),
    f!("generate-structures", "生成结构", G_WORLD, FieldKind::Bool, true, "村庄、神殿等结构"),
    f!("max-world-size", "世界边界", G_WORLD, FieldKind::Int, true, "半径，单位方块"),
    f!("spawn-protection", "出生点保护半径", G_WORLD, FieldKind::Int, false, "0 = 关闭，非 OP 不能在这里破坏方块"),
    f!("function-permission-level", "函数权限等级", G_WORLD, FieldKind::Enum(&["1", "2", "3", "4"]), false, "数据包函数默认权限等级"),

    // 性能
    f!("view-distance", "视距", G_PERF, FieldKind::Int, false, "发给客户端的区块半径，8–12 比较稳"),
    f!("simulation-distance", "模拟距离", G_PERF, FieldKind::Int, false, "实际运算的区块半径，越大越吃 CPU"),
    f!("entity-broadcast-range-percentage", "实体广播范围 %", G_PERF, FieldKind::Int, false, ""),
    f!("max-tick-time", "单 tick 超时毫秒", G_PERF, FieldKind::Int, false, "-1 表示关闭看门狗，卡顿被误杀时可改为 -1"),
    f!("network-compression-threshold", "网络压缩阈值", G_PERF, FieldKind::Int, false, "包大小超过该字节数才压缩，-1 关闭"),
    f!("rate-limit", "数据包限速", G_PERF, FieldKind::Int, false, "每秒允许的超额数据包数，0 = 关闭"),
    f!("sync-chunk-writes", "同步写入区块", G_PERF, FieldKind::Bool, false, "关闭可减少卡顿，崩溃时更容易丢区块"),
    f!("use-native-transport", "启用原生传输优化", G_PERF, FieldKind::Bool, false, "Linux 上的 epoll 优化，Windows 上作用不大"),
    f!("region-file-compression", "区域文件压缩", G_PERF, FieldKind::Enum(&["deflate", "lz4", "none"]), true, "lz4 更快但较新版本才支持"),

    // 网络与管理
    f!("server-port", "服务器端口", G_NET, FieldKind::Int, true, "默认 25565；樱花穿透本地端口要与此一致"),
    f!("server-ip", "监听地址", G_NET, FieldKind::Str, true, "留空 = 监听所有网卡"),
    f!("enable-query", "启用 Query 协议", G_NET, FieldKind::Bool, true, "第三方工具查询服务器状态"),
    f!("query.port", "Query 端口", G_NET, FieldKind::Int, true, ""),
    f!("enable-rcon", "启用 RCON", G_NET, FieldKind::Bool, true, "远程控制台协议；备份需要 save-off 时有用"),
    f!("rcon.port", "RCON 端口", G_NET, FieldKind::Int, true, ""),
    f!("rcon.password", "RCON 密码", G_NET, FieldKind::Str, true, "开启 RCON 时必填"),
    f!("enable-jmx-monitoring", "启用 JMX 监控", G_NET, FieldKind::Bool, true, ""),
    f!("accepts-transfers", "接受跨服转移", G_NET, FieldKind::Bool, true, ""),
    f!("log-ips", "日志记录 IP", G_NET, FieldKind::Bool, false, "关闭后日志里不出现玩家 IP"),
    f!("prevent-proxy-connections", "阻止代理连接", G_NET, FieldKind::Bool, false, "开启后只允许 ISP 校验通过的直连"),

    // 高级
    f!("broadcast-console-to-ops", "控制台输出发给 OP", G_ADV, FieldKind::Bool, false, ""),
    f!("broadcast-rcon-to-ops", "RCON 输出发给 OP", G_ADV, FieldKind::Bool, false, ""),
    f!("op-permission-level", "OP 权限等级", G_ADV, FieldKind::Enum(&["1", "2", "3", "4"]), false, ""),
    f!("max-chained-neighbor-updates", "连锁方块更新上限", G_ADV, FieldKind::Int, false, "-1 = 不限制"),
    f!("text-filtering-config", "聊天过滤配置", G_ADV, FieldKind::Str, false, ""),
];

pub fn meta_for(key: &str) -> Option<&'static FieldMeta> {
    SCHEMA.iter().find(|m| m.key == key)
}

pub fn group_order() -> &'static [&'static str] {
    &[G_GEN, G_WORLD, G_PERF, G_NET, G_ADV]
}