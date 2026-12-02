# 构建档位与可选子系统

引擎的每一块能力要么在内核里、任何构建都有，要么是一个**可选单元**：编进来时完整可用，没编进来时
二进制里没有它的代码与依赖，协议与设置对它的引用按下面的规则处理。本文是这套划分的设计说明，
档位与 feature 的对照见 §4，嵌入方怎么选见 `agix-sdk.md` §1。

## 1. 原则

1. **主循环里没有 `#[cfg]`。** `runtime` 只依赖 `base` 里的契约（trait 与它用到的数据类型）；
   每个可选单元在 `base` 里有一份契约和一个什么都不做的实现，装配层按 feature 选真实现或空实现。
   主循环的每一步照常调用，单元没编进来时调到的是空实现：hook 不执行、不召回记忆、不记遥测、
   权限直接放行。已有的先例是 `LateDelegator`、MCP 的 `live.rs` / `off.rs` 与 `Builder` 的注入口。
2. **feature 只在装配层与外壳里出现。** `assembly`、`agix`、`daemon` 声明并转发；内核 crate 只有
   工具分组这一类 feature（`tools` 的 `web`、`structured-output`、`coding`），由 `assembly` 转发。
   可选单元的实现 crate 只被 `assembly` 以 `dep:<crate>` 选用，内核 crate 不依赖它们
   （`tests/guards/tests/deps.rs`、`layering.rs`）。
3. **按能力端到端地切。** 一个单元同时管住它的工具、RPC 方法、池里的后台任务与设置段，不存在
   "RPC 还在、后台任务没了"的半截构建。单元之间的依赖写成 feature 依赖（§3）。
4. **没编进来时，护栏失败关闭，其余警告并忽略。**
   - 护栏类（`hooks`、`permissions` 的规则与模式、managed 层里属于它们的部分）：设置或 managed 层
     配了没编进来的护栏，**启动失败**，错误里写明缺哪个单元。一条被悄悄忽略的 `PreToolUse` 拦截或
     deny 规则等于护栏消失。
   - 观测与便利类（`telemetry`、`memory`、`schedule`、`watch` 等）：启动时记一条 warn，忽略该段，
     与 §1.2 对未编入模块的处理一致。
5. **协议上方法照常列出。** 属于未编入单元的方法仍在方法表里，调用得到 `METHOD_NOT_FOUND`，
   `data.module` 是单元名；`daemon.ping` / `daemon.status` 的 `modules` 列出编进来的模块与单元，
   客户端握手时据此判断，不必试调。

## 2. 单元

| 单元（feature） | 包含 | 属于它的 RPC | 没编进来时 |
|---|---|---|---|
| `telemetry` | 遥测事件、会话录制与回放、perf 采集 | `session.calls` / `call` / `callBlob` / `rerunCall` | 遥测段 warn 并忽略；不录制 |
| `hooks` | hook 配置、匹配、四种执行器、`FileChanged` 监听、宿主连接登记的 hook | `daemon.setHooks`、`session.respondHook` | 任何一层配了 `hooks` → 启动失败 |
| `memory` | 文件式长期记忆：召回、抽取、提示词片段、团队记忆 | — | `memory` 段 warn 并忽略 |
| `permissions` | 规则引擎（allow / ask / deny、权限模式、managed 规则）与 plan mode（它的只读约束由规则引擎执行，`EnterPlanMode` / `ExitPlanMode` 随它注册） | `session.setPermissionMode` | 没有权限层：工具调用一律放行，宿主工具仍由宿主答复；配了权限规则或 managed 规则 → 启动失败；`session.create` 指定权限模式 → `INVALID_PARAMS` |
| `coding-tools` | Bash、Read、Write、Edit、Grep、Glob、NotebookEdit、Monitor、worktree 工具，以及它们的安全原语（shell 解析、写路径保护） | — | 场景里点名这些工具的不注册（与未注册的工具名同样处理） |
| `schedule` | 池级调度器、cron 工具 | `schedule.*` | `scheduled_tasks` 不加载，warn |
| `watch` | 设置与 skill 的文件监听（`WatchHub`、配置监听） | — | 磁盘上的改动不自动生效，`config.reload` 等显式重读照常 |
| `admin-rpc` | 运维与配置面：配置读写与溯源、项目信任、外部配置导入（含启动时的探测）、场景注册、`daemon.doctor` | `config.*`、`project.*`、`import.*`、`scene.*`、`daemon.doctor` | 方法 `METHOD_NOT_FOUND`；启动时不探测导入 |
| `history-archive` | 会话导出、导入与搜索 | `session.export` / `import` / `search` | 方法 `METHOD_NOT_FOUND` |

已有的模块与开关不变：`mcp`、`mcp-oauth-jwt`、`agents`、`skills`、`scripts`、`plugin-packages`、
`sandbox`、`web`、`structured-output`、`ptc`、`otel`、`ws`。

内核（任何构建都有）：`runtime`、`model`、`scene`、`session`、`session-state`、`history`、
`compaction`、`settings`、`prompt-files`，宿主工具、`AskUserQuestion`、`TodoWrite`、goal 的本体，以及会话的建、跑、恢复、改写（`session.*` 中不属于上表的方法）、`daemon.ping` /
`status` / `shutdown` / `subscribeEvents` / `setHostTools`。

## 3. 单元之间的依赖

| feature | 依赖 |
|---|---|
| `coding-tools` | `permissions`（写路径保护与 shell 解析是它们自己的护栏） |
| `hooks` | `permissions`（hook 的 `if: "Bash(...)"` 与"项目提供的程序"的判断要与 deny 规则一样读命令） |
| `mcp`、`agents`、`plugin-packages` | `permissions`（mcp 的 URL 规则在 `permissions::url_rule`；委派与插件命令的规则要由规则引擎执行） |
| `exec.*`（`EmbedConfig.host_exec`） | `permissions`、`sandbox`；没有时 `EmbedConfig.host_exec = true` 启动失败 |
| `agents` | `memory`（团队记忆） |
| `otel`、`telemetry` 的 RPC | `telemetry` |
| `history-archive` 的导入导出里的录像 | `telemetry` 没编进来时不导出录像 |

## 4. 档位

| 档 | `agix` | `agixd` | 内容 |
|---|---|---|---|
| 缺省 | `default` | `default` | 全部单元 + `coding` + 脚本、包、沙箱 |
| 最小（`embed-min`） | `default-features = false` | `--no-default-features` | 只有内核：宿主工具、`AskUserQuestion`、会话的建跑恢复 |

CI 完整测试缺省与最小两档，并逐个关掉单元做 `cargo check`；最小档另有一条经 `embed` 的冒烟用例，
`tests/guards` 断言它的依赖图里没有 `notify`、`zip`、`globset`、`ignore`、`similar`。
