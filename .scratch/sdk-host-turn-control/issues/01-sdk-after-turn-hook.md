# 01: SDK session-level after-turn hook

**What to build:** SDK 宿主可通过 `AgentSessionOptions::with_after_turn` 注册单个创建时固定的
`Arc<AfterTurnCallback>`，在内核既有 `after_turn` 边界运行一次。新增 `AfterTurnCtx`，只读暴露
本轮结束的 `StopReason`、已完成的迭代数、最终 history 快照；不提供任何历史改写入口。SDK
自有 `AfterTurnCallback = dyn Fn(&AfterTurnCtx) -> Result<(), String> + Send + Sync`（不是内核的
`FnMut + 'a + !Send` 类型），由 adapter 包装成重导出的 `AfterTurn<'static>` 并追加到 code
preset 的 `phases.after_turn`。hook 在 Completed / Cancelled / Abort / MaxIterations / Timeout
各路径运行一次、位于 `TurnFinished` 之前；provider 报错路径不运行。hook 返回 `Err` 经 adapter
的 `?` 传播，整轮失败、`prompt` 返回 `Err`、不发 `TurnFinished`、不 compact。`AgentSession`
保持 `Send + Sync`。代码注释英文。

**Status:** resolved

- [x] `AfterTurnCtx` / `AfterTurnCallback` 类型与文档注释存在于 SDK 公共面，内核重导出保持不变
- [x] `AgentSessionOptions` 新增 `after_turn` 字段与 `with_after_turn` builder；`new()` 默认 `None`
- [x] `AgentSession` 存储 `Option<Arc<AfterTurnCallback>>`，`create_agent_session` 透传，支持 resume 重供
- [x] adapter 追加到 code preset 的 `after_turn` 列表，顺序在其余 phase 之后
- [x] 测试：Completed / Cancelled / MaxIterations 各触发一次且 ctx 数值正确、先于 `TurnFinished`
- [x] 测试：provider 错误路径不触发；hook `Err` 让 `prompt` 失败且无 `TurnFinished` / compaction
- [x] 测试：`prompt_async` 路径行为一致；未注册 hook 时等价基线不变
- [x] `cargo fmt --all` 与 clippy 零告警

## Comments

- 2026-12-19: 由 `/grill-with-docs` 共识拆分；对应 spec D1/D2/D4。
- 2026-12-19: 实现于 `crates/sdk/src/lib.rs`；测试 `crates/sdk/tests/after_turn_hook.rs`（integration target）；全部验收通过。
