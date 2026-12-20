# SDK 通用 harness 与前端单一依赖边界

Status: ready-for-agent

> 上游调研：`/Users/takethat/Downloads/Work/slimbot/.scratch/slimcode-sdk-research/research.md`（2026-10-24）与本轮 slimbot harness / slimcode SDK 边界 / GUI·TUI 功能面三份盘点（2026-12-20）。
> 本文来自 grill-with-docs 访谈，逐条决策见 ADR-0038、ADR-0039（并修订 ADR-0011 / 0021 / 0022 / 0023 / 0024 / 0037）。术语见 `GLOSSARY.md`。

## Problem Statement

slimcode 的 SDK 目前是「前端嵌入面」：`AgentSession` 把 code preset 的上下文、compaction、工具与持久化焊在一起，Engine 只备好了循环内核与八个 Phase hook，没有 bot harness。结果是两件事同时卡住：

1. **slimbot 无法用 SDK 替换自己的 agent loop 与主要 harness**：审批（风险级 / Ask 回合末兑现）、子代理运行时、记忆服务与 Consolidation、上下文治理（drop_orphan / backfill / microcompact / snip）、带 meta 的会话存储、Provider 失败分类、工具结果后处理管线等通用 harness 能力都在 slimbot 自己的实现里；SDK 也没有这些模块，也没有对应的 bot preset。
2. **slimcode 自己的前端没有完全依靠 SDK**：`crates/cli` 直接依赖全部内部 crate（110 处引用），`gui/src-tauri` 直接依赖 `slimcode-app` 的六个子系统（会话目录、技能、配置、Todo 投影、上下文估算、compaction）；`turn_end` 组件类型与 `SpanRecorder` 未从 SDK 导出；`SdkEvent` 只有四个变体，无法承载 bot 宿主需要的任务 / 迭代 / 审批生命周期事件。

## Solution

把 `slimcode-sdk` 变成**唯一的公开嵌入面**，同时服务两类宿主：

- **code 面**：`AgentSession`（code preset）与前端服务面，slimcode 的 CLI / TUI / GUI / FFI 只依赖 `slimcode-sdk`（TUI 另依赖零依赖的 `slimcode-tui` widget crate）。
- **Engine / bot 面**：在 `app` 内落地 slimbot 的通用 harness（bot session store、Memory service、Consolidation、Governance、Approval module、Subagent runtime、ToolCatalog、工具结果后处理管线、Provider 失败分类与路由、路径沙箱 / protected 文档拒绝 seam、TurnContext task-local），经 `slimcode-sdk` 暴露组件与默认 **bot preset**；同步内核不变，slimbot 侧用薄 **Host shim** 适配 async provider / tool 并消费事件流；产品层（通道、调度、触发器、Dream、notes、卡片、codemode、MCP、trace 后端等）留在 slimbot。

`SdkEvent` 只增不删地并入 slimbot 的生命周期事件（带 `run_id` / `turn_kind` / 宿主扩展 map），FFI 与 GUI wire 追加对应 kind、ABI 仍为 v1。实施按三阶段推进：契约与前端收口 → bot harness 进 SDK → slimbot 接入并删除旧 harness。磁盘格式与旧会话保持兼容。

## User Stories

1. 作为 slimbot 维护者，我想只依赖 `slimcode-sdk` 就能接入引擎与 harness，以便不再直连 slimcode 的内部 crate。
2. 作为 bot 宿主，我想要一个开箱即用的默认 bot preset（context 组装、governance、审批、persist+rollback、consolidation、usage/事件），以便从可用基线起步并按需逐项替换。
3. 作为 bot 宿主，我想注入自己的 bootstrap 模板、记忆文档与每轮 runtime context，以便 slimbot 的动态上下文语义不变。
4. 作为 bot 宿主，我想让 governance（drop_orphan / backfill / microcompact / snip / tool-result 预算）从单一窗口锚派生全部限制，以便上下文长度规则不漂移。
5. 作为 bot 宿主，我想要 Memory service（category 文档、可插拔 backend、关键词检索、写前快照、历史游标），以便长期记忆与检索保持原样。
6. 作为 bot 宿主，我想把 Consolidation 作为 turn-end 组件（摘要写历史存储、旧消息物理驱逐、游标写 meta），以便会话压缩维持 slimbot 模型。
7. 作为 bot 宿主，我想让 code preset 的 Compaction 与 bot preset 的 Consolidation 互不共享状态地共存，以便两种模型都不受对方干扰。
8. 作为 bot 宿主，我想要带 meta（consolidation 游标、`last_summary`、token ratio）与 Ephemeral session 的 Bot session store，以便会话、记忆与游标原样迁移。
9. 作为 slimbot 用户，我想迁移后仍能加载旧会话文件，以便不丢失任何对话或记忆。
10. 作为 bot 宿主，我想要 Approval module（风险级、控制档、pending 列表、Ask 回合末兑现、pending 回合合并与提示注入、pin 保护、无人值守 Deny），以便审批生命周期完整保留。
11. 作为 bot 宿主，我想自己提供「工具名 → 风险级」映射表，以便风险策略仍由产品面决定且 SDK 的 `Tool` trait 不被改动。
12. 作为子代理作者，我想从 `agents/*.md` 加载定义并通过 ToolCatalog 选择可用工具（含单 run 覆盖），以便子代理复用同一引擎。
13. 作为 bot 宿主，我想要 Subagent runtime 的并发闸、Ephemeral session、同步嵌套 run 与结果回投回调 seam，以便主循环与触发器共用同一个子代理闸。
14. 作为 bot 宿主，我想要 Provider 失败分类与路由（AuthQuota → 告警、ContextLength → 降压、Transient / ContentFilter / Other → 原地失败），以便失败处理语义不变。
15. 作为 bot 宿主，我想要工具结果后处理管线（非空保证、错误格式、长结果落盘与头尾截断）、workspace 路径沙箱与 protected 文档拒绝 seam，以便工具安全约定保留。
16. 作为 bot 宿主，我想要每轮 `TurnContext` task-local 承载 channel / chat / origin，以便工具读取轮次上下文时无需显式传参。
17. 作为 bot 宿主，我想让 ``memory_search`` 与 ``subagent`` 工具随对应 SDK 模块内置，以便依赖这些模块的宿主不必再自造。
18. 作为 async 宿主，我想用 Host shim 在专用内核线程上把 async provider / tool 包成同步 Operand，以便 slimcode 不引入 tokio。
19. 作为 async 宿主，我想通过 runtime-agnostic 事件流消费事件，以便在自己的 tokio runtime 里驱动 SDK。
20. 作为 bot 宿主，我想要更细的生命周期事件（task started/completed/failed、pre/post iteration、assistant message、tool call/result、approval redeemed）并携带 `run_id`、`turn_kind` 与宿主扩展 map，以便 TaskHook 对等迁移。
21. 作为既有 FFI / GUI 宿主，我想旧事件 kind 的语义与相对顺序保持不变，以便新事件不会破坏现有消费者。
22. 作为既有 FFI 宿主，我想新 kind 只是追加、未知 kind 可忽略且 `abi_version` 仍为 1，以便二进制兼容。
23. 作为 slimbot 维护者，我想以 slimbot 全量测试 + 网关集成测试 + 旧数据加载作为接入门禁，以便旧 harness 只在等价后删除。
24. 作为 CLI/TUI 开发者，我想 `crates/cli` 只依赖 `slimcode-sdk` 与 `slimcode-tui`，以便前端不再接触引擎内部 crate。
25. 作为 TUI 开发者，我想 SDK→`RenderItem` 翻译、斜杠命令分发与会话/技能接线留在二进制 crate 内且只用 SDK 类型，以便 widget crate 保持零依赖。
26. 作为 GUI 开发者，我想 Tauri 宿主只依赖 `slimcode-sdk`，以便去掉对 `slimcode-app` 的六个子系统耦合。
27. 作为前端开发者，我想从 SDK 拿到 Session catalog（list / resume / delete / snapshot / title），以便 picker 与侧栏不直读会话存储。
28. 作为前端开发者，我想从 SDK 拿到技能存储、`/skill:name` prompt 预处理与补全候选，以便技能体验在 TUI / GUI 一致。
29. 作为前端开发者，我想从 SDK 拿到四层配置解析与宿主覆盖，以便 GUI 的 `gui.toml` 设置路径不变。
30. 作为前端开发者，我想从 SDK 拿到 Todo 投影、上下文占用 / 用量估算、显示映射、命令注册表与输入历史，以便共享前端逻辑有唯一归属。
31. 作为前端 / 宿主开发者，我想 `TurnEndComponent` 及其助手与 `SpanRecorder` 从 SDK 导出，以便自定义时不需要第二个依赖。
32. 作为 GUI 开发者，我想卡片生成改用 SDK 重导出的 provider 类型，以便它仍是 GUI 自有功能且不引入 `app` 依赖。
33. 作为 GUI / FFI 开发者，我想各自的 wire 枚举保持自己的编码、但对新 `SdkEvent` 做穷尽匹配，以便遗漏变体在编译期报错。
34. 作为 CLI / TUI / GUI 用户，我想现有行为不变，以便这次改造对外不可见。
35. 作为维护者，我想架构测试断言新的依赖矩阵，以便边界不会被悄悄破坏。
36. 作为测试作者，我想只通过 SDK 公共 API 注入脚本化 provider 与假工具来驱动 bot 组件，以便测试只断言外部行为。
37. 作为测试作者，我想 code preset 等价基线仅因有意的事件扩展更新、旧事件仍逐项断言，以便没有隐藏行为变化混入。
38. 作为维护者，我想 bot harness 落在 `app`、由 `sdk` 组装与重导出且不新增内部 crate，以便分层保持简单。
39. 作为维护者，我想开发期用 path 依赖、接口稳定后钉 git rev，以便迭代快且 CI 可复现。
40. 作为 bot 宿主，我想 code preset 不挂载审批与子代理等模块，以便其默认路径与等价基线不受影响。

## Implementation Decisions

### 总原则

- **迁移边界**：通用 harness 进 slimcode（`app` 实现、`sdk` 暴露）；产品层留 slimbot（通道、MessageBus / SessionRunner 队列、cron / heartbeat / trigger、Dream / topic proposal、notes、reflection、卡片生成、desktop 壳、codemode 沙箱、MCP 连接器池、executor、身份 / 投递、bootstrap 模板与 protected 清单、config schema / 热更新、trace 后端 File/OTel、产品工具 message / send_file / cron / trigger / notes / executor / codemode / web_fetch）。
- **执行模型**：同步内核不变；SDK 不依赖 tokio；async 宿主在自己的薄 **Host shim** 里用 `Handle::block_on`（在专用非 tokio 内核线程上）把 async provider / tool 包成同步 Operand，并用事件流消费事件。若 shim 被证明结构性不可行，退路是可选 async-operand 适配 crate，而非内核或 SDK 引入 tokio。
- **workspace 落点**：bot harness 实现全部落 `crates/app`，`slimcode-sdk` 只做公开面组装与 curated re-export；不新增内部 crate，架构矩阵 `sdk → app` 不变。
- **跨仓依赖**：slimbot 开发期 path 依赖 `../slimcode/crates/sdk`，接口稳定后钉 git rev 或发布包。
- **兼容**：slimbot 的磁盘布局与 JSONL / meta / history / memory 形状不变，旧会话可直接续用。

### Stage 1 — 契约与前端收口（ADR-0039）

1. **`SdkEvent` 只增不删**：
   - 保留 `Display(DisplayItem)`（流式增量 / 渲染项）、`Message`、`TurnFinished`、`Compacted`，语义与相对顺序不变。
   - 新增语义生命周期变体：`TaskStarted`、`TaskCompleted`、`TaskFailed`、`PreIteration`、`PostIteration`、`AssistantMessage`、`ToolCall`、`ToolResult`、`ApprovalRedeemed`。
   - 新变体统一携带通用元数据：`run_id`、`turn_kind`（attended / unattended）、宿主扩展 map（slimbot 的 owner 身份、attachments 放扩展，不进 SDK 字段）。
   - 渠道侧状态通知（宿主 `TaskHook` 的 status 通道）不进 `SdkEvent`，留宿主。
2. **wire 与 ABI**：FFI 模块与 GUI wire 枚举为每个新变体追加 kind；既有 kind 的 payload 与顺序不变；映射保持穷尽匹配（无通配臂）；`abi_version` 保持 1；C 头文件文档与 TS wire 类型同步更新。
3. **SDK 前端服务面**（curated re-export + 缺接缝处新增 SDK 函数 / 快照结构，不造第二套 DTO）：
   - Session catalog：list / resume / delete / snapshot / title（基于会话存储，TUI picker 与 GUI 侧栏改用它）。
   - Skills：`SkillStore`、`prepare_user_prompt`（`/skill:name` 展开）、`complete_in`（含技能补全候选）。
   - Config：四层解析与宿主 `Overrides`（GUI `gui.toml` 设置路径）。
   - Todo 投影：`todo::project` 的只读会话 Todo list。
   - 用量 / 窗口估算：`estimated_context_window`、`estimate_total_tokens`（footer、HUD、压缩阈值）。
   - 显示映射：`map_event`、`usage_summary`。
   - 命令面：`slimcode-commands` 注册表、别名、usage、预测与 `gui_applicable`。
   - 输入历史：`HistoryStore`。
   - 修复泄漏：`TurnEndComponent`、`compaction_turn_end`、`noop_turn_end` 与 `SpanRecorder` 从 SDK 导出。
4. **前端切换**：
   - `crates/tui` 保持零 `slimcode-*` 依赖。
   - `crates/cli` 仅依赖 `slimcode-sdk` + `slimcode-tui`；TUI adapter（SDK→`RenderItem` 翻译、斜杠命令分发、会话/技能接线、thread-local emit 桥）留在二进制内。
   - `gui/src-tauri` 仅依赖 `slimcode-sdk`；卡片生成改从 SDK re-export 引入 `Provider` / `BailianProvider` / `ProviderConfig` / `CancelToken` / 消息类型，仍是 GUI 自有功能，不新增一次性 LLM API。
   - `crates/ffi` 保持只依赖 `slimcode-sdk`；每个前端保留自己的 wire 枚举，SDK 不出共享 wire DTO。
   - `crates/cli/tests/architecture.rs` 收紧断言上述矩阵。
5. **code preset 等价基线**：仅因新增生命周期事件有意更新；旧事件顺序与内容仍逐项断言。

### Stage 2 — bot harness 进 slimcode（ADR-0038）

6. **Bot session store**：
   - 迁入 slimbot 会话存储模型：追加式 JSONL + meta（consolidation 游标、`last_summary`、`char_per_token_ratio`）、`{channel}:{chat_id}` 会话 id、Ephemeral session（仅内存、跑完即弃、不持久化不进 consolidation）。
   - 与 slimcode 的 project-partitioned **Session store** 并存，由宿主 / preset 选择；磁盘格式兼容。
   - 同会话串行队列、`SessionRunner`、MessageBus、渠道派发留 slimbot。
7. **Memory service + Consolidation + Governance + bot preset**：
   - Memory service：category 文档、可插拔 backend、关键词索引检索、写前快照、历史游标；文档与模板由宿主提供。
   - Consolidation：turn-end 组件，摘要写历史存储 + 旧消息物理驱逐 + 游标写 meta；与 code preset 的 Compaction 互不共享状态、互不读取。
   - Governance：provider 请求前治理（drop_orphan / backfill / microcompact / snip / tool-result 预算），全部限制从单一窗口锚派生。
   - 默认 bot preset：context（bootstrap 模板 + 记忆注入 + 每轮 runtime context）、governance、审批 hooks、persist + rollback、consolidation、usage / 事件；组件全部可替换。
8. **Approval module**（opt-in，code preset 不挂）：
   - 风险级、控制档、Approval config / store（pending）、GateDecision、Ask 回合末兑现、pending 回合合并 `merge_approval_rounds` 与提示注入、pin 保护（不被 consolidation 驱逐）、无人值守 Deny（不写 pending）。
   - 风险表「工具名 → 风险级」由宿主提供；**不修改 SDK `Tool` trait**。
9. **Subagent runtime**（opt-in，code preset 不挂、bot preset 默认挂）：
   - `AgentDefinition` 与注册表（`agents/*.md` frontmatter 校验、prompt section）、ToolCatalog（工具名 → factory，区分「存在哪些工具」与「本次 run 挂哪些」，支持单 run 覆盖）、SubagentRuntime（全局并发闸、Ephemeral session、同步嵌套 run 运行在内核线程、结果回投宿主回调 seam）、`subagent` 工具。
10. **随迁移归入的通用小项**：
    - Provider 失败分类（AuthQuota / ContextLength / Transient / ContentFilter / Other）与路由（告警 / 降压 / 原地失败）。
    - 工具结果后处理管线：非空保证、错误格式、长结果落盘（`tool-results/` + 预览）与头尾截断。
    - workspace 路径沙箱与 protected 文档拒绝 seam。
    - 每轮 `TurnContext` task-local。
    - `memory_search`、`subagent` 工具随对应模块内置。
11. **bot 组件测试**：每个模块在 slimcode 内以脚本化 provider / 假工具测试外部行为，语义参照 slimbot 现有测试。

### Stage 3 — slimbot 接入（ADR-0038）

12. **Host shim**：slimbot 侧适配模块（async Provider / Tool → 同步 Operand、delta 桥接、事件流 → TaskHook / broadcast）。
13. **替换**：slimbot 的 `AgentRunner` / `AgentLoop` 核心与 harness 调用切到 SDK（bot preset + 组件），保留产品层。
14. **门禁**：slimbot 全量 `cargo fmt` / `clippy` / `test`、网关集成测试、旧会话/记忆数据加载全部通过；之后删除 slimbot 旧 harness 与重复实现。

## Testing Decisions

**什么构成好测试**：只断言外部可观察行为——事件流序列与顺序、返回值 / `StopReason`、落盘文件与可回放性、审批决策与 pending 生命周期、consolidation 产物与游标、子代理并发与结果回填、span 起止与属性、依赖矩阵——不断言内部结构或实现细节。

**测试 seam（从高到低，优先已有 seam）**：

1. **SDK 公共 API（主 seam）**：`create_agent_session` / bot preset 构造 / `Engine` 公开面 + 脚本化 `FakeProvider` + 假工具，驱动一轮或一个 run，在事件流、返回值和落盘产物上断言全部外部行为。
2. **架构测试 seam**：`crates/cli/tests/architecture.rs` 断言新矩阵——`tui` 零依赖，`cli` 只依赖 `sdk` + `tui`，`ffi` 只依赖 `sdk`，`gui`（在 `gui/src-tauri` 本地测试中）只依赖 `sdk`，内部边 `sdk → app` 不变，`core`/`app`/`sdk` 不出现 tokio。
3. **wire seam**：FFI 的 ABI 契约 / turn stream 测试（新增 kind 追加、旧 kind 不变、`abi_version` 不变、未知 kind 忽略）；GUI 宿主测试（新事件映射、settings、session catalog 接线）与前端 reducer 类型测试。
4. **等价基线 seam**：`crates/sdk/tests/equivalence_baseline.rs` 与 `crates/app/tests/equivalence_baseline.rs` 仅更新有意新增的生命周期事件，旧事件仍逐项断言。
5. **接入验收 seam（跨仓）**：slimbot 全量测试 + 网关集成测试 + 旧数据加载测试作为 Stage 3 门禁。

**被测模块**：`core`（最小改动）、`app`（bot harness 组件与 bot preset）、`sdk`（公开面与前端服务）、`ffi`（wire 增量）、`cli`（依赖切换与适配）、`gui/src-tauri`（依赖切换与 wire）、slimbot（Host shim 与替换）。

**先例**：`app::runner` 的 FakeProvider / RecordingRenderer；`crates/sdk/tests/` 的会话编排集成测试；`crates/ffi/tests/` 的 `abi_contract` / `turn_stream`；`crates/cli/tests/architecture.rs`；slimbot 的 `src/runner/tests.rs`、审批与 consolidate 测试作为行为语义参照。

**行为级测试清单（示例）**：

- 事件：新增生命周期事件的种类、顺序与元数据；旧事件（Display / Message / TurnFinished / Compacted）顺序与内容不变；宿主扩展 map 透传。
- wire：FFI / GUI 每个新 kind 的输出形状；旧 kind 逐字节不变；穷尽匹配在新增变体时报编译错误。
- 前端服务：Session catalog 的 list / resume / delete / snapshot；技能预处理与补全；配置解析与覆盖；Todo 投影；占用估算；显示映射；命令预测；输入历史。
- 依赖：`cli` / `gui` / `ffi` 只依赖 `sdk`（cli 另含 `tui`）；`tui` 零依赖；无 tokio 泄漏。
- 存储：bot session store 的 meta / 游标 / ephemeral 行为；旧 slimbot 会话文件原样加载；两种 store 并存互不干扰。
- 记忆 / consolidation / governance：Consolidation 写历史与游标、驱逐旧消息；与 code preset Compaction 并存互不干扰；governance 各类修复与预算生效。
- 审批：Allow / Ask（回合末兑现）/ Deny；pending 合并与提示注入；pin 保护；无人值守 Deny 不写 pending；宿主风险表生效且 `Tool` trait 未变。
- 子代理：定义加载与校验；ToolCatalog 覆盖；并发闸；ephemeral 会话不落盘；嵌套 run 结果回投。
- 小项：Provider 失败分类与路由；工具结果后处理与截断；路径沙箱与 protected 拒绝；`TurnContext` 可见性。
- 门禁：code preset 等价基线；slimbot 全量与网关集成测试。

## Out of Scope

- **产品层留 slimbot**：通道（CLI / WebUI / Feishu）、`MessageBus`、`SessionRunner` 同会话队列、cron / heartbeat / trigger（源、虚拟源、订阅、Dispatcher）、Dream、topic proposal、notes、reflection / run digest、卡片生成、desktop 壳、codemode 沙箱、MCP 连接器池、executor、身份 / 投递 / owner-primary、bootstrap 模板与 protected 清单、config schema 与热更新、trace 后端（File / OTel）、产品工具（message / send_file / cron / trigger / notes / executor / codemode / web_fetch）。
- **SDK 不引入 tokio**；不加 async operands（保留为 shim 不可行时的退路）。
- **FFI 不加回调 ABI**；async facade 仍不暴露给 FFI；`SdkEvent` 不并入 `TaskHook` 的 status 通知。
- **SDK 不拥有共享 wire DTO**、不提供一次性辅助 LLM API、不含 TUI adapter 或终端 / UI 概念。
- **不新增内部 crate**；不改变 slimbot 磁盘格式，不做迁移工具。
- **范围外功能**：Dream / notes / reflection 的整理与提案逻辑不进 SDK。

## Further Notes

- **文档**：ADR-0038（通用 harness 进 SDK、bot preset、host shim、归属与兼容）与 ADR-0039（`SdkEvent` 统一与前端单一依赖边界）；GLOSSARY 新增 Bot session store、Ephemeral session、Consolidation、Governance、Memory service、Approval module、Subagent runtime、ToolCatalog、Session catalog、Host shim。
- **建议工单切片**（发布时可拆到 `issues/`）：01 `SdkEvent` 生命周期变体 + FFI/GUI wire 增量与基线更新；02 SDK 前端服务面 + 泄漏修复；03 三前端依赖切换 + 架构测试收紧；04 bot session store + 会话目录；05 Memory service + Consolidation + Governance + bot preset；06 Approval module；07 Subagent runtime + ToolCatalog；08 Provider 失败分类 / 工具结果管线 / 路径沙箱 / TurnContext / 内置工具；09 slimbot Host shim + 替换 + 清旧 harness。
- **风险**：Host shim 的运行期语义（在专用非 tokio 线程上驱动 tokio 上下文工具）需在 Stage 3 早期用真实 slimbot 工具验证；不可行时按 ADR-0038 D2 退到可选 async-operand 适配 crate。
