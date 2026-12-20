# Bot harness：默认 bot preset 与可替换组件

本文说明 SDK 作为通用 harness 时，bot 侧组件落在哪里、如何组装，以及哪些接缝留给后续的可选模块。术语见根目录 `GLOSSARY.md`，决策见 `docs/adr/0038-sdk-universal-harness-bot-preset-and-host-shim.md`（D3/D4/D5）。

## 分层

所有 bot harness 实现都在 `crates/app`（前端无关的引擎层）；`slimcode-sdk` 只做精选重导出，不新增内部 crate，也不在 `app` / `core` / `sdk` 引入 tokio。宿主只依赖 `slimcode-sdk` 即可组装一整轮。

| 组件 | 位置 | 职责 |
| --- | --- | --- |
| `BotPreset` | `slimcode_app::preset` | 默认 hook bundle：每轮 provider 请求前的 Governance、`after_tool` 的工具结果管线、中断回合的回滚，以及经 typed builder 挂载的 context / approval / subagent / turn-context 模块与 turn-end 组件；各项可分别关闭或替换 |
| `PressureAnchor` / `governance_pre_chat` | `slimcode_app::governance` | 单一窗口锚派生所有限制；在 `pre_chat` 边界修孤儿、回填缺失结果、microcompact、snip、工具结果预算 |
| `consolidate` / `apply_consolidation` | `slimcode_app::consolidation` | 独立的 turn-end 组件：按预算汇总旧段、写入历史存储、物理驱逐、把游标与摘要写入 session meta |
| `BotContextInput` | `slimcode_app::bot_context` | 每轮 system prompt 组装：bootstrap 模板、有效记忆文档、上次 consolidation 摘要、每轮 runtime context |
| `BotSessionStore` / `BotSession` | `slimcode_app::bot_session` | slimbot 兼容的 JSONL + meta sidecar + `{channel}:{chat_id}` id + 内存态 ephemeral session |
| `approval` 模块 | `slimcode_app::approval` | 可选风险闸：风险级 / 控制档、pending 存储、网关决策、Ask 回合末兑现、pending 回合合并与 pin 保护、无人值守 Deny（ADR-0038 D6） |
| Provider 失败分类与路由 | `slimcode_app::provider_error` | 按 HTTP 状态 + 结构化 `error.code` / `error.type` 分五类；AuthQuota → 告警、ContextLength → 降压、其余原地失败 |
| 工具结果后处理管线 | `slimcode_app::tool_result` | 非空兜底、统一错误格式、长结果落 `tool-results/` 并保留头尾预览；`BotPreset` 默认挂载 |
| 路径沙箱 / protected seam | `slimcode_app::path_sandbox` | 先做 workspace 路径解析再判 protected 文档；`memory/MEMORY.md` 是唯一可写 funnel |
| 每轮 `TurnContext` | `slimcode_app::turn_context` | 同步内核线程上的 thread-local（无 tokio），工具可读 channel / chat / origin，run 结束清理（含 provider 错误路径） |
| `AgentDefinition` / `AgentRegistry` / `load_registry` | `slimcode_app::agent_definition` | `agents/*.md` frontmatter 校验、可用代理清单与可注入上下文的 `prompt_section`；保留工具名（`cron` / `subagent`）拒绝 |
| `ToolCatalog` / `ToolOverrides` | `slimcode_app::tool_catalog` | 工具名 → factory：区分「存在哪些工具」与「本次 run 挂哪些」，单 run 覆盖可命名 catalog 之外的工具 |
| `SubagentRuntime` / `subagent_tool` | `slimcode_app::subagent` | opt-in 子代理：并发闸、ephemeral 内存会话、同步嵌套 run、宿主回调 seam 回投结果、`subagent` 工具 |

SDK 侧重导出以上类型与入口函数，`Engine::Preset::Bot(BotPreset)` 和 `AgentSessionOptions::with_bot_preset` 分别供直接驱动 Engine 的宿主与走 SDK `AgentSession` 的宿主使用。

### `BotPreset` 的 typed builder

宿主通过 builder 提供自己的输入，默认行为始终可用：

- `with_workspace(dir)`：governance 的 microcompact 把被压缩的旧结果完整写入 `<dir>/tool-results/<call_id>.txt` 并把占位符指向该路径；工具结果管线也把超长结果落盘到同一目录。未设置 workspace 时不写文件，microcompact 保留旧结果原文（不会声称一个没写过的路径）；经 SDK `AgentSession` 使用 bot preset 时，创建会话会把 workspace 补成会话 cwd。
- `with_context(BotContextInput)` / `with_context_provider(Fn() -> BotContextInput)`：配置后 SDK 每轮用 `BotContextInput::system_prompt()` 组装 system prompt（bootstrap / memory / last summary / runtime context），替代 code preset 的 Environment / context files / skills 组装；直接驱动 Engine 的宿主也可用 `BotContextInput::build` 构造自己的 `Context`。
- `with_approval(runtime)`（`approval_bot_preset(base, runtime)` 等价）：挂载审批模块的 `pre_turn` / `pre_chat` / `pre_tool` / `after_turn` hooks。
- `with_subagent(registry)`：挂载代理清单 `pre_turn` hook；`mount_subagent(runtime, registry)` 一次返回 preset 与 `subagent` 工具。
- `with_turn_context(ctx)`：安装每轮 `TurnContext`；清理由 run 结束时的扩展 guard 保证，provider 错误路径也会清理。
- `with_turn_end(component)`：设置 bot 会话的 turn-end 组件（如 `ConsolidationTurnEnd::into_turn_end()`）。bot 会话不设置时不做 turn-end，不会回退到 code preset 的 checkpoint compaction。
- `with_failure_router(router)`：SDK 在失败回合把分类结果交给该 router（告警 / 降压 / 原地失败）。
- `without_governance()` / `without_rollback()` / `without_tool_result_pipeline()`：分别关闭默认组件。

`with_extra_hooks(factory)` 仍保留为可组合扩展接缝，用于追加自定义相位 hook。

### 通用小项如何挂载

- `ToolResultPipeline` 由 `BotPreset` 默认挂载为 `after_tool` hook：非空兜底、统一错误格式、超长结果落盘与头尾截断直接作用到进入 history 前的工具结果消息；`anchor` 与 governance 共用同一个窗口锚，单次结果预算不会漂移。未配置 workspace 时只做内存处理（不落盘）。
- `turn_context_phase_hooks(ctx)` 可在 `pre_turn` 安装 context；`with_turn_context(ctx)` 走同一实现，并在 run 结束时（含 provider 错误）清理。工具执行期间用 `current_turn()` / `current_turn_origin()` 读取。需要绝对作用域控制的宿主仍可用 `with_turn_context(ctx, || …)` 包住整轮（RAII，含 unwind）。
- 路径解析与 protected 判定是两个纯函数：`WorkspaceSandbox::validate_path_sandbox` 先解析，`refusal_for_write` 后判定；`resolve_and_guard` 把两步合并成文件写入工具的 seam。宿主提供 bootstrap protected 清单，SDK 不读文件。
- Provider 失败分类是纯函数 `provider_error::classify(status, body)`（或 `classify_run_error` 直接吃 SDK 的 `Err(String)`）；`ProviderFailureRouter` 持有宿主的告警 / 降压回调，对分类结果调用 `apply`。告警去重与强制 consolidation 属于宿主产品层，SDK 只负责分类、路由与回调分发。

code preset 不挂载以上任何 hook，等价基线保持绿。

## 一轮 bot turn 的组装

1. 宿主用 `BotContextInput` 组装 system prompt：`with_bootstrap` / `with_memory_document` / `with_last_summary` / `with_runtime_context`，通过 `BotPreset::with_context` 或 `with_context_provider` 交给 preset（后者每轮调用一次以注入动态 runtime context）。文档和模板全部由宿主提供，SDK 不读文件。
2. 创建 `AgentSession` 时调用 `with_bot_preset(preset)`。该会话仍走既有的生命周期事件、steering、provider policy、after-turn 与 turn-end 管线，因此发出的 `SdkEvent` 与 code 会话同一套词汇（`TaskStarted` / `PreIteration` / `PostIteration` / `AssistantMessage` / `ToolCall` / `ToolResult` / `TaskCompleted` / `TurnFinished` / `Compacted`）。
3. Governance 在每个 provider 请求前生效：所有限制都是 `PressureAnchor` 的函数，宿主换窗口即整体缩放，不能单独调某一项。配置了 workspace 时 microcompact 真正写入 `tool-results/<call_id>.txt`，未配置则保留旧结果原文。
4. 回合结束的 consolidation 是**独立**组件：默认 code 会话仍用 `compaction_turn_end`，bot 会话不挂载 checkpoint compaction（只运行 preset 的 `with_turn_end`，或什么都不做）。`consolidate` 失败（provider 报错、取消、空摘要）不改历史；`apply_consolidation` 先写摘要再改内存态与 meta，任何写存储失败都回滚内存态。保留前缀（`protected_prefix > 0`）使被驱逐段不再位于日志头部时，apply 会重写会话日志并重置游标，保证 reload 与内存 survivors 一致。
5. 中断（cancel / guardrail / phase abort）由 bot preset 的 `after_turn` hook 回滚到 `initial_message_count`；provider 错误不触发 `after_turn`，由宿主决定如何处理，`TurnContext` 由扩展 guard 清理。

## 子代理（opt-in）

子代理是 ADR-0038 D7 的可选模块，code preset 不挂载。宿主用 `load_registry(agents_dir, known)` 从 `agents/*.md` 加载并校验定义（frontmatter 声明 name / description / tools / deliver / thinking / timeout_secs；未知或保留工具名 `cron` / `subagent` 的 definition 被拒绝而不会遮蔽其它文件），`AgentRegistry::prompt_section()` 生成 `# Available Agents` 段落。

- **挂载**：`BotPreset::default().with_subagent(registry)` 挂载代理清单 `pre_turn` hook（同一 registry 上反复构建 preset 安全；空 registry 是 no-op）；`mount_subagent(runtime, registry)` 一次返回带该 hook 的 preset 与 `subagent_tool(runtime)`。宿主把 tool 加入自己的工具集即获得完整设施。
- **ToolCatalog**：`register(name, factory)` 登记可用工具；`build_with_overrides(wanted, overrides)` 按名称构建本次 run 的工具集，per-run override 优先且可命名 catalog 之外的工具，未知名称跳过。
- **并发闸**：`with_max_concurrent(n)` 设上限；`AcquireMode::RejectWhenFull` 立即返回 `StartReject::Busy`，`AcquireMode::WaitForSlot` 阻塞等空位，许可在 run 结束（含 panic）时释放。
- **嵌套 run**：`start_and_wait` 在调用线程（内核线程）上同步跑完，`start` 把结果交给宿主 seam 后返回；每次 run 用 `BotSession::ephemeral` 承载任务，不落 JSONL/meta、不进 consolidation。定义体作为 system prompt，`ToolCatalog` 按其工具集装配工具，provider 由宿主 `ProviderFactory` 每次新建，thinking 覆盖与超时按定义生效。
- **结果回投**：每个结束的 run 把 `SubagentResult`（agent / run_id / origin / ok / elapsed_s / body）送到宿主 `ResultSink`；`compose_result` 生成 `[Subagent result]` 文本供宿主路由回原会话。`subagent` 工具不允许被子代理声明，避免并发上限自我放大。

## 替换与关闭

- `BotPreset::without_governance()` / `without_rollback()` / `without_tool_result_pipeline()` 分别关闭默认 hook；`with_anchor` 换窗口锚；`with_workspace` 换持久化根目录。
- `with_extra_hooks(factory)` 仍是可组合扩展接缝，用于追加自定义相位 hook；内置模块用 typed builder 挂载（见上）。
- turn-end 通过 `BotPreset::with_turn_end` 或 `AgentSessionOptions::with_turn_end` 替换或关闭（`noop_turn_end`）；宿主可直接调用 `consolidate` + `apply_consolidation` 使用自己的存储与历史 sink。
- Pin 保护分两层：审批模块的 `LiveApprovals::clamp_boundary` 给出 `ConsolidationPin::summary_end`，把待审批回合挡在摘要段之外；`ConsolidationPin::protected_prefix` 则是保留前缀（这些消息留在 survivors 头部不被摘要），非零前缀的驱逐由 `apply_consolidation` 以日志重写 + 游标归零落地。

## 审批模块（opt-in）

审批是 bot 侧的可选风险闸，code preset 不挂载、等价基线不受影响。宿主提供「工具名 → `RiskLevel`」映射表（`RiskTable`）——SDK 的 `Tool` trait 不带风险元数据；控制档 `LevelControls` 默认 `exec` / `external_send` 为 `Ask`、其余为 `Allow`，`ApprovalConfig.tools` 的逐工具覆盖优先。

```rust
use slimcode_sdk::approval::{ApprovalConfig, ApprovalRuntime, RiskLevel, approval_bot_preset};
use slimcode_sdk::{BotPreset, RiskTable, TurnKind};

let mut table = RiskTable::new();
table.insert("shell".into(), RiskLevel::Exec); // host-owned risk table
let runtime = ApprovalRuntime::new(ApprovalConfig::default(), table, "cli:default", TurnKind::Attended);
let preset = approval_bot_preset(BotPreset::default(), runtime);
// 等价于 BotPreset::default().with_approval(runtime)
// AgentSessionOptions::with_bot_preset(preset) — approval hooks ride the typed builder.
```

- **决策**：`pre_tool` 是唯一闸点。`Allow` 执行；`Deny` 用模型可读的 `DENIED:` 文本拒绝且不执行；`Ask` 写 pending、用 guidance 结果占位（工具不执行），并把 owner 待审批清单 staged 为用户消息，模型据此收束本回合——guidance 留在历史里供下一回合合并，同一 `(tool, args)` 重放时兑现并发出 `SdkEvent::ApprovalRedeemed`。无人值守（`TurnKind::Unattended`）的 `Ask` 当场拒绝且不写 pending。
- **pending 生命周期**：`ApprovalStore` 仅内存、不落盘（重启即 fail closed）；`begin_turn` 过期 TTL 并标记可兑现记录，`end_turn` 清理未兑现记录；相同 `(tool, args_hash)` 的提议去重；不匹配的重放按 veto 拒绝。
- **历史合并 / 提示注入**：`pre_chat` 用 `merge_approval_rounds` 把已兑现的重放折回原始调用、把未兑现的 guidance 改写为失败文本（绝不删除，避免悬空 `tool_call`）。
- **pin 保护**：`LiveApprovals::collect` 给出仍 live 的 approval id 集合；`protect_start` / `clamp_boundary` 把待审批回合钉在 user 边界上，宿主把 `clamp_boundary` 的结果作为 `ConsolidationPin::summary_end` 交给 `consolidate_with_pin`（`ConsolidationTurnEnd::with_pin`），防止该回合被摘要驱逐。
- **事件**：兑现时 SDK 在 `after_turn` 排空 `RedeemedApprovals` 扩展并发 `ApprovalRedeemed`（携带 `EventMeta`）；未挂载审批的会话不会产生该扩展，故不发事件。

## 兼容性

code preset 的 Compaction 与 bot preset 的 Consolidation 是两个独立 turn-end 组件，互不读取对方状态；code preset 等价基线保持绿。bot session 的 JSONL / meta / 历史文件沿用 slimbot 的磁盘格式，旧文件可直接恢复。
