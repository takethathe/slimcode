# 03: SDK after-iteration hook

**What to build:** SDK 宿主可以通过 `with_after_iteration` 注册单个创建时固定的 After-iteration hook，在既有 `post_iteration` 边界运行：仅当模型以 tool calls 结束一个迭代、其 Tool batch 已落库且下一轮 provider 请求尚未发出时（含全部工具被 `pre_tool` skip 的批次）。`AfterIterationCtx` 提供刚结束迭代的 1-based 迭代号、含刚落 tool results 的完整 history 只读快照、可多次按序调用的 `append_user_message`（走内核 staging，进入 Message history、`AgentEvent::Message`、`session.messages`、JSONL Session log、续会回放与下一轮 provider 请求）、以及 `set_thinking` / `reset_thinking`、`set_temperature -> Result<(), String>` / `reset_temperature`。hook 返回 `Continue` 或 `Stop`：`Stop` 走既有 `Abort` 路径，已追加消息仍按序 flush 后以 `Completed` 结束，不新增 `StopReason` 或事件变体；hook 返回 `Err` 走 provider 错误失败路径，未 flush 的追加与配置变更不生效。

**Blocked by:** 02

**Status:** resolved

- [x] `AgentSessionOptions` 提供 `with_after_iteration`，接受单个 `Arc<dyn Fn(&mut AfterIterationCtx) -> Result<IterationAction, String> + Send + Sync>` 并在创建时固定；`AgentSession` 保持 `Send + Sync`。
- [x] hook 只在 tool-call 迭代的 `post_iteration` 运行（含全部被 `pre_tool` skip 的批次）；不在最终回答的 would-stop 边界（`before_stop`）、取消、`pre_tool` abort 或 provider 报错时运行。
- [x] ctx 暴露 1-based 迭代号；`messages()` 是含本批次工具结果的完整 history 只读视图，宿主无法经 ctx 直接可变改写已有消息。
- [x] `append_user_message` 可多次调用、按调用顺序 flush；每条消息进入下一轮 provider 请求、`session.messages()`、JSONL Session log 与续会回放，并作为 `SdkEvent::Message`（`usage: None`）发出。
- [x] `Continue`：追加消息 flush 后下一迭代运行并看到它们；`Stop`：仍先按序 flush 追加消息，再以 `Completed` 结束（一次 `Stop` 事件、一次 `after_turn`），不新增 `StopReason` 或事件变体。
- [x] ctx 的 `set_thinking` / `set_temperature` 对后续迭代 sticky；`reset_*` 回退到静态/base 层；非有限 `set_temperature` 返回 `Err` 且不写入覆盖。
- [x] hook 返回 `Err`：本轮失败（`after_turn` 不运行、`prompt` 返回 `Err`、会话日志按 error 边界收尾），本轮已累积的追加消息与配置变更均不生效。
- [x] SDK 公共面集成测试用注入的脚本化 provider 断言请求消息、返回的 `StopReason`、事件顺序、会话消息、日志与回放；`prompt_async` 路径行为一致。
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` 零告警；未注册 hook 时等价基线不变。

## Comments

- 2026-12-19: 由 `/to-tickets` 从 `spec.md` 拆分；对应 spec 的 §3、§6 与 user stories 18–34、39、41。
- 2026-12-19: 实现提交 `0c0d94b787e74033cd91c495a123743c2525e6b5`（feat(sdk): add after-iteration hook option and adapter）；验收清单已逐项确认。
