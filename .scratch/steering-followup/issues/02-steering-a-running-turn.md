# 02: Steering — redirect a running turn with a queued user message

**What to build:** the steering vertical end to end. A host calls `steer` from any thread while a turn runs; the text enters **Message history** as an ordinary user message before the next provider request, and is picked up at the would-stop boundary if the agent was already finishing. It appears in `session.messages`, in the JSONL log and as `SdkEvent::Message`, so the model, the host and the log agree. A full queue returns an explicit error. The broken `inject` API and its bypass of the message sink are removed.

**Blocked by:** 01

**Status:** resolved

- [x] `AgentSession::steer(text)` exists and is callable from any thread while a turn runs without waiting on the session lock; `prompt` stays single-flight.
- [x] Every turn assembles the code preset hooks plus steering's `pre_chat` adapter plus steering's `before_stop` adapter as `Preset::Custom`; `Preset::Code` behaviour is otherwise unchanged.
- [x] Steering queued mid-turn enters the next iteration only (the first provider call does not see it); steering queued before the turn enters the first iteration after the prompt message; a batch drains in push order and text pushed after a drain waits for the following iteration.
- [x] A steer queued during the final answer prevents the stop and is answered in the same run, with one `TurnFinished` and one `after_turn`.
- [x] Delivered entries appear in `session.messages`, in the persisted JSONL (reload equals live state) and as `SdkEvent::Message` in delivery order; a real second thread can steer a running turn.
- [x] A full queue returns the capacity error through `steer`; nothing is dropped silently.
- [x] `inject`, `InjectQueue` and the old inject-specific drain hook disappear from core/app/sdk and tests; `crates/sdk/tests/pending_inject.rs` is replaced by steering tests driving the public API with a scripted provider, including the dangling "ticket 19" comments and the "left for a later slice" note.
- [x] `docs/development.md` SDK surface list gains `steer` (and `follow_up`/`clear_pending` are added by 03/04), the phase description becomes eight, and the stale "SDK assembles exactly `Preset::Code`" claim plus `Engine::code`'s rustdoc are corrected.
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` clean and `cargo test` green.

## Comments

- 2026-11-28: see `spec.md` §5–7. Breaking on purpose (pre-1.0): `inject` is removed rather than aliased, because both its name and its history behaviour were wrong. The end-of-turn demotion of leftover steering into follow-up needs the follow-up queue, so it lands with 03; until then a late steer waits for the next prompt's `pre_chat`. GUI/TUI/FFI entry points are ticket 05 and must not start before the mechanism lands.
- 2026-11-29: SDK steering 落地。`crates/sdk/src/lib.rs`：`AgentSession::steer(text)`
  取代 `inject`，队列字段改名 `steering: UserMessageQueue`，仍位于 `Inner` 之外、紧邻 `cancel`，
  所以 `steer` 从任意线程、在回合运行中都不碰会话 take/put 锁；`dispose` 只把 `drain` 的目标
  换成同一队列。每个回合的 bundle 在 `run_turn` 里装配为「`preset::code_phase_hooks` +
  `drain_user_messages_pre_chat(steering)` + `drain_user_messages_before_stop(steering)`」，以
  `Preset::Custom` 跑；`Preset::Code` 自身语义未动。core 未改。app 侧只改 `engine.rs` 的文档
  （`Engine::code` 不再声称 SDK 直接用它、`Preset::Custom` 改为八相位措辞）。
- 测试：删除 `crates/sdk/tests/pending_inject.rs`，新增 `crates/sdk/tests/steering.rs`（8 个用例，
  全部经公共 `AgentSession` + 脚本 provider）：mid-turn 只进下一迭代、pre-turn 紧随 prompt 进首次
  请求、批量按 push 序且 drain 后 push 等下一迭代、最后一次回答期间的 steer 触发 would-stop 续跑
  （同回合仅一个 `TurnFinished`；`after_turn` 一次由 core 既有
  `before_stop_continues_the_run_when_it_staged_a_message` 覆盖）、交付项进
  `session.messages` / JSONL（reload 等于 live）/ `SdkEvent::Message` 且顺序一致、真实第二线程
  在 provider 驻留期间 `steer` 并在 10s 内返回、满队列显式 `Err`（接受数恰为 64）、dispose 带
  非空队列不 panic 不挂起。
- 文档：`docs/development.md` SDK 表面加 `steer`（有界队列、交付路径），相位章节改为八阶段并补
  `before_stop` / staged-message 两条规则，纠正「SDK 装配的就是 code preset」的旧说法。
- 偏离：本票不碰 03/04 的语义——不做回合结束的 steering→follow-up 降级，也不让 `steer` 在
  `dispose` 之后返回 disposed 错误（现状仍是旧行为：`dispose` 清空队列，之后 push 的文本留在
  无人消费的队列里，等 04 补齐拒绝语义）。GUI/TUI/FFI 未动（05）。
- 验证：`cargo fmt --all --check`、clippy JSON 流 0 warning / 0 error、`cargo test --workspace`
  38 个 test binary 全绿（921 passed / 0 failed）。
