# 构建档位与可选子系统

引擎的每一块能力要么在内核里、任何构建都有，要么是一个**可选单元**：编进来时完整可用，没编进来时
二进制里没有它的代码与依赖，协议与设置对它的引用按下面的规则处理。本文是这套划分的设计说明，
档位与 feature 的对照见 §4，嵌入方怎么选见 `agix-sdk.md` §1。

## 1. 原则

1. **主循环里没有 `#[cfg]`。** `runtime` 只依赖 `base` 里的契约（trait 与它用到的数据类型）；
   每个可选单元在 `base` 里有一份契约和一个什么都不做的实现，装配层按 feature 选真实现或空实现。
   主循环的每一步照常调用，单元没编进来时调到的是空实现：hook 不执行、不召回记忆、不记遥测、
   权限交给 `PermitAll`（§2）。已有的先例是 `LateDelegator`、MCP 的 `live.rs` / `off.rs` 与 `Builder` 的注入口。
2. **feature 只在装配层与外壳里出现。** `assembly`、`agix`、`daemon` 声明并转发，`agix`、`daemon`
   一律经 `assembly` 转发。内核 crate 只有工具分组这一类 feature（`tools` 的 `web`、`structured-output`、
   `cron`、`coding`，`runtime` 的同名开关与 `ptc`），它们只决定代码编不编进来；会话注册哪些工具由
   `assembly` 的 feature 决定——构建图里任何一个 crate 都能把内核 crate 的开关打开。编码工具经
   `assembly::modules::session_tools()` 只在 `coding-tools` 下注册；网页工具、`StructuredOutput`、
   cron 工具、`RunCode` / `RunExt` 由 `assembly::modules::tool_groups()` 按 `web`、`structured-output`、
   `schedule`、`ptc` 交给 `Builder::tool_groups`（`crates/assembly/tests/session_tools.rs`，
   CI 在只打开内核 crate 开关的构建里跑它）。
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
| `telemetry` | 遥测事件、会话录制与回放、启动计时 | `session.calls` / `call` / `callBlob` / `rerunCall` | 遥测段、录制模式 `record` 都 warn 并忽略；`replay` / `rerun` 在设置里启动失败、在 `session.create` 里 `INVALID_PARAMS`（`data` 带 `module` 与 `field`）——忽略回放会把确定的重放变成真实计费的模型调用 |
| `hooks` | hook 配置、匹配、四种执行器、`FileChanged` 监听、宿主连接登记的 hook | `daemon.setHooks`、`session.respondHook` | 任何一层配了 `hooks` → 启动失败 |
| `memory` | 文件式长期记忆：召回、抽取、提示词片段、团队记忆 | — | `memory` 段 warn 并忽略 |
| `permissions` | 规则引擎（allow / ask / deny、权限模式、managed 规则）与 plan mode（它的只读约束由规则引擎执行，`EnterPlanMode` / `ExitPlanMode` 随它注册）。规则语言本身——规则的解析与匹配、shell 命令切分、URL 与路径规则、写路径守卫 `PathRules`——在 `agix-rules`，hooks、MCP、编码工具与没有引擎的构建都直接用它，不经引擎 | `session.setPermissionMode`、`exec.*` | 没有权限层，内核用 `base` 的 `PermitAll`，相当于权限引擎**没有任何规则的 default 模式**：PreToolUse hook 的拦截、工具自己的拒绝、找不到的工具、读不懂的委派规则、任何写法的凭据路径、改写宿主 skill 目录、系统文件与毁灭性命令行（引擎在任何模式下都拒的那几样，如 `/etc/passwd`、`rm -rf /`）一律拒绝，有人值守也不问；宿主策略的 deny 照旧、ask 照问、allow 放行；不出会话工作范围的调用（`Reach` 为 `SessionOnly` / `Delegates` / `Operator` / `Inside`，且不是后台命令、不写配置）放行；其余——联网（如内核的 `Ping`）、留下以后自己动作的东西（如 durable 的 `CronCreate`）、工作范围外的路径、MCP 工具、声明 `ask` 的宿主工具、说不清自己够到哪的调用——有人值守时询问、hook 的 approve 可以代答，无人值守时拒绝。写路径判断与有引擎时相同（`rules` 的 `PathRules`）：rewind、插件命令与宿主起的子 Agent 的写范围、narrow-only 授权照常判断。这张表在 `base` 里另有一份，守卫 PERMIT-1 保证它不比引擎宽。<br>宿主可以选择**全放行**：`EmbedConfig.permit_everything`（`agixd --permit-everything`；直接用 `Builder` 的给 `PermitAll::everything`）。上面"一律拒绝"的那些照旧拒绝，宿主策略的 deny 与 ask 照旧，其余不问就放行，相当于引擎没有任何规则时的 `bypassPermissions`（守卫 PERMIT-2）；`daemon.ping` 报能力位 `permit_everything`。编了 `permissions` 的构建带这个开关启动失败——那里用权限模式 `bypassPermissions`。<br>需要护栏的内建工具（`tools::GUARDED_TOOLS`）在直接用 `Builder` 且没给策略时不能注册，`build()` 失败；装配层总是给策略。配了权限规则、模式或 managed 规则 → 启动失败；`session.create` 指定权限模式 → `INVALID_PARAMS`；`EmbedConfig.host_exec` → 启动失败 |
| `coding-tools` | Bash、Read、Write、Edit、Grep、Glob、NotebookEdit、Monitor、worktree 工具，以及它们的安全原语（shell 解析、读写判定与凭据排除） | — | 场景里点名这些工具的不注册（与未注册的工具名同样处理）；没有 Read 时长结果不外置成文件，交给单条预算截断 |
| `schedule` | 池级调度器、cron 工具 | `schedule.*` | `scheduled_tasks` 不加载，warn；会话里没有 cron 工具（没有调度器去触发它收下的任务） |
| `watch` | 设置与 skill 的文件监听（`WatchHub`、配置监听） | — | 磁盘上的改动不自动生效，`config.reload` 等显式重读照常 |
| `admin-rpc` | 运维与配置面：配置读写与溯源、项目信任、外部配置导入（含启动时的探测）、场景注册、`daemon.doctor` | `config.*`、`project.*`、`import.*`、`scene.*`、`daemon.doctor` | 方法 `METHOD_NOT_FOUND`；启动时不探测导入 |
| `history-archive` | 会话导出、导入与搜索 | `session.export` / `import` / `search` | 方法 `METHOD_NOT_FOUND` |

协议上的能力位跟着单元走：`assembly::discovery::UNIT_CAPABILITIES` 把能力位对应到模块名，没编进来的单元不报它的能力位
（如没有 `hooks` 就没有 `host_hooks`，没有 `telemetry` 就没有 `session_calls`）。

已有的模块与开关不变：`mcp`、`mcp-oauth-jwt`、`agents`、`skills`、`scripts`、`plugin-packages`、
`sandbox`、`web`、`structured-output`、`ptc`、`otel`、`ws`。其中脚本载体 `scripts` 没编进来时，绑在守卫点上的脚本
（`tool.around`、`tool.result`、`model.request`、`model.message`、`memory.retrieval_hook`——拒绝或改写一次工具、模型调用或召回的那几个点）按护栏处理（§1.4）：任何一层设置或
启动时已启用的包绑了它，启动失败；之后才出现的（项目层设置、之后才启用的包），用到它的会话建不起来
（`INVALID_PARAMS`，`data.module` 为 `scripts`）。绑在提示词点上的照旧：设置里的记一条 error，包里的
逐条降级、记进 `script_faults`。

内核（任何构建都有）：`runtime`、`model`、`scene`、`session`、`session-state`、`history`、
`compaction`、`settings`、`prompt-files`，宿主工具、`AskUserQuestion`、`TodoWrite`、goal 的本体，以及会话的建、跑、恢复、改写（`session.*` 中不属于上表的方法）、`daemon.ping` /
`status` / `shutdown` / `subscribeEvents` / `setHostTools`。

## 3. 单元之间的依赖

| feature | 依赖 |
|---|---|
| `agents` | `memory`（团队记忆） |
| `otel` | `telemetry` |
| `exec.*`（`EmbedConfig.host_exec`） | `permissions`、`sandbox`；缺一时 `EmbedConfig.host_exec = true` 启动失败 |
| `history-archive` 的导入导出里的录像 | `telemetry` 没编进来时不导出录像 |

没有别的 feature 隐含 `permissions`。`hooks`、`mcp`、`coding-tools`、`plugin-packages`、`agents` 读规则语法、
切 shell 命令、判写路径用的是 `agix-rules`，不是规则引擎；它们编进来而 `permissions` 没编进来时，会话按上面
`PermitAll` 的语义判，宿主要不问就放行时打开 `permit_everything`。委派规则（子 Agent 的 `deny`、`ask`）要引擎
来读，没有引擎时带这类规则的调用一律拒绝。

## 4. 档位

| 档 | `agix` | `agixd` | 内容 |
|---|---|---|---|
| 缺省 | `default` | `default` | 全部单元 + `coding` + 脚本、包、沙箱 |
| 最小（`embed-min`） | `default-features = false` | `--no-default-features` | 只有内核：宿主工具、`AskUserQuestion`、会话的建跑恢复 |

`agixd` 的 release 二进制（工作区的 `release` profile：fat LTO、`opt-level = "s"`、去符号；
aarch64-apple-darwin，0.5.1 实测）：

| 组合（`cargo build --release -p agixd --bin agixd …`） | 体积 |
|---|---|
| 缺省 | 15.3 MB |
| 缺省去掉 `permissions`（`--no-default-features --features full,scripts,plugin-packages,sandbox,coding-tools,schedule,watch,admin-rpc,history-archive,telemetry,hooks,memory`） | 15.2 MB |
| `--no-default-features --features coding,scripts`（没有 ws、包、沙箱与各单元） | 13.3 MB |
| `--no-default-features --features full`（`coding` + ws） | 13.2 MB |
| `--no-default-features --features coding-tools,permissions` | 8.2 MB |
| `--no-default-features --features coding-tools` | 8.1 MB |
| `--no-default-features`（内核） | 7.6 MB |

大头在内核本身（模型客户端、HTTP 与 TLS、turn loop、会话与历史）。`coding` 档里的 MCP、子 Agent、
skills、网页工具与 `RunCode`（QuickJS）合计约 5 MB；四个 C 层单元、包层、沙箱与 ws 合计约 2 MB，其中
权限引擎约 0.1 MB。

体积要再小的宿主可以在自己的 release profile 里用 `opt-level = "z"`：缺省组合实测小约四分之一（主要是
异步代码里的内联少了），代价是 CPU 密集处（SSE 与大 JSON 的解析、`Grep` 的正则）变慢；工作区自己保持 `"s"`。

CI 完整测试缺省与最小两档，并逐个关掉单元做 `cargo clippy --all-targets -- -D warnings`。最小档有一个冒烟用例 crate `tests/embed-min`，
经 `embed` 入口跑一轮会话；工作区构建会统一 feature，所以它要单独跑：`EMBED_MIN_ALONE=1 cargo test -p embed-min`
（不设这个变量时只做到 `daemon.ping` 为止，免得在统一了 feature 的工作区构建里误报）。
`tests/guards` 断言最小档的依赖图里没有 `notify`、`zip`、`ignore`、`similar` 与四个单元 crate（`telemetry`、
`hooks`、`memory`、`permissions`）；`agix-rules` 不是单元，最小档里也有（写路径守卫用它）。两样允许留在最小档：`globset`，`settings` 用它匹配 `app.trusted_projects`；
`tracing-subscriber`，`agixd` 用它装日志订阅器，`agix` 总是打开 `log-filter`。
