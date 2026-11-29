# 03: Follow-up — answer a queued message only when the agent would stop

**What to build:** the follow-up vertical end to end. A host queues a **Follow-up message** while a turn runs; the app layer's would-stop hook consumes it only when the model would otherwise stop, and the same run continues with one more iteration — no new prompt, no fabricated turn boundary. At a stop boundary with steering also pending, both are delivered (steering first). Delivered entries follow the same history/event contract as steering.

**Blocked by:** 01, 02

**Status:** resolved

- [x] `slimcode-app` exports `FollowUpQueue` (the shared bounded queue primitive under the follow-up name) and `follow_up_when_stopped(queue) -> BeforeStop<'static>`, which stages every queued entry in push order; with an empty queue it stages nothing and the kernel stops on its own.
- [x] `AgentSession::follow_up(text)` exists, queues outside the session lock, is callable from any thread while a turn runs, and does not interrupt the current provider request.
- [x] A follow-up queued mid-turn is consumed only at would-stop: the same run makes one more provider request with it as a user message, and there is exactly one `TurnFinished` and one `after_turn`.
- [x] A follow-up queued before the prompt is answered only after the agent's first answer.
- [x] When a turn ends (Completed, Cancelled or a provider error), leftover steering is demoted into the follow-up queue — appended after entries already queued — so it is absent from the next prompt's first provider request and is delivered at that run's would-stop instead. Entries that do not fit the follow-up queue's bound remain in steering and are delivered at the next `pre_chat`; nothing is dropped.
- [x] When both steering and follow-up are pending at a stop boundary, both are delivered with steering first, in one further request.
- [x] A full queue returns the capacity error through `follow_up`; delivered entries appear in `session.messages`, the JSONL (reload equals live state) and `SdkEvent::Message` in delivery order.
- [x] An app-level Engine test proves the follow-up hook continues a run with no SDK involvement; SDK end-to-end tests prove the host-visible behaviour, including the post-turn demotion on Completed, Cancelled and error, and the overflow fallback.
- [x] `docs/development.md` app/engine section and SDK surface list gain `follow_up`; no dead `inject` vocabulary remains.
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` clean and `cargo test` green.

## Comments

- 2026-11-28: see `spec.md` §4–5. Deliberate split: app owns the follow-up policy (queue + would-stop hook), the SDK only wires it. Blocked by 02 so both hooks are registered in one turn assembly instead of rewriting the same code twice.

- 2026-11-28: 落地。app 新增 `follow_up` 模块：`pub type FollowUpQueue = UserMessageQueue` 与
  `follow_up_when_stopped(queue) -> BeforeStop<'static>`（按 push 顺序 stage 全部条目，队列空则什么都不
  stage、内核自己停），并在 `crates/app/src/lib.rs` 导出；证据是 app 层 Engine 测试
  （`crates/app/tests/follow_up.rs`：`a_queued_follow_up_continues_the_run_without_the_sdk` 钉死「多一次请求、
  一条 `after_turn`、follow-up 排在它触发的答案之后」，`an_empty_follow_up_queue_lets_the_run_stop_on_its_own`
  钉死空队列不续跑）。SDK 新增 `follow_up: FollowUpQueue` 字段（与 `cancel` / `steering` 并列，在 `Inner`
  之外）与 `AgentSession::follow_up(text)`；每个回合的 `before_stop` 依次是 steering 适配器、然后 app 的
  `follow_up_when_stopped`，所以同一边界两者都 pending 时先 steering 后 follow-up、只多一次请求
  （`steering_and_follow_up_pending_at_one_stop_boundary_are_delivered_steering_first`）。D7 降级由私有
  `demote_leftover_steering` 在 `prompt` 里 `run_turn` 返回后执行（Completed / Cancelled / provider 报错三条
  路径共用），搬运用 core 新增的 `UserMessageQueue::move_front_into`：追加在已有条目之后、装不下的留在
  steering 队列等下次 `pre_chat`、绝不丢弃；无回合运行时的 `steer` 不降级。SDK 测试见
  `crates/sdk/tests/follow_up.rs`（10 条）：would-stop 送达 / pre-prompt 排队只等首个答案 / 满队列 `Err` 报容量 /
  history+JSONL+`SdkEvent::Message` 一致的送达顺序 / 真实第二线程排队不打断在途请求 / Completed（经公共
  turn-end seam 注入一条晚到的 steer）/ Cancelled / provider 报错 三种回合结束的降级 / 溢出回落到 steering。
- 偏差：为满足「装不下的留在 steering、不丢弃」，给 core 的 `UserMessageQueue` 加了一个搬运原语
  `move_front_into(&self, target) -> usize`（`push` / `drain` 之外唯一新增；仍不提供 `len` / `is_empty` /
  `with_capacity` / `clear`），配 core 单测
  `move_front_into_moves_what_fits_and_leaves_the_rest_in_order`。`docs/development.md` 的 crate 表（app / sdk
  两行）与「可移植 Engine 与八阶段管线」一节补上 follow-up 策略与 D7 降级；`inject` 词汇全仓已无残留。
- 遗留（ticket 04 的基座）：降级后的条目现在按 follow_up 报告，`clear_pending` / `PendingMessages` / disposed
  错误还没做；两队列的搬运方向固定为 steering → follow_up（`move_front_into` 的加锁顺序依赖这一约定），
  `dispose` 目前只 drain steering、未清 follow-up。
