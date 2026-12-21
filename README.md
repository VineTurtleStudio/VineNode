# VineNode

本机常驻服务的统一托管程序：所有服务跑在一个无窗口的守护进程下，由桌面控制台统一看终端、改配置、启停和查崩溃原因。绿色免安装。

方案文档：`C:\VineTurtleStudio\Docs\VineNode建设方案.md`

## 当前进度

- **M0 已落地**：workspace 骨架、`vined` 守护（单实例命名管道、服务模型 `service.toml`、进程/日志托管、IPC、CLI）
- **M1 部分落地**：状态机、退避重启、失败熔断、维护模式（`auto on|off`）、优雅停止（stdin 停止命令 + 超时强杀）、启动就绪判定（日志标记 / 端口）、退出诊断 JSON、audit 日志、日志落盘
- **M2 已落地**：Tauri 2 控制台 `VineNode.exe` —— 托盘（关窗口只隐藏、退出控制台服务继续跑）、服务列表与状态、内置 xterm 终端（增量拉日志 + 输入行发 stdin + 历史命令）、启动/重启/停止/强制结束/停止并挂起、自动重启开关、危险操作确认弹窗、上次退出摘要；WebView2 数据目录放在 `data\webview`，不写 `%LOCALAPPDATA%`
- **M3 已落地**：`配置` 标签页（运行设置：退出策略 / 自启动 / mc-java 的 Xms·Xmx，直接改 `service.toml` 保留注释；`server.properties` 按中文标签分组表单，未知键归入“其他”原样保留，保存只写改动项并自动留 `.bak-时间` 备份）、`备份` 标签页（世界目录 zip 冷备份、列表、恢复、删除；恢复需先停服，旧世界改名为 `world.before-restore-<时间>`，跳过 `session.lock`）；守护每轮循环从共享配置刷新，改设置无需重启 `vined`
- **未做**：PTY/ConPTY 终端、白名单 / OP / 封禁、mods/plugins 开关、RCON 热备份（M3 剩余项）、Cloudflare/DDNS/Sakura 面板（M4）、VineChat/FileBridge 正式托管与旧脚本退场（M5）、发布打包与自启项管理（M6）、GUI 自动拉起 `vined`

## 目录

```
Cargo.toml                     workspace
crates/vinenode-core/          服务模型、配置加载、server.properties 读写
crates/vinenode-daemon/        守护进程 vined（lib + bin）
apps/vinenode/                 Tauri 2 控制台（VineNode.exe）
  src/main.rs                  单命令 vn(req) 转发到管道 + 托盘 + 隐藏关闭
  ui/                          React 18 + Vite + xterm.js 前端
examples/                      现役服务的 service.toml 样例
data/                          （运行时生成，不进仓库）
  services/<id>/service.toml   服务定义
  services/<id>/exit/          退出诊断 exit-<时间>.json
  logs/<id>.log                每个服务的输出日志
  logs/vined.log               守护事件
  logs/audit.log               经 stdin 发过的命令
  webview/                     VineNode.exe 的 WebView2 用户数据（便携）
```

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

`VineNode.exe` 只管界面，真正托管服务的是同目录的 `vined.exe`；两者通过命名管道通信。守护没起时窗口顶部显示“vined 未连接”。

- 左侧服务列表，右侧标题区显示状态 / PID / 运行时长 / 端口 / 上次退出摘要。
- 按钮：启动、重启、停止、强制结束、停止并挂起（停止 + 关自动重启），以及「自动重启」开关。除启动外都弹确认框，强制结束标红。
- 三个标签页：「终端」「配置」「备份」。
  - 终端：xterm.js 渲染，每 350ms 按 `seq` 增量拉取输出；底部输入行回车发往服务 stdin，↑/↓ 翻历史，命令同时写入 `logs\audit.log`。
  - 配置：上半部分是 `service.toml` 的常用项（重启策略、启动守护时自启、MC 的 Xms/Xmx），下半部分是按分组排好的 `server.properties`；有改动时底部出现保存栏。缺 `server.properties` 的服务只显示运行设置。
  - 备份：针对 MC 类服务，备份放在 `data\services\<id>\backups\world-<时间>.zip`；运行中可备份不可恢复。
- 关窗口只隐藏到托盘（`vined` 和服务不受影响）；托盘左键显示主窗口，右键菜单「显示主窗口 / 退出控制台（服务继续运行）」。
- `日志`、`网络` 标签页和 PTY 终端还没做。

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
`{"cmd":"status"}`、`{"cmd":"start","id":"mc"}`、`{"cmd":"stop","id":"mc","force":false}`、`{"cmd":"restart","id":"mc"}`、`{"cmd":"send","id":"mc","line":"say hi"}`、`{"cmd":"auto-restart","id":"mc","enabled":false}`、`{"cmd":"logs","id":"mc","lines":50}`、`{"cmd":"props","id":"mc"}`、`{"cmd":"set-props","id":"mc","changes":{"motd":"hi"}}`、`{"cmd":"service-settings","id":"mc"}`、`{"cmd":"set-service-settings","id":"mc","xms":"2G","xmx":"6G","policy":"on-failure","autostart":true}`（字段都可只传一部分）、`{"cmd":"backups","id":"mc"}`、`{"cmd":"backup-create","id":"mc"}`、`{"cmd":"backup-restore","id":"mc","file":"world-20261222-041311.zip"}`、`{"cmd":"backup-delete","id":"mc","file":"..."}`、`{"cmd":"shutdown"}`。
同一时刻只允许一个 `vined` 实例（第二次启动会因管道已被占用直接退出）。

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

状态值：`stopped` / `starting` / `running` / `stopping` / `backoff` / `crashed`。

退出诊断 `classification`：`requested`（人工停止/重启）、`normal`（退出码 0）、`oom`（日志出现 OutOfMemoryError）、`crash`（其他非零退出）、`spawn-failed`（命令起不来，常见于路径写错）。

## 注意

- 子进程用 `CREATE_NO_WINDOW` 拉起，输出走管道；`vined shutdown` 会结束所有托管子进程。守护异常死亡时子进程是否存活取决于 Windows，孤儿认领（`owned.json`）还没做。
- `start.bat` 仍然能手工起 MC，但会绕开守护并触发守护再起一个实例（端口冲突）；由 VineNode 托管后停掉旧 `GrapeLeaf-MC-Watchdog` 任务和启动快捷方式。
- `terminal = "pty"` 字段已保留，ConPTY 还没接。