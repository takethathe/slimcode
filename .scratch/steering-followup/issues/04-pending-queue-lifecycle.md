# 04: Withdraw and refuse pending input

**What to build:** the lifecycle a host needs around the two queues. `clear_pending` withdraws undelivered steering and follow-up text and hands it back so the composer can be refilled; `dispose` clears both queues and makes every later call fail instead of swallowing text; a cancelled or failed turn keeps undelivered entries for the next prompt by demoting leftover steering into follow-up. Nothing leaves the system undelivered except through an explicit withdraw or disposal.

**Blocked by:** 02, 03

**Status:** resolved

- [x] `AgentSession::clear_pending() -> PendingMessages` drains both queues and returns each queue's texts in push order; nothing removed this way is ever delivered; clearing an empty pair returns empty vectors. Entries demoted from steering at a turn's end are reported under `follow_up`.
- [x] `dispose` clears both queues, then its existing teardown; afterwards `steer`, `follow_up` and `prompt` all return the disposed error, with no panic or hang.
- [x] A cancelled or failed turn does not clear pending entries: leftover steering is demoted into follow-up (see 03) and survives into the next turn, where it is answered as a follow-up.
- [x] Withdrawing mid-turn does not disturb the current provider request or an already-delivered message.
- [x] Tests drive the public API only: withdraw returns the texts and they never reach the provider; dispose rejects later calls; a cancelled turn demotes steering to follow-up and the next turn delivers it at would-stop.
- [x] `docs/development.md` SDK surface list gains `clear_pending`/`PendingMessages` and states the bounded-queue and disposal rules.
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` clean and `cargo test` green.

## Comments

- 2026-11-28: see `spec.md` §5 and ADR-0033 D5. Split from 02/03 so each earlier ticket stays a narrow vertical; this ticket is the one that makes the "no silent loss" rule complete.

- 2026-11-28: 落地。新增 `AgentSession::clear_pending() -> PendingMessages`（`PendingMessages { steering,
  follow_up }`，`Clone + Debug + Default + PartialEq + Eq`，带文档、crate root 直接可见）：一次 drain 两个队列，
  各自按 push 顺序交还，空对返回空 vec；撤走的文本既不到 provider 也不进 history（证据
  `clear_pending_returns_both_queues_in_push_order_and_never_delivers`）。D7 降级的条目报在 `follow_up` 下，
  且追加在已排队的 follow-up 之后（`clear_pending_reports_steering_demoted_by_a_cancelled_turn_under_follow_up`
  与 `..._by_a_failed_turn_...`，两条都用真实第二线程在 provider 请求在途时 steer，随后取消/报错）。
  `dispose` 现在先清空两个队列，再走原有 teardown（丢监听器、cancel、关 bus），之后 `steer` / `follow_up` /
  `prompt` 统一返回 `"session is disposed"`（`dispose_clears_both_queues_and_rejects_later_calls`）；幂等且任意
  线程可调（`dispose_is_idempotent_and_callable_from_any_thread`，4 线程 × 2 轮）。取消/报错的回合不清队列：
  残余 steer 降级进 follow-up，下一回合自己的 would-stop 才送达
  （`a_cancelled_turn_keeps_pending_text_for_the_next_turn_which_answers_it_at_would_stop`）；在途回合中途
  `clear_pending` 不打断当前请求、也不动已送达的消息
  （`withdrawing_mid_turn_leaves_the_request_in_flight_and_delivered_messages_alone`）。全部 7 条测试只走公共
  `AgentSession` API + 脚本 provider（新文件 `crates/sdk/tests/pending_lifecycle.rs`）。
- 关键决定：disposed 旗标从 `Inner` 移到 `AgentSession` 上的 `AtomicBool`，`steer` / `follow_up` 因此不必等回合
  的 take/put 锁就能拒绝死句柄；但 `dispose` 只在**持有会话锁时**翻转它，使 `prompt` 的「检查旗标 + reset
  cancel」与 dispose 的「置位 + cancel」不会交错（原有防丢 cancel 的保证不变）。`enqueue` 在 push 之后再查一次
  旗标：与 dispose 撞车的 push 会被 drain 掉并回 disposed 错误，而不是留在一个死句柄里。`clear_pending` 不查
  disposed——dispose 已清空两队列，返回空对即可。
- 偏差：`dispose` 里的 drain 相对 ticket 措辞放在「置位之后、原有 teardown 之前」；置位必须先于 drain，
  否则并发 `steer` 可以在 drain 之后入队、被死句柄悄悄留下。`docs/development.md` 的 sdk crate 行与「可移植
  Engine」一节补了 `clear_pending` / `PendingMessages`、有界 64 全量 drain、dispose 拒绝规则与旗标加锁纪律。
- 遗留：前端（GUI/TUI/FFI）仍在 ticket 05；队列状态事件仍未定。
