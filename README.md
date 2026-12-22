# VineNode

本机常驻服务的统一托管程序：所有服务跑在一个无窗口的守护进程下，由桌面控制台统一看终端、改配置、启停和查崩溃原因。绿色免安装。

方案文档：`C:\VineTurtleStudio\Docs\VineNode建设方案.md`

## 当前进度

- **0.2.24 已落地**：多洞穿透（第二期）—— 域名多洞接入自动调度。①「多洞穿透」卡片顶部新增「多洞接入域名（自动维护 SRV 记录）」开关：开启后 `vined` 每 5 秒核对各隧道健康状态，把「隧道在线、勾选参与 SRV 调度、权重 > 0、未超过 90% 月流量配额」的隧道作为多条 SRV 记录写到 Cloudflare 的 `_minecraft._tcp.mc`（优先级 10、权重取隧道 weight、TTL 60 秒），掉线 / 被停用 / 配额接近用满的洞自动从 SRV 摘除，恢复后再加回；全部洞都不在线时保留现有记录不动，不会把玩家入口删空。记录集合变化后至少间隔 20 秒才再次写入，另有每 300 秒一次的重同步兜底。未开启时不动域名上任何记录（手动建的多条 SRV 也保持原样），开启后同名 SRV 由 `vined` 统一管理（多余同名记录会被删除）。②卡片内显示记录名、上次同步时间与结果、当前参与调度的洞（含权重）和域名上现有 SRV 列表，并提供「立即同步」按钮；隧道表单新增「参与 SRV 调度」勾选，权重字段改为「调度权重（SRV weight）」，列表行显示「SRV 权重 N / 不参与 SRV」。③协议新增 `srv-auto-set { enabled }`、`srv-auto-sync`，`tunnels-status` 增加 `srv` 字段；`network.toml` 新增 `srv_auto`（默认 false）。④实测（隔离实例 `test-instance`，测试用记录名 `_minecraft._tcp.vinetest`，测完已清理）：两条在线樱花洞按权重 2 / 1 写入，不可达的洞与未勾选调度的洞被排除；停用一条 20 秒内自动删掉对应 SRV，重新启用后自动加回；手动同步提示「已是最新」。
- **M0 已落地**：workspace 骨架、`vined` 守护（单实例命名管道、服务模型 `service.toml`、进程/日志托管、IPC、CLI）
- **M1 部分落地**：状态机、退避重启、失败熔断、维护模式（`auto on|off`）、优雅停止（stdin 停止命令 + 超时强杀）、启动就绪判定（日志标记 / 端口）、退出诊断 JSON、audit 日志、日志落盘
- **M2 已落地**：Tauri 2 控制台 `VineNode.exe` —— 托盘（关窗口只隐藏、退出控制台服务继续跑）、服务列表与状态、内置 xterm 终端（增量拉日志 + 输入行发 stdin + 历史命令）、启动/重启/停止/强制结束/停止并挂起、自动重启开关、危险操作确认弹窗、上次退出摘要；WebView2 数据目录放在 `data\webview`，不写 `%LOCALAPPDATA%`
- **M3 已落地**：`配置` 标签页（运行设置：退出策略 / 自启动 / mc-java 的 Xms·Xmx，直接改 `service.toml` 保留注释；`server.properties` 按中文标签分组表单，未知键归入“其他”原样保留，保存只写改动项并自动留 `.bak-时间` 备份）、`备份` 标签页（世界目录 zip 冷备份、列表、恢复、删除；恢复需先停服，旧世界改名为 `world.before-restore-<时间>`，跳过 `session.lock`）；守护每轮循环从共享配置刷新，改设置无需重启 `vined`
- **M4 已落地**：`网络` 页 —— 玩家连接地址卡片（一键复制）、Cloudflare zone 与 DNS 记录表（可筛选）、SRV 记录与期望值比对、樱花穿透三段探测（frpc 进程 / 隧道远端节点可达 / 本地端口监听）、DDNS 公网 IP 对比与手动同步（更新或新建 A 记录，仅在点击时执行）、主域名 HTTP 可达性；下方可折叠编辑 `data\network.toml`（首次启动自动从旧 `ddns\config.json` 导入 Zone ID 与 Token，密钥只留在本机）
- **M5 已落地**：动态增删服务（`register_service` / `remove-service`，移除只删定义、保留非空备份）、`＋ 新建服务` 向导 —— Minecraft 从零安装（原版 / Paper / Fabric / Arclight，版本清单 900+ 版本按正式版/快照筛选，加载器可用性实时查询，Java 运行时探测与 Temurin 镜像下载，EULA、`server.properties`、`service.toml` 全自动生成，安装后可直接启动）、登记已有 VineChat / FileBridge 目录、登记任意自定义进程；进度条 + 步骤 + 实时日志，任务在后台运行；`VineNode.exe` 启动时若 `vined` 未运行会自动拉起同目录的 `vined.exe daemon`
- **0.2.23 已落地**：①多洞穿透（第一期）—— 「网络」页新增「多洞穿透」卡片：一条隧道 = 一个隧道客户端进程（frpc 等，可选，由 `vined` 托管、退出 5 秒后自动重启）+ 一个 `vined` 本机入口代理（`127.0.0.1:<本机入口端口>` → 目标服务端口），配置存 `data\tunnels.toml`；支持增删改、启停、设带宽上限（上下行各自限速）、月流量配额（GB，自然月归零，用满只拒新连接不断在线玩家）、最大连接数；每 25 秒对远端做 MC Server List Ping 判活，状态分 隧道在线 / 远端不可用 / 客户端已退出 / 降级 / 未启用，并显示延迟与服务器版本；代理侧按隧道统计连接数与当月流量（`data\tunnels-stats.json`，守护重启不丢）。②卡片内附「推荐穿透服务」折叠目录，国内（樱花穿透、OpenFrp、ChmlFrp、NATAPP、cpolar、花生壳）、海外（playit.gg、ngrok）、组网（Tailscale、ZeroTier）各带官网链接，点「用此服务新建」直接带入表单。③说明：一条隧道只对应一个新连接入口，不能让游戏内不断线切换隧道；掉线重连到哪个洞取决于玩家用的地址，VineNode 负责的多洞是各洞独立计数、限速、配额与健康检查，为下一步自动分流 / 自动摘除（Cloudflare SRV 多记录动态权重）打基础。协议新增 `tunnels-status` / `tunnel-save` / `tunnel-delete` / `tunnel-toggle`。
- **0.2.22 已落地**：①MC 服务的「更新」标签页 —— 服务端本体与插件 / 模组一页看全：Paper 读 `version_history.json` / jar 名得到当前构建号，对比 PaperMC API（`fill.papermc.io`）最新构建；原版 Vanilla 对比 Mojang 版本清单的 `latest.release`；Arclight 读 `.arclight\mod_file\arclight-<mc>-<版本串>.jar` 对比 GitHub Releases 最新附件；Fabric 与其他 jar 给出说明不做自动检测。插件 / 模组复用 Modrinth sha1 核对，列出可更新项并可单条「更新」。②一键更新服务端 —— Paper（或命名 `server.jar` 的原版）发现新版且服务已停止时可直接「一键更新」：下载 → 校验 SHA-256 / SHA-1 → 旧 jar 备份到 `workdir\vine-old-jars\`（同名加时间戳）→ 替换原启动 jar；服务运行中 / 外部进程时按钮禁用并提示先停服。刚替换完、服务还没重启时 version_history / 日志里仍是旧版本号，`data\services\<id>\applied.json` 记录新 jar 的哈希与构建号，检测时核对 jar 哈希一致就按新版本显示，不会反复提示「仍有更新」。③后台定时检测 —— 新增 `updates.rs` 的 `auto_loop`：按全局设置里「更新检测间隔」（0–168 小时，默认 24，0 = 关闭）逐个检查 MC 服务，结果写 `data\services\<id>\updates.json`；服务端或插件 / 模组有更新且与上次通知的情况不同，写 `vined.log` / `audit.log` 并发 Webhook 通知。协议新增 `update-check` / `update-cached` / `update-apply`；设置页新增「更新检测」卡片；诊断包附带 `updates.json` / `applied.json` / `verify.json`。
- **0.2.21 已落地**：①全局设置页（顶部「设置」，配置存 `data\settings.toml`，保存即生效）—— 旧备份定时复检开关与周期、WebDAV 云备份全套参数，含「测试连接」。②旧备份定时复检 —— 守护每 10 分钟扫一遍，把距上次校验超过 N 天（默认 7，1–90）或从没校验过的备份重新逐条 CRC 校验并核对清单，结果写入 `data\services\<id>\verify.json`；未通过写 `vined.log` / `audit.log` 并发 Webhook 通知。每次备份后自动校验和手动「校验」的结果也会记下来，备份列表每个文件名下方直接显示「上次校验：通过 / 未通过 · 时间」。③备份体积趋势 —— 备份页「世界备份」卡片顶部新增最近 12 份的柱状图（由旧到新），标注最新大小、与前一份的增减百分比和合计；校验未通过的备份显示为红色。④WebDAV 云备份 —— 开启后手动 / 定时 / 重启前 / 每日任务备份完成时自动 PUT 上传到 `WebDAV 地址/备份文件名`，支持坚果云、Nextcloud、群晖、Alist 等；上传后按「远端保留份数」PROPFIND 列表并 DELETE 更早的 `world-*.zip`（0 = 不清理）；失败不影响本地备份，只在结果与日志里标出 `cloud_error`；测试连接用 PROPFIND 校验地址与账号。协议新增 `global-settings` / `set-global-settings` / `cloud-test`。
- **0.2.20 已落地**：①托盘全局操作 —— 托盘右键菜单顶部新增「▶ 全部启动 / ■ 全部停止 / 备份所有 MC 世界」：按守护返回的当前状态挑出需要处理的服务（已停止/已熔断的才启动，运行中/启动中/等待重启的才停止，外部进程不参与），间隔 400ms 依次执行，窗口关着也能一键处理；没有可执行项时自动置灰。②诊断包导出 —— 「日志」页工具栏新增「导出诊断包」按钮（协议 `diagnose-export`）：`vined` 把状态快照、`vined.log`/`audit.log`、各服务日志尾部、`service.toml`/`backup.json`/`tasks.json`/`owned.json`、最近 5 份崩溃诊断打成一个 `data\diag\vinenode-diag-<时间>.zip`，其中 `network.toml` 的 `api_token` 与 `notify.toml` 的 `webhook_url` 自动替换为 `***`，导出后界面提示文件路径与大小。
- **0.2.19 已落地**：①Webhook 离线通知 —— 新增顶部「通知」页，可填企业微信 / 钉钉 / 飞书群机器人 Webhook 地址（自动识别类型，也支持手动指定），配置存 `data\notify.toml`；由 `vined` 守护自己推送，VineNode 窗口没开也能收到。触发事件：服务异常退出（崩溃 / OOM）、熔断、外部进程退出、疑似卡死、低 TPS 告警、高 MSPT 告警、定时备份失败、重启前备份失败，以及可单独开关的玩家进出服提醒；页面上有「发送测试通知」。②外部 MC 进程实时日志 —— 认领的外部 `mc-java` 进程没有 stdout，守护改为每秒跟踪工作目录 `logs\latest.log` 的新增内容（处理轮转/截断），把新行写入终端和日志，同时解析玩家进出服事件，外部进程也能收到进出服提醒。
- **0.2.18 已落地**：①MSPT 监控 —— 开 RCON 的 Paper 系服务每分钟多采一次 `mspt`（`Server tick times (avg/min): x/y ms`），服务页统计区新增「平均 MSPT」卡片，趋势区新增「MSPT 趋势」曲线（超过 50 ms 变红）；连续 3 次采样超过 50 ms 时在服务日志、`vined.log` 与 `audit.log` 记一条「主线程负载偏高」告警。②玩家进出服提醒 —— 守护从 MC 服务端日志里识别 `xxx joined the game` / `xxx left the game`（兼容 `[Not Secure]` 前缀与聊天插件前缀），写入 `audit.log` 与 `vined.log`，并在界面顶栏与桌面通知里提示「谁加入了 / 退出了哪个服务」；状态接口带最近 20 条事件，GUI 只播报首次拉取之后的新事件，不会补弹旧记录。
- **0.2.17 已落地**：①DDNS 定时自动同步 —— 网络设置新增「DDNS 自动同步」开关与「自动同步间隔（分钟）」（1–1440，默认 10）：开启后 `vined` 后台每 30 秒看一次设置，到间隔就比对公网 IP 与 Cloudflare 上 A 记录，只有变了才更新或新建记录，并在 `vined.log` 与 `audit.log` 记一条；网络页 DDNS 状态旁显示「自动同步 · 每 N 分钟」。②备份自动校验 —— 每次手动 / 热备 / 定时 / 重启前备份打包完成后自动做一遍完整校验（逐条 CRC + `_vine/meta.json` 清单），结果直接写进备份结果与界面提示（通过 / 未通过及原因），不用再手动点校验。③玩家数趋势 —— 开 RCON 的 MC 服务每 60 秒用 `list` 采一次在线人数，与内存、TPS 一起进最近 1 小时的趋势数据；服务页趋势区多一张「玩家数趋势」卡片（琥珀色曲线 + 当前人数）。
- **0.2.16 已落地**：①动态托盘菜单 —— 右键任务栏托盘图标不再只有「显示主窗口 / 退出」：每个服务一个子菜单，标题带当前状态（如「GrapeLeaf MC · 外部进程」），里面按状态启用「启动 / 重启 / 停止 / 强制结束」，Minecraft 服务另有「立即备份世界」；菜单每 5 秒按守护返回的服务状态自动重建（状态变化后 5 秒内刷新，不会和界面抢状态），点菜单项直接把对应请求发给 `vined`，窗口关着也能启停服务。②侧栏批量启停 —— 服务列表顶部新增「全部启动」（依次启动所有已停止 / 已熔断的服务）和「全部停止」（依次给运行中 / 启动中 / 等待重启的服务发停止指令，外部进程不参与，不会误杀认领中的进程），按钮在没有可操作服务时自动置灰，结果用顶栏提示汇总。
- **0.2.15 已落地**：①资源趋势曲线 —— 守护对运行中的服务每 10 秒记一个点（内存；MC 且开启 RCON 时另记 1 分钟 TPS），每个服务保留最近 1 小时（360 点），服务页统计区下方显示「内存趋势」「TPS 趋势」两条内联曲线与当前值，10 秒自动刷新，服务停止后自动清空。②备份校验 —— 备份列表每行新增「校验」按钮：逐个解压核对 CRC，再对照 `_vine/meta.json` 检查清单里的世界目录和配置文件是否都在包里，结果显示在文件名下方（通过会写明文件数、解开后大小、包含的世界与配置数；坏包/缺文件会列出具体问题）。③异地副本列表与导入 —— 世界备份卡片下方新增「异地副本」区块，列出异地目录里的 `world-*.zip`；点「导入」会先校验这个 zip，通过后复制回本机备份列表，之后照常恢复（需先停服），本机已有的显示「已在本机」。④旧留底清理 —— 世界存档卡片下方新增「旧留底」区块，列出恢复/重置世界时自动留下的 `*.before-restore-*`、`*.reset-*` 目录与配置及占用大小，可单项删除或「全部清理」（带确认框）；守护侧只允许删工作目录顶层、名字带留底标记的条目。
- **0.2.14 已落地**：①MC TPS 监控 —— `vined` 对开启 RCON 的 MC 服务每 60 秒发一次 `tps` 命令，服务页统计卡片新增「TPS 1m / 5m / 15m」；1 分钟 TPS 连续 3 次低于 12 时在服务日志写一条中文告警（同时记 `vined.log` 与 `audit.log`），恢复正常后重新计数；没开 RCON 或服务停了不显示。②每日定时任务支持按星期 —— 每条任务新增 7 个星期小按钮（一…日，默认全选=每天），只勾了哪几天就只在那些天的到点时间触发；新增 `weekdays` 字段（1=周一 … 7=周日），全选存为空数组。③磁盘剩余空间 —— `daemon-info` 返回数据目录所在磁盘的剩余/总量，顶栏 vined 标识悬停提示里多一行磁盘剩余，剩余空间不足时一眼可见（与备份前 200 MB 检查配合）。
- **0.2.13 已落地**：备份异地副本（定时自动备份卡片新增「异地副本目录（选填）」，填绝对路径即启用；每次定时/重启前/手动备份完成后把 zip 先写 `.part` 再改名复制过去，并按同样的保留份数只清理这里的 `world-*.zip`；复制失败不影响主备份，结果里带 `offsite_error`，界面与日志都会提示）。每日重启任务新增「重启前先备份」：到点先做一次热备份（含异地副本）再进入公告/重启，备份失败仍按计划重启。修复「保存运行设置（如换 Java）后立刻点启动，偶尔报 spawn java/bin/java.exe failed」——`Start` / `Restart` 处理前重新读取共享配置，不再用上一轮循环的旧快照。守护保活：新增计划任务 `VineNode-Daemon-Keepalive`（登录后 +2 分钟起每 5 分钟运行 `vined.exe daemon` 一次），守护活着时靠单实例保护空转退出，只有守护没了才会重新拉起并凭 `owned.json` 认领还在跑的服务- **0.2.12 已落地**：补上 MC 实际运维的几个短板 —— ①备份改为整套打包：主世界 + Paper 的 `_nether` / `_the_end` 维度 + `server.properties`、`whitelist.json`、`ops.json`、`banned-players.json`、`banned-ips.json`，zip 内带 `_vine/meta.json` 清单；恢复时整套还原（旧目录与配置改名 `*.before-restore-<时间>` 留底，失败自动回滚），旧版只含主世界的备份仍能按原方式恢复；备份前检查磁盘剩余空间，少于 200 MB 直接放弃。②守护侧自己带 RCON 客户端（`rcon.rs`）：定时备份、每日备份任务和「立即备份」都会先 `save-off` → `save-all flush` → 打包 → `save-on`，`server.properties` 没开 RCON 或连不上时自动退回普通打包并在日志里注明，界面不再单独做刷盘。③每日「重启服务」任务新增「提前 N 秒公告」（0–600 秒）：到点先在游戏内 `say` 倒计时（5/3/2/1 分钟、30/15/10 秒、最后每秒），倒计时结束再优雅停服拉起；手动停止/重启会取消待执行的公告重启。④卡死检测：`[health] hang_secs`（默认 120 秒，0 关闭）内端口持续不可达即判定卡死，结束进程并走原有退避重启/熔断；认领的外部进程不参与。⑤日志轮转：服务日志、`vined.log`、`audit.log` 超过 5 MB 自动滚成 `.1`/`.2`- **0.2.11 已落地**：登录自启全面切换到 VineNode —— `vined daemon` 增加单实例保护（管道已有守护应答就直接提示并退出 0，避免计划任务和手动启动撞车时重复加载服务）；生产注册计划任务 `VineNode-Daemon`（登录 +10s 运行 `vined.exe daemon`），`mc` / `vinechat` / `filebridge` 的 `autostart` 置为 `true`；旧看门狗任务 `GrapeLeaf-MC-Watchdog`、`VineTurtle-FileBridge` 禁用，启动目录快捷方式移入 `retired\`；樱花启动器改由独立计划任务 `SakuraFrp-Launcher`（登录 +20s）拉起。升级生产守护时验证了「外部进程认领」在守护退出/重启间无缝衔接：`vined shutdown` 不动被认领的进程，新守护启动后凭 `owned.json` 自动重新认领
- **0.2.10 已落地**：认领在跑的外部进程 —— 服务显示「已停止」但端口被占用时，提示条里会列出占用方并多出「认领该进程」按钮；确认后守护核对 PID 是否真是该端口的监听者、写 `owned.json` 并立即切入「外部进程」状态（状态 / 内存 / 运行时长 / 日志，运行时长按进程真实创建时间算，不重启、不断线），也能「解除认领」而不结束进程；被认领的进程一旦退出，就按「自动重启」策略由 VineNode 以正常方式拉起并完全接管。协议新增 `adopt-service { id, pid }`、`release-adopt { id }`，CLI 新增 `vined adopt <id> [pid]`（不给 PID 就按服务配置的端口找监听者）与 `vined release <id>`。另外 `vined daemon` 在终端里直接运行时会自动以 DETACHED 方式转到后台，关掉终端不再把守护一起带走（想留在前台看输出加 `--foreground`）
- **0.2.9 已落地**：每日定时任务 —— 备份页新增「每日定时任务」卡片，可按本机 24 小时制时间添加最多 20 条任务：重启服务（优雅停服后立即拉起）、备份世界（复用定时备份并按保留份数清理旧备份）、发一条控制台命令（如到点广播提醒）；每条可单独启用/停用，同一任务每天只触发一次，触发时间记在 `services\<id>\tasks.json` 的 `last_fired`，改时间或改类型会重新计；服务未运行时到点跳过并在日志里留一行提示。守护常驻执行，关掉 VineNode 窗口不影响
- **0.2.8 已落地**：网络页 SRV 卡片新增「一键写入 / 修正 SRV 记录」——按网络设置里的目标主机与端口在 Cloudflare 新建或 PATCH 该 SRV 记录，已一致时按钮置灰并提示，设置里有未保存修改时要求先保存；桌面通知（Windows Toast，无需额外插件）——服务运行中异常退出 / 内存不足 / 熔断、或 vined 连接断开与恢复时弹系统通知，顶栏铃铛可随时开关（偏好存在本机）；顶栏连接标识显示守护版本（如 v0.2.8），悬停可看 vined PID、运行时长、在线服务数与数据目录，新增 `daemon-info` 协议
- **0.2.7 已落地**：新建服务页新增「导入已有服务端」——填目录扫描后自动识别服务端类型/jar/MC 版本/端口/主世界/EULA/可用 Java，只登记为托管服务、不改目录里的文件（缺 EULA 时勾选后补写 eula.txt），已托管目录会提示避免重复导入；插件页新增「检查更新」——用 jar 的 sha1 向 Modrinth 核对，有新版本显示「可更新 → 版本号」并支持一键更新（自动按当前 MC 版本与加载器挑文件、校验 sha1、替换旧文件，失败回滚）；备份页「世界存档」新增「新建世界」（填写世界名与可选种子，切换 `level-name` 下次启动生成）和非主世界的「删除」（运行中禁用）
- **0.2.6 已落地**：Minecraft 服务新增「插件」标签页 —— 自动识别 plugins/mods 目录与 Paper/Fabric 类型，列出已装插件/模组，支持启用/禁用（`.jar` ↔ `.jar.disabled`）、删除、按名称在 Modrinth 搜索并一键安装（按当前 MC 版本与加载器挑文件）、从 https 直链安装，改动后可一键重启生效；备份页新增「立即热备份世界」（运行中且启用 RCON 时先 `save-off` → `save-all flush` → 打包 → `save-on`）与「世界存档」卡片（列出主世界/下界/末地及占用大小，停服后可重置主世界）；配置页「运行设置」新增 Java 运行时下拉选择（列出本机探测到的所有 Java，可改回自动）
- **0.2.5 已落地**：面向小白的一键搭建（简易模式：选版本/玩法/内存 → 自动决定 ID、目录、端口、Java、EULA、配置并启动；缺 Java 自动下载后接着装；端口自动跳过其他服务与占用）；RCON 远程控制台（玩家页一键启用自动生成随机密码，外部进程终端可经 RCON 发命令，在线玩家名单每 5 秒刷新，支持私信/全服公告/踢出/封禁）；定时自动备份（间隔 1 小时–7 天、保留份数自动清理旧备份）；`server.properties` 保存后询问「立即重启」并提供「保存并重启」+「保存修改」；崩溃退出时的中文排查建议
- **0.2.4 已落地**：Minecraft 服务新增「玩家」标签页 —— 白名单 / OP / 封禁玩家 / 封禁 IP 四个列表的增删，服务运行中走控制台命令即时生效，未运行时直接改 `whitelist.json` / `ops.json` / `banned-players.json` / `banned-ips.json` 下次启动生效；离线服务器按名字算离线 UUID，正版服务器自动查 Mojang。服务头部与玩家页新增 Server List Ping：在线人数 / 上限、服务器版本和协议号、MOTD、延迟（保留一位小数），运行中每 5 秒刷新一次
- **0.2.3 已落地**：孤儿认领（`owned.json`）—— `vined` 拉起服务时记下根进程 pid + 创建时间，守护异常退出后重启，若该进程还活着就认领为「外部进程」（`external` 状态）：能看运行时长、内存和从日志文件恢复的输出，可强制结束；不能写 stdin、不能优雅停止、不参与自动重启。第一次用上了隔离测试实例（`test-instance\` + 第二台 MC 服务器）走完全流程。GUI 新增端口占用归属：直接显示监听该端口的进程名和 PID
- **0.2.2 已落地**：顶部新增「日志」总览页（跨服务聚合、按服务/关键字筛选并高亮、暂停/继续、清空、未跟随底部时出现「跳到最新」）；GUI 侧新增本机端口探测 —— 服务显示未运行但端口有监听时，服务页给出黄色提示条；点「启动」前先探测端口，被占用时弹确认框并给出排查命令（不依赖 `vined` 版本，现役旧守护下也生效）
- **M6 部分回退（0.2.1）**：release 双 exe 已绿色部署到 `C:\VineTurtleStudio\Tools\VineNode\`，但**生产自启仍由旧机制负责**：登录自启任务 `VineNode-Daemon` 已注销，三个服务的 `[autostart] enabled` 全部改为 `false`。原因是那几台服务是长期在跑的，VineNode 目前只作为本机测试控制台，避免和旧守护抢同一个端口、把在跑的服务打断
- **未做**：PTY/ConPTY 彩色终端（终端输出为管道纯文本）

## 本机自启与旧看门狗（重要）

- 从 0.2.11 起，生产由 VineNode 自己负责登录自启：计划任务 `VineNode-Daemon`（登录后延迟 10 秒，运行 `Tools\VineNode\vined.exe daemon`）；从 0.2.13 起另有 `VineNode-Daemon-Keepalive`（登录后延迟 2 分钟，每 5 分钟重复一次同一命令）负责守护自身崩溃后的保活——守护在跑时因单实例保护直接退出 0，不会重复加载；`mc` / `vinechat` / `filebridge` 三个服务的 `service.toml` 里 `[autostart] enabled = true`，守护启动后按顺序把它们拉起来托管（有 stdin、可优雅停止、崩溃按策略自动重启）。`vined daemon` 自带单实例保护：守护已在运行时再被拉起会直接退出 0，不会重复加载服务。
- 旧看门狗已停用并留档：计划任务 `GrapeLeaf-MC-Watchdog`、`VineTurtle-FileBridge` 已禁用，启动目录的 `GrapeLeaf-MC-Watchdog.lnk` 已移走，定义备份在 `Tools\VineNode\retired\`。不要再同时启用，否则会和 VineNode 抢端口。
- 旧看门狗顺带拉起的樱花启动器单独由计划任务 `SakuraFrp-Launcher`（登录后延迟 20 秒）负责，保证 frpc 隧道随登录恢复。
- 若某天需要临时停掉托管：在服务页点「停止并挂起」（或把 `service.toml` 的 `autostart` 关掉），避免重启后被再次拉起。

## 目录

```
Cargo.toml                     workspace
crates/vinenode-core/          服务模型、配置加载、server.properties 读写
crates/vinenode-daemon/        守护进程 vined（lib + bin）
  src/builder.rs               “从零搭建”任务引擎（环境探测、MC 版本/加载器、下载与安装）
  src/network.rs               Cloudflare / SRV / SakuraFrp / DDNS 状态与同步
  src/owned.rs                 owned.json：记录 vined 拉起的根进程，重启后认领孤儿
  src/tasks.rs                 每日定时任务（tasks.json 读写与校验）
  src/rcon.rs                  守护侧最小 RCON 客户端（热备份刷盘用）
  src/metrics.rs               进程工作集 / 存活 / 创建时间 / 终止（windows-sys）
apps/vinenode/                 Tauri 2 控制台（VineNode.exe）
  src/main.rs                  单命令 vn(req) 转发到管道 + 自动拉起 vined + 托盘 + 隐藏关闭
  ui/                          React 18 + Vite + xterm.js 前端
    src/App.tsx                左侧服务列表 + 顶部导航（服务 / 日志 / 网络 / ＋ 新建服务）
    src/TerminalView.tsx       内置终端
    src/LogsView.tsx           跨服务日志总览（筛选 / 搜索 / 暂停）
    src/ConfigView.tsx         service.toml 常用项 + server.properties + 移除服务
    src/BackupView.tsx         世界备份 / 恢复
    src/CreateView.tsx         新建服务向导
    src/NetworkView.tsx        网络与 DNS 面板
examples/                      现役服务的 service.toml 样例
data/                          （运行时生成，不进仓库）
  services/<id>/service.toml   服务定义
  services/<id>/exit/          退出诊断 exit-<时间>.json
  services/<id>/backups/       世界备份 zip
  logs/<id>.log                每个服务的输出日志
  logs/vined.log               守护事件
  logs/audit.log               经 stdin 发过的命令
  cache/                       版本清单、Arclight 发布列表缓存
  network.toml                 网络面板设置（含 Cloudflare Token，仅本机）
  webview/                     VineNode.exe 的 WebView2 用户数据（便携）
test-instance/data/            隔离测试实例的数据目录（不进仓库，见下文「测试实例」）
```

已部署的成品在 `C:\VineTurtleStudio\Tools\VineNode\`（`VineNode.exe`、`vined.exe`、`data\`、`retired\`、`staged\`）。登录自启不归 VineNode 管（见上一节），现役 `vined` 是手工/测试期拉起后一直在跑的实例。

数据目录默认是 `vined.exe` 同级的 `data\`，环境变量 `VINENODE_DATA` 可覆盖（测试用）。

## 构建

```powershell
cargo build                                   # vined + VineNode（调试）
cargo build --release                         # 产物 target\release\vined.exe、VineNode.exe
cargo test -p vinenode-core                   # server.properties 读写测试
cd apps\vinenode\ui; npm install; npm run build   # 改了前端要先重建 ui\dist，再 cargo build -p vinenode
```

前端产物 `ui\dist` 在 `cargo build` 时嵌入 exe，运行时不需要 Node。

## 桌面控制台

`VineNode.exe` 只管界面，真正托管服务的是同目录的 `vined.exe`；两者通过命名管道通信。窗口打开时如果 `vined` 没在运行，GUI 会自动启动同目录的 `vined.exe daemon` 并重试请求。

顶部导航分四块：

- **服务**：左侧服务列表，右侧标题区显示状态 / PID / 运行时长 / 端口 / 上次退出摘要。按钮：启动、重启、停止、强制结束、停止并挂起（停止 + 关自动重启），以及「自动重启」开关。除启动外都弹确认框，强制结束标红。状态为「外部进程」时，启动 / 重启 / 停止、自动重启开关都禁用，只留「强制结束」，终端只看不发。三个标签页：
  - 终端：xterm.js 渲染，每 350ms 按 `seq` 增量拉取输出；底部输入行回车发往服务 stdin，↑/↓ 翻历史，命令同时写入 `logs\audit.log`。
  - 配置：上半部分是 `service.toml` 的常用项（重启策略、启动守护时自启、MC 的 Xms/Xmx），下半部分是按分组排好的 `server.properties`；有改动时底部出现保存栏。页底「从 VineNode 移除」只删除服务定义，不动工作目录和存档（服务需先停止）。
  - 备份：针对 MC 类服务，备份放在 `data\services\<id>\backups\world-<时间>.zip`；运行中可备份不可恢复。
- **日志**：把每个服务的最近输出轮询到同一个视图里，每行前面带服务标签（按服务着色）。顶部可按服务筛选、输入关键字过滤并高亮命中、暂停/继续（暂停期间不拉取，继续后补上）、清空；往上翻看时不会强制滚到底，右下角出现「跳到最新」。最多保留 3000 行。
- **网络**：连接信息、Cloudflare / SRV / SakuraFrp / DDNS / 站点状态、DNS 记录表、`network.toml` 编辑器。DDNS 同步、改设置都只在用户点击时执行。
- **＋ 新建服务**：四种来源
  - Minecraft 服务器：选版本（正式版/快照/全部）→ 选加载器（原版 / Paper / Fabric / Arclight，不可用的置灰并说明）→ 选 Java（或一键下载 Temurin JRE 17/21/25，优先清华 TUNA 镜像，失败回退官方 API）→ 填端口/内存/MOTD 等 → 勾选 EULA → 开始安装。安装过程显示步骤、进度条、实时日志，完成后自动写入 `eula.txt`、`server.properties`、`service.toml` 并登记服务，可立即启动。Arclight 等 GitHub 资产在直连过慢时会自动切换到 `gh-proxy.com` / `ghproxy.net` 镜像。
  - VineChat / FileBridge：只登记已有目录，不重新下载；VineChat 支持数据目录和 `-backup-offsite`，FileBridge 自动探测 Node 并从 `config.json` 读端口。
  - 自定义进程：任意程序 + 参数、可选端口/就绪日志标记/停止命令。
  - 同一时刻只允许一个安装任务；切走页面任务照常进行，再回来会继续显示进度。
- 关窗口只隐藏到托盘（`vined` 和服务不受影响）；托盘左键显示主窗口，右键菜单「显示主窗口 / 退出控制台（服务继续运行）」。
- PTY 终端还没做。

## 使用

```powershell
vined daemon                 # 前台跑守护（无参等价）
vined status [--json]        # 服务状态表
vined start <id>
vined stop <id> [--force]    # 默认走 stop_command，超时再强杀；--force 直接杀
vined restart <id>
vined send <id> <line...>    # 往服务 stdin 发一行（MC 控制台命令）
vined logs <id> [-n 50]      # 最近输出（内存环形缓冲，最多 2000 行）
vined auto <id> on|off       # 维护模式：off 后进程退出不再自动拉起
vined shutdown               # 停止所有服务并退出守护
```

IPC 是命名管道 `\\.\pipe\vinenode`，每行一个 JSON：
`{"cmd":"status"}`、`{"cmd":"start","id":"mc"}`、`{"cmd":"stop","id":"mc","force":false}`、`{"cmd":"restart","id":"mc"}`、`{"cmd":"send","id":"mc","line":"say hi"}`、`{"cmd":"auto-restart","id":"mc","enabled":false}`、`{"cmd":"logs","id":"mc","lines":50}`、`{"cmd":"props","id":"mc"}`、`{"cmd":"set-props","id":"mc","changes":{"motd":"hi"}}`、`{"cmd":"service-settings","id":"mc"}`、`{"cmd":"set-service-settings","id":"mc","xms":"2G","xmx":"6G","policy":"on-failure","autostart":true}`（字段都可只传一部分）、`{"cmd":"backups","id":"mc"}`、`{"cmd":"backup-create","id":"mc"}`、`{"cmd":"backup-restore","id":"mc","file":"world-20261222-041311.zip"}`、`{"cmd":"backup-delete","id":"mc","file":"..."}`、`{"cmd":"remove-service","id":"mc"}`、`{"cmd":"env-probe"}`、`{"cmd":"mc-versions"}`、`{"cmd":"mc-loaders","mc_version":"1.21.11"}`、`{"cmd":"builder-install","spec":{"kind":"mc|java|vinechat|filebridge|custom", ...}}`、`{"cmd":"builder-status"}`、`{"cmd":"network-config"}`、`{"cmd":"set-network-config","patch":{...}}`、`{"cmd":"network-status"}`、`{"cmd":"ddns-sync"}`、`{"cmd":"shutdown"}`。
同一时刻只允许一个 `vined` 实例（第二次启动会因管道已被占用直接退出）。`builder-install` 会先做同步校验（ID 格式、目录非空、EULA 等），通过后立即返回 `{job_id, started:true}`，结果通过 `builder-status` 轮询。

## service.toml

```toml
id = "mc"
name = "GrapeLeaf MC"
kind = "mc-java"                  # mc-java | process
workdir = 'C:\VineTurtleStudio\MinecraftServer'

[launch]
java = 'java\bin\java.exe'        # mc-java：相对 workdir
jar = "server.jar"
xms = "2G"
xmx = "6G"
extra_args = []
# process：
# program = 'bin\vinechat-server.exe'
# args = ["-addr", ":8080"]
# env = { KEY = "VALUE" }

[restart]
policy = "on-failure"             # always | on-failure | never
backoff = [5, 10, 20, 60]         # 第 N 次连续失败等 backoff[min(N-1, len-1)] 秒
max_failures = 5                  # 超过后进入 crashed，不再自动拉起
stable_secs = 60                  # 运行满这么久退出，失败计数清零

[health]
port = 25565                      # 端口可连即视为就绪（可选）
startup_pattern = "Done ("        # 输出出现该子串即 running（可选）
startup_timeout_secs = 120

[control]
stop_command = "stop"             # 优雅停止写给 stdin 的一行；mc-java 默认 stop
stop_timeout_secs = 60

[autostart]
enabled = true                    # 守护启动时自动拉起
trigger = "logon"
```

状态值：`stopped` / `starting` / `running` / `stopping` / `backoff` / `crashed` / `external`（外部进程，见下）。

退出诊断 `classification`：`requested`（人工停止/重启）、`normal`（退出码 0）、`oom`（日志出现 OutOfMemoryError）、`crash`（其他非零退出）、`spawn-failed`（命令起不来，常见于路径写错）、`external-exit`（认领的外部进程自己结束了）。

## 测试实例（隔离，不碰生产）

`test-instance\data` 是一套独立的数据目录，配独立管道 `\\.\pipe\vinenode-test`，里面登记了一台测试用 MC 服务器 `mctest`（Paper 1.21.11，端口 25566，目录 `C:\VineTurtleStudio\MinecraftServerTest`，是用「从零搭建」装出来的，`online-mode=false`、`white-list=true`，方便离线账号测白名单 / OP / 封禁）。和生产三服务（25565 / 8080 / 8787 + `\\.\pipe\vinenode`）完全隔开。`test-instance\pipe.mjs` 可以直接往测试管道发一条协议请求，`cdp.mjs` 是界面调试用的小脚本，两者都不进仓库。

```powershell
$env:VINENODE_DATA = 'C:\VineTurtleStudio\Projects\local-tools\VineNode\test-instance\data'
$env:VINENODE_PIPE = '\\.\pipe\vinenode-test'
.\target\release\vined.exe daemon      # 另开一个终端后，下面的命令带同样两个环境变量
.\target\release\vined.exe start mctest
.\target\release\VineNode.exe          # 启动时继承这两个变量就连到测试实例
```

不带这两个变量打开 `VineNode.exe` / 跑 `vined` 就是生产实例。

## 注意

- 子进程用 `CREATE_NO_WINDOW` 拉起，输出走管道；日志按字节读取，UTF-8 解码失败的行回退 GBK（Arclight/NeoForge 在中文 Windows 下会输出 GBK），不会因编码问题断流。
- **孤儿认领**：`vined` 每次拉起服务后写 `data\services\<id>\owned.json`（pid、进程创建时间、启动时间），进程退出时删掉。守护被强杀或崩溃后重启，会核对 pid 是否还活着且创建时间一致（防 PID 复用），是就认领为 `external`：环形缓冲从 `logs\<id>.log` 尾部恢复，运行时长按当初的启动时间算，内存照常采样；`send` / `stop` / `restart` / `start` 都会被拒绝并说明原因，只能「强制结束」。认领的进程自己退出后转 `stopped`，退出类型记 `external-exit`。`vined shutdown` 不会动外部进程，`owned.json` 留着给下次认领。
- **端口归属**：`VineNode.exe` 用 `netstat -ano -p TCP` + `tasklist` 拿到端口监听者的进程名和 PID，只做提示，不参与控制。
- `vined shutdown` 走优雅退出：对每个服务发送 `stop_command`（MC 为 `stop`）并等待进程自行退出，超过 `stop_timeout_secs` 才强杀，全部处理完再回复并退出，因此 MC 会正常存档。
- **端口预检（GUI 侧，立即生效）**：`VineNode.exe` 自己探测 `127.0.0.1:<port>`（Tauri 命令 `port_busy`）。服务显示未运行、但端口有程序在监听时，服务页显示黄色提示条；点「启动」前也会先探测，被占用就弹确认框（附 `netstat -ano | findstr :端口` 排查命令），取消即不会启动。现役 `vined.exe` 还是 0.2.0、自身没有端口保护，主要靠这道确认兜底。
- **启动前查端口（vined 内，替换后生效）**：服务配了 `health.port` 时，若该端口已被占用，`vined` 直接拒绝启动并说明原因。
- **内存读数**：`status` 带 `mem_bytes`（工作集），服务页顶部的「常驻内存」就是它，用来判断 MC 是否逼近 `Xmx`。
- 旧守护已恢复在岗：计划任务 `GrapeLeaf-MC-Watchdog`、`VineTurtle-FileBridge` 与启动目录快捷方式都在用，`retired\` 里的 XML 只是备份；VineNode 自身不登录自启（详见上一节）。旧脚本不要手工执行，会绕开守护造成端口冲突。
- `VINENODE_PIPE` 可覆盖 IPC 管道名（默认 `\\.\pipe\vinenode`），配合 `VINENODE_DATA` 用来跑隔离的测试实例，不影响线上守护。
- `terminal = "pty"` 字段已保留，ConPTY 还没接。