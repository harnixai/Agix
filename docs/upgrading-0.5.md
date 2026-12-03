# 升级到 0.5

给建在 Agix 上的应用(经 JSON-RPC 连 `agixd` 的,或经 `agix` crate 嵌入的)看的:从 0.4.x 升到 0.5.0 要注意什么。
0.5.0 把引擎划成**内核**与九个**可选单元**,缺省构建的行为不变;变化发生在你关掉某个单元、
或直接用 `Builder` 装会话的时候。

逐个类型、逐个函数的变化在 [`agix-sdk.md`](agix-sdk.md)「迁移说明」的 0.5.0 条;单元的划分、依赖与
没编进来时的规则在 [`build_profiles.md`](build_profiles.md)。

## 先做的检查

1. **协议版本没变**,仍是 **5**。没有新增、改名或删除的方法与字段。
2. **看 `modules`。** `daemon.ping` / `daemon.status` 的 `modules` 现在除了模块(`mcp`、`agents`、`skills`、
   `scripts`、`plugin-packages`)还列出编进来的单元:`schedule`、`watch`、`admin-rpc`、`history-archive`、
   `coding-tools`、`telemetry`、`hooks`、`permissions`、`memory`。握手时据此判断构建带了什么,不必试调。
3. **能力位跟着单元走。** 与单元绑定的能力位只在它编进来时才报(对应表是
   `assembly::discovery::UNIT_CAPABILITIES`):如没有 `hooks` 就没有 `host_hooks`,没有 `telemetry` 就没有
   `session_calls`、`calls_digest`、`calls_preview`、`session_rerun`,没有 `history-archive` 就没有
   `session_export` / `session_import` / `session_search`,没有 `admin-rpc` 就没有 `config_explain`、
   `provider_tiers`、`managed_reload`。用这些能力的应用本来就该查能力位;缺省构建照旧全报。

## 单元与 feature

| 单元 | `agix` / `agixd` 的 feature | 缺省 |
|---|---|---|
| 遥测、录制与回放 | `telemetry`(`otel` 隐含它) | 开 |
| hooks | `hooks` | 开 |
| 文件式长期记忆 | `memory`(`agents` 隐含它) | 开 |
| 权限规则引擎、plan mode | `permissions` | 开 |
| Bash、Read、Write、Edit、Grep、Glob、NotebookEdit、Monitor、worktree 工具 | `coding-tools`(也在 `coding` 档里) | 开 |
| 调度器与 cron 工具 | `schedule` | 开 |
| 设置与 skill 的文件监听 | `watch` | 开 |
| 配置、项目、导入、场景与 `daemon.doctor` | `admin-rpc` | 开 |
| 会话导出、导入与搜索 | `history-archive` | 开 |

从 0.5.1 起没有 feature 隐含 `permissions`(0.5.0 里 `hooks`、`coding-tools`、`mcp`、`agents`、
`plugin-packages` 隐含它):`default-features = false` 又要规则引擎的,显式写上 `permissions`。`log-filter` 带 `tracing-subscriber`,
`agix` 与 `agixd` 总是打开它。用缺省 feature 的应用什么都不用改。

## 没编进某个单元时

- **方法。** 属于未编入单元的方法仍在方法表里,调用得到 `METHOD_NOT_FOUND`,`error.data.module` 是单元名
  (例如 `session.calls` 的 `telemetry`、`daemon.setHooks` 的 `hooks`、`exec.run` 与 `session.setPermissionMode`
  的 `permissions`、`config.get` 的 `admin-rpc`)。
- **hooks 与权限的设置(护栏,失败关闭)。** 任何一层配了 `hooks`,或配了权限的模式、规则、managed 规则,
  而对应单元没编进来:启动失败,错误写明缺哪个单元;建会话时复查,`config.set` 写 `hooks.*` 返回
  `INVALID_PARAMS`,`session.create` 的 `options` 里指定权限模式返回 `INVALID_PARAMS`;
  `EmbedConfig.host_exec = true` 启动失败(`exec.*` 要 `permissions` 与 `sandbox`)。
- **遥测、记忆、调度的设置。** 启动时 warn 并忽略该段;`session.create` 的 `options.settings.memory` 同样。
- **遥测的回放。** 录制模式 `record` warn 并忽略;`replay` / `rerun` 不忽略:在设置里启动失败,在
  `session.create` 里 `INVALID_PARAMS`,`data` 带 `module` 与 `field`——悄悄忽略回放会把一次确定的重放
  变成真实计费的模型调用。
- **没有 `permissions` 时的工具权限。** 内核用 `PermitAll`,行为等于权限引擎**没有任何规则的 default
  模式**:PreToolUse hook 的拦截、工具自己的拒绝、找不到的工具、读不懂的委派规则、任何写法的凭据路径一律
  拒绝,改写宿主 skill 目录、系统文件与毁灭性命令行(`/etc/passwd`、`rm -rf /`)也一样,有人值守也不问;宿主策略的 deny 照旧、ask 照问、allow 放行;不出会话工作范围的调用放行;**其余的调用**——联网的
  (`Ping`)、留下以后自己动作的(durable 的 `CronCreate`)、声明了 `permit: "ask"`(缺省)的宿主工具、
  说不清自己够到哪的——有人值守时询问(hook 的 approve 可以代答),无人值守时拒绝并说明改声明
  `permit: "allow"`、打开 `permit_everything` 或编入 `permissions`。无人值守跑在最小档上、靠这些调用的宿主,
  要把自己的工具声明成 `allow`。写路径判断与有引擎时相同(`agix-rules` 的 `PathRules`,0.5.1 起)。
  0.5.1 起 `coding-tools`、`hooks`、`mcp`、`agents`、`plugin-packages` 都能在不编 `permissions` 时编译,
  会话照上面判;宿主要不问就放行,打开 `EmbedConfig.permit_everything`(`agixd --permit-everything`):
  任何模式都拒的那几样与宿主策略的 deny / ask 照旧,其余放行,相当于没有规则的 `bypassPermissions`。
- **没有 `coding-tools` 时。** 场景里点名 Bash、Read 等的不注册,与未注册的工具名同样处理;内联命令得到
  `Tool not found: Bash`;场景的工作守则只列会话有的工具。**长结果外置成文件要求会话注册了 `Read`**
  (标记会叫模型用 `Read` 读后续),没有 `Read` 就不外置,交给单条预算截断。
- **没有 `admin-rpc`、`history-archive`、`schedule`、`watch` 时。** 方法 `METHOD_NOT_FOUND`;启动时不探测外部配置
  导入;`scheduled_tasks` 不加载;磁盘上的改动不自动生效,`config.reload` 等显式重读照常。

## 最小档不再有编码工具

`agixd --no-default-features`(`agix` 的 `default-features = false`)现在是纯内核:模型、turn loop、场景、
会话、宿主工具、`AskUserQuestion`、`TodoWrite`、goal。**没有 Bash、Read、Write、Edit、Grep、Glob**,也没有
遥测、hooks、记忆、权限。靠它做"只有宿主工具的引擎"的应用不受影响;以前指望最小档里有文件与 shell 工具的,
要打开 `coding-tools`(0.5.0 里它隐含 `permissions`,0.5.1 起不再隐含)。`WebSearch` / `WebFetch`、`StructuredOutput`、cron 工具、`RunCode`
同样只随 `web`、`structured-output`、`schedule`、`ptc` 进来——别的 crate 打开了 `agix-tools` 或 `agix-runtime`
的同名开关也不会带进来。

## 直接用 `Builder` 的应用

- 没给 `Builder::permission` 时缺省 `PermitAll`。会话里有 `tools::GUARDED_TOOLS` 里的工具而没有策略,
  或设置里配了权限模式、规则而没有策略:`build()` 失败。只有内核工具的会话照常跑,按没有规则的 default
  模式判:自己写的工具不声明 `permission_facts`(缺省 `Reach::Unknown`)的,每次调用都要问,无人值守时被拒。
- 设置里配了 hooks 而既没给 `Hooks` 也没给 `HooksFactory`:`build()` 失败。
- `Builder::telemetry`、`hooks_factory`、`memory_store` 取代 `telemetry_handle`、`wake_receiver`、
  `background_hooks`、`host_hooks` 与旧的 `memory_store`;`register_builtin_tools` 不再注册编码工具,
  要用 `register_coding_tools`,也不再注册 `WebFetch`、`StructuredOutput`,它们随 `Builder::tool_groups`
  (缺省是 runtime 编进来的全部组)由 `build()` 注册。
- 给了 `task_router` 也照样计量裸客户端:会话按 `Model::meters_its_calls()` 决定包不包计量,自己包装
  路由模型的要转发这个方法,否则会被计两次。类型与函数的逐项变化见 `agix-sdk.md` 的 0.5.0 条。
