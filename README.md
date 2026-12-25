<h1 align="center">VineNode</h1>

<p align="center">
  <strong>本机常驻服务的统一托管程序：一个守护进程，一个桌面控制台</strong>
</p>

<p align="center">
  <code>本地服务</code> · <code>Windows</code> · <code>Rust + Tauri 2</code>
</p>

[![CI](https://github.com/VineTurtleStudio/VineNode/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/VineTurtleStudio/VineNode/actions/workflows/ci.yml)

---

**VineNode** 把本机上长期运行的服务（Minecraft 服务器、VineChat、FileBridge 或任意自定义进程）收进同一个无窗口守护进程 `vined`，由桌面控制台 `VineNode.exe` 统一管理：看终端、改配置、启停服务、查崩溃原因、备份存档。绿色免安装，单个目录即可运行。

## 功能特性

- **服务托管**：每个服务一份 `service.toml` 定义，支持启动、停止、重启、强制结束、自动重启、退避重试与失败熔断
- **桌面控制台**：服务列表与状态、内置 xterm 终端、跨服务日志聚合与过滤、托盘常驻、危险操作确认
- **配置管理**：表单化编辑 `server.properties`（中文标签分组、未知键保留、自动备份）与 `service.toml` 常用项
- **世界备份**：停止 / 热备份（RCON `save-all flush`）、自动校验、恢复、异地副本、WebDAV 云备份、体积趋势
- **每日定时任务**：定时重启（可提前公告）、定时备份、定时发送控制台命令，支持按星期重复
- **Minecraft 运维**：玩家白名单 / OP / 封禁管理、插件与模组管理（Modrinth 搜索与更新检测）、TPS / MSPT / 在线人数趋势、版本更新检测与一键升级
- **网络面板**：Cloudflare DNS / SRV 记录、DDNS 自动同步、多隧道穿透健康检查与流量配额、SRV 多记录自动调度
- **一键搭建**：从零安装 Minecraft（原版 / Paper / Fabric / Arclight），自动探测或下载 Java、生成 EULA 与配置
- **通知与诊断**：企业微信 / 钉钉 / 飞书 Webhook 推送、Windows 桌面通知、一键导出脱敏诊断包

## 运行方式

`VineNode.exe` 只负责界面，真正托管服务的是同目录的 `vined.exe`，两者通过命名管道 `\\.\pipe\vinenode` 通信。控制台启动时若发现 `vined` 未运行，会自动拉起同目录的 `vined.exe daemon`。

数据目录默认是 `vined.exe` 同级的 `data\`，可用环境变量 `VINENODE_DATA` 覆盖；IPC 管道名可用 `VINENODE_PIPE` 覆盖，便于运行隔离的测试实例。

### 系统要求

- Windows 10 / 11（需要 WebView2）
- 从源码构建还需要：Rust stable（MSVC 工具链）、Node.js ≥ 20（仅前端构建）

## 快速开始

从源码构建：

```powershell
cargo build                                   # 调试构建：vined + VineNode
cargo build --release                         # 产物：target\release\vined.exe、VineNode.exe
cargo test --workspace                       # 单元测试（核心 + 守护进程）

cd apps\vinenode\ui
npm install
npm run build                                 # 前端产物 ui\dist 在 cargo build 时嵌入 exe
```

> CI：GitHub Actions 在 `windows-latest` 上执行质量门禁（`apps/vinenode/ui` 的 `npm ci` + `npm run typecheck` + `npm run build`，然后 `cargo test --workspace`）。工作流已配置，首次运行结果待 CI 验证；打包与 `rustfmt` / `clippy` 不在 CI 阻断范围内。

前端产物会内嵌进 exe，运行时不需要 Node。构建完成后直接运行 `VineNode.exe`，或单独启动守护进程：

```powershell
vined daemon                 # 前台运行守护（无参等价）
vined status [--json]        # 服务状态表
vined start <id>             # 启动服务
vined stop <id> [--force]    # 优雅停止（超时强杀）；--force 直接结束
vined restart <id>           # 重启服务
vined send <id> <line...>    # 向服务 stdin 发送一行（如 MC 控制台命令）
vined logs <id> [-n 50]      # 最近输出（最多 2000 行）
vined auto <id> on|off       # 维护模式：off 时进程退出后不再自动拉起
vined adopt <id> [pid]       # 认领已在运行的外部进程
vined release <id>           # 解除认领
vined shutdown               # 优雅停止所有服务并退出守护
```

## 服务配置

每个服务由 `data\services\<id>\service.toml` 定义：

```toml
id = "mc"
name = "My MC Server"
kind = "mc-java"                  # mc-java | process
workdir = 'C:\MinecraftServer'

[launch]
java = 'java\bin\java.exe'        # mc-java：相对 workdir
jar = "server.jar"
xms = "2G"
xmx = "6G"
extra_args = []
# process 服务改用：
# program = 'bin\my-service.exe'
# args = ["-addr", ":8080"]
# env = { KEY = "VALUE" }

[restart]
policy = "on-failure"             # always | on-failure | never
backoff = [5, 10, 20, 60]         # 第 N 次连续失败等待 backoff[min(N-1, len-1)] 秒
max_failures = 5                  # 超过后进入 crashed，不再自动拉起
stable_secs = 60                  # 稳定运行满该时长后失败计数清零

[health]
port = 25565                      # 端口可连即视为就绪（可选）
startup_pattern = "Done ("        # 输出出现该子串即 running（可选）
startup_timeout_secs = 120

[control]
stop_command = "stop"             # 优雅停止写入 stdin 的一行；mc-java 默认 stop
stop_timeout_secs = 60

[autostart]
enabled = true                    # 守护启动时自动拉起
trigger = "logon"
```

服务状态：`stopped` / `starting` / `running` / `stopping` / `backoff` / `crashed` / `external`（认领的外部进程）。

退出诊断 `classification`：`requested`（人工停止 / 重启）、`normal`（退出码 0）、`oom`（日志出现 OutOfMemoryError）、`crash`（其他非零退出）、`spawn-failed`（命令无法启动）、`external-exit`（外部进程自行结束）。

## 数据目录

```text
data/
├── services/<id>/service.toml   服务定义
├── services/<id>/exit/          退出诊断 exit-<时间>.json
├── services/<id>/backups/       世界备份 zip
├── logs/<id>.log                每个服务的输出日志
├── logs/vined.log               守护事件
├── logs/audit.log               经 stdin 发送过的命令
├── cache/                       版本清单、发布列表缓存
├── network.toml                 网络面板设置（含 Cloudflare Token，仅保存在本机）
├── settings.toml                全局设置
├── notify.toml                  Webhook 通知配置
└── webview/                     VineNode.exe 的 WebView2 用户数据（便携）
```

`network.toml` 中的 `api_token`、`notify.toml` 中的 `webhook_url` 在导出诊断包时会自动替换为 `***`。

## 项目结构

```text
Cargo.toml                     workspace
crates/vinenode-core/          服务模型、配置加载、server.properties 读写
crates/vinenode-daemon/        守护进程 vined（lib + bin）
  src/builder.rs               “从零搭建”任务引擎（环境探测、MC 版本 / 加载器、下载与安装）
  src/network.rs               Cloudflare / SRV / 隧道 / DDNS 状态与同步
  src/owned.rs                 owned.json：记录 vined 拉起的根进程，重启后认领孤儿
  src/tasks.rs                 每日定时任务（tasks.json 读写与校验）
  src/rcon.rs                  守护侧最小 RCON 客户端（热备份刷盘用）
  src/metrics.rs               进程工作集 / 存活 / 创建时间 / 终止
apps/vinenode/                 Tauri 2 控制台（VineNode.exe）
  src/main.rs                  协议转发到命名管道 + 自动拉起 vined + 托盘 + 隐藏关闭
  ui/                          React 18 + Vite + xterm.js 前端
examples/                      现役服务的 service.toml 样例
```

## 使用说明

- **命名管道协议**：`\\.\pipe\vinenode`，每行一个 JSON 请求（`status`、`start`、`stop`、`restart`、`send`、`logs`、`props`、`set-props`、`backups`、`backup-create`、`backup-restore`、`builder-install`、`network-config`、`ddns-sync`、`tunnels-status`、`shutdown` 等）。
- **单实例保护**：同一时刻只允许一个 `vined` 实例运行，重复启动会因管道已被占用而直接退出。
- **孤儿认领**：守护被强杀或崩溃后重启，会核对 `owned.json` 中记录的 PID 与进程创建时间，仍存活则认领为 `external` 状态（可查看状态、内存、日志，可强制结束，但不写 stdin、不参与自动重启）。
- **端口预检**：配置了 `health.port` 的服务在端口被占用时拒绝启动；控制台也会在启动前提示端口监听者。
- **日志编码**：子进程输出走管道，按字节读取，UTF-8 解码失败的行回退 GBK（兼容中文 Windows 下的 Arclight / NeoForge）。
- **退出流程**：`vined shutdown` 会对每个服务发送 `stop_command` 并等待其自行退出，超时后才强杀，Minecraft 可正常存档。

## 常见问题

- **控制台打不开服务**：确认 `VineNode.exe` 与 `vined.exe` 在同一目录，且端口未被其他进程占用。
- **服务显示「外部进程」**：说明该进程不是当前 `vined` 拉起的（或上次守护异常退出后认领的），只能查看日志或强制结束；需要完全托管时先结束进程再启动。
- **修改前端后界面没变**：先执行 `npm run build` 重建 `ui\dist`，再重新 `cargo build -p vinenode`。

## 许可

VineTurtleStudio 内部项目。