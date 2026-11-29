# 01: Core prefactor — `before_stop`, staged user messages, and one bounded queue

**What to build:** the enabling kernel change, with no host-visible behavior yet. An eighth phase `before_stop` runs when the model stops and the loop would otherwise end; `RunState::stage_user_message` lets any phase stage user messages; the kernel flushes staged messages through the same path as naturally produced ones (history + `AgentEvent::Message`) before the next provider request. One bounded FIFO of user texts (`UserMessageQueue`, capacity 64) replaces `InjectQueue`, plus the two queue-to-phase adapters that the steering and follow-up slices build on. This is a prefactor: it lands first so 02 and 03 are small, but it is verifiable on its own at the core loop seam.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] `PhaseHooks` gains `before_stop`; it runs exactly once per run only when the model returned `FinishReason::Stop`, in registration order, with the same `HookAction` contract as `pre_chat`; cancel, error, iteration cap and timeout never run it.
- [x] The kernel continues the run after `before_stop` iff at least one message was staged during that phase; a `Continue` with nothing staged is treated as a stop (fail-safe, covered by a test). One `Stop` event and one `after_turn` per run are unchanged.
- [x] `RunState::stage_user_message(text)` exists; hooks stop pushing into `state.messages` directly. After each phase's hooks run, the kernel flushes the staged messages in order — pushes each into **Message history** and emits `AgentEvent::Message` with `usage: None` — before continuing.
- [x] `UserMessageQueue` (capacity `USER_MESSAGE_QUEUE_CAPACITY` = 64) exposes exactly `new` / `push` / `drain`, is `Clone` over a shared thread-safe buffer, and `push` on a full queue returns an error naming the capacity. No `with_capacity`, `len`, `is_empty` or separate `clear`; `InjectQueue` and `INJECT_QUEUE_CAPACITY` are removed.
- [x] `drain_user_messages_pre_chat(queue)` and `drain_user_messages_before_stop(queue)` stage everything queued, in push order.
- [x] Tests at the loop seam: a staged pre-chat user message reaches history and the message sink before the provider call; a `before_stop` staged message continues the loop and produces one more request; the no-staging guard stops; `before_stop` does not run on cancel; queue push/drain order and full-error behaviour.
- [x] No steering/follow-up vocabulary enters core — this ticket lands the generic phase and queue vocabulary only.
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` clean.

## Comments

- 2026-11-28: split out of the `/grill-with-docs` design; see `spec.md` §1–3 and ADR-0033. Deliberately not a vertical slice: it is the prefactor both verticals depend on, and it stays verifiable through core loop tests.

- 2026-11-28: 实现落地。core `agent.rs`：`PhaseHooks` 增 `before_stop`（`BeforeStop(GateHook)`），在
  `FinishReason::Stop` 分支、最终 assistant `Message` 事件之后运行；`Continue` 仅在本次相位 stage 了
  消息时续跑（`flush_staged` 返回条数 == 0 即停止，fail-safe），cancel/error/iteration cap/timeout
  路径不进入；`Abort` 照旧收尾，仍只有一次 `Stop` 事件与一次 `after_turn`。`RunState` 增
  私有 `staged` 缓冲 + 公共 `stage_user_message`，`take_staged`/`flush_staged` 为内核私有：每个相位
  （`pre_turn` / `pre_chat` / `after_chat` / `post_iteration` / `before_stop`）钩子跑完后按序 push
  history 并发 `AgentEvent::Message { usage: None }`，是 staged 文本唯一的 emit 点。
  `InjectQueue` / `INJECT_QUEUE_CAPACITY` / `clear` / `len` / `is_empty` / `with_capacity` /
  `drain_injections_pre_chat` 全部删除，换成 `UserMessageQueue`（`new`/`push`/`drain`，容量固定
  `USER_MESSAGE_QUEUE_CAPACITY = 64`，满时 `Err` 点名容量）与 `drain_user_messages_pre_chat` /
  `drain_user_messages_before_stop` 两个 stage 适配器。app `lib.rs` 与 sdk 现有调用点仅改名接线（行为
  未变，steering/follow-up 语义留给 02–04）。core 里没有 steering / follow-up 词汇（测试字符串除外）。
- 测试（core `agent.rs` 底部，沿用 `run_with_phases` harness）：pre_chat staged 消息在请求前进入
  history + sink；`before_stop` staged 消息续跑并只多一次请求（且 after_turn 计数为 1、只有一个
  `Stop`）；bare `Continue` 不 staged 即停；cancel 等非 Stop 结束不跑 `before_stop`；队列 push/drain
  顺序与 clone 共享缓冲；满队列错误点名 64；两个适配器各自 stage 全量。ADR-0031 D2 加修订指针。
- 验证：`cargo fmt --all`、clippy JSON 流 0 warning / 0 error、`cargo test --workspace` 全绿。
