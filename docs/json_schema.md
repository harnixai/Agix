# JSON Schema 子集

引擎校验的 JSON Schema 都来自外面：宿主工具的 `input_schema`、会话的 `output_schema`（结构化输出）、
MCP server 弹出表单的 `requested_schema`、插件 `[[function]]` 的 `input_schema`，以及脚本里的
`agix.json.validate`。这些都由同一个校验器（crate `agix-json-schema`）判，它实现的是下面这个子集。

## 支持的关键字

| 类别 | 关键字 |
|---|---|
| 类型与取值 | `type`（单个或数组）、`enum`、`const` |
| 数值 | `minimum`、`maximum`、`exclusiveMinimum`、`exclusiveMaximum`、`multipleOf` |
| 字符串 | `minLength`、`maxLength`（按 Unicode 码点数）、`pattern`、`format`（见下） |
| 数组 | `items`、`prefixItems`、`contains`、`minContains`、`maxContains`、`minItems`、`maxItems`、`uniqueItems` |
| 对象 | `properties`、`patternProperties`、`additionalProperties`、`propertyNames`、`required`、`dependentRequired`、`minProperties`、`maxProperties` |
| 组合 | `allOf`、`anyOf`、`oneOf`、`not`、`if` / `then` / `else` |
| 引用 | `$ref`、`$defs`、`definitions`、`$anchor`、`$id` |

旧草案的写法也认：`items` 写成数组（元组）配 `additionalItems`，draft 4 的布尔
`exclusiveMinimum` / `exclusiveMaximum`，值全是名字数组的 `dependencies`（等同 `dependentRequired`）。
`$schema` 不影响判定。

数字按值比较：`1` 与 `1.0` 相等，`1.0` 是整数。

## 子集之外

- **规范里有校验作用、这里没实现的关键字，编译时拒绝**，错误点名关键字和它在 schema 里的位置：
  `unevaluatedProperties`、`unevaluatedItems`、`dependentSchemas`、值是 schema 的 `dependencies`、
  `$dynamicRef`、`$dynamicAnchor`、`$recursiveRef`、`$recursiveAnchor`。不会出现"写着规则却没检查"。
- **规范之外的关键字是注解**，照规范忽略：`title`、`description`、`default`、`examples`、
  `nullable`、`x-…` 之类都可以写。
- **`$ref` 只解析 schema 内部的**：`#`、`#/…`（JSON Pointer）、`#名字`（`$anchor`），以及指向
  schema 里某个 `$id` 的。指到外面的编译时拒绝，不联网也不读文件。
- **`pattern` / `patternProperties`** 用 ECMA-262 写法，`\d`、`\w` 只匹配 ASCII，`.` 不匹配换行
  符；前瞻、后顾、反向引用与 `(?i)` 之类的内联标志编译时拒绝（匹配保证线性时间）。

## `format`

只有 `agix.json.validate` 检查 `format`，而且只查这八种：`date-time`、`date`、`time`（RFC 3339，
时间要带时区）、`email`、`uri`（绝对 URI）、`uuid`、`ipv4`、`ipv6`。其余的 format 名和其余场合的
`format` 都是注解。

## 上限

- 一次校验把子 schema 套到值的各部分上至多一百万次，嵌套至多 512 层；超过就停下，算不合格
  （`agix.json.validate` 抛 `json.too_complex`）。长度、`pattern`、`format` 检查每扫 64 字节的
  字符串、`enum` 每个选项、`uniqueItems` 每个元素、`patternProperties` 对每个属性名的每个模式，
  都各算一次，所以一次校验的耗时有界，与值多大无关。两个分支对同一处递归的 schema 代价随深度指数
  增长，会停在这里；树、链表这类普通递归不受影响。
- schema 嵌套至多 128 层。
- 一次至多报 100 条错误；错误里的值超过 120 个字符截断。

## 错误

每条错误有三项：`instancePath`（值里的位置，JSON Pointer，根是空串）、`schemaPath`（拒绝它的
关键字在 schema 文档里的位置）、`message`。模型看到的工具错误和插件拿到的 `invalid_input` 是
"位置: 消息"一行一条。
