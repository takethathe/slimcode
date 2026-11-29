# 05: Frontend entry points for steering and follow-up

**What to build:** expose the SDK's steering / follow-up surface through the GUI, the TUI and the FFI, so a human can steer a running turn and queue a follow-up from any front end, and can see or withdraw the pending entries. Deferred from the mechanism slices on purpose (01–04 land core/app/sdk only): this ticket exists so the front-end work is not forgotten, and it must not start before the mechanism's public names and event rules are fixed. `spec.md` is the source of truth for names and semantics.

**Blocked by:** 02, 03, 04 (mechanism slices; queued-state event/withdraw behaviour depends on all three)

**Status:** resolved

- [x] GUI: submitting while a turn is running routes to `steer` instead of being rejected; queued entries are visible (a `queue_update`-style host event or polling — decided against the mechanism spec) and can be withdrawn; aborting returns undelivered text to the composer, so nothing is silently lost.
- [x] TUI: the same steering / follow-up affordances and the same abort-withdraw behaviour, asserted at the frame-buffer level like other TUI behaviour.
- [x] FFI: additive C symbols for steering, follow-up and withdrawing pending entries (`include/slimcode.h` + JSON wire, error path via `last_error`), with the zero-dependency Node demo extended; no breaking change to the existing 13 symbols.
- [x] Replay stays honest: injected messages render as ordinary user messages. The mechanism spec adds no message metadata, so the docs must state that a replay cannot tell an injected user message from a typed prompt (pi's known limitation) rather than implying it can.
- [x] Front-end entry points never drop a queued entry silently: a full queue surfaces the error to the user, and disposal clears pending entries.
- [x] Tests: GUI behaviour through the host observer seam; TUI via frame buffer; FFI via the Node demo / a Rust ABI test; docs (`docs/development.md` front-end sections + any new ADR note) updated.

- 2026-11-28: 三个前端并行落地（各自一个 worktree / 分支，按 GUI → TUI → FFI 顺序 rebase 进集成分支）。
  **SDK 面未加任何 API**：三端都只调 `steer` / `follow_up` / `clear_pending`；队列可见性由宿主自己记账
  （GUI `QueueMirror`、TUI `Inner::queued`），因为机制规格有意不加 peek 与队列事件。
- **GUI**（`gui/src-tauri` + `gui/ui`）：controller 新增 `steer` / `follow_up` / `clear_pending` 命令与
  `queue` wire 事件（`{kind:"queue",steering:[…],follow_up:[…]}`，队列变化 / 撤回 / 送达 / 换会话 / dispose
  时整表推送）；`cancel` 改为先 abort 再 withdraw，返回 `PendingMessages` 供输入框回填。输入框在回合运行中
  Enter → `steer`、Cmd/Ctrl+Enter 或 Follow-up 按钮 → `follow_up`；队列条显示待交付文本（steer / follow-up
  徽标）与 Withdraw；队列满时错误上浮且文本留在输入框。devshot 确认了队列条与三个按钮的真实渲染
  （调试构建，临时注入 running/pending 状态后已还原）。
- **TUI**（`crates/tui` + `crates/cli`）：运行中输入框保持可编辑，Enter → `Effect::Steer`、Alt+Enter →
  `Effect::FollowUp`、Esc → cancel + `withdraw_pending()` 回填（保留期间新打的字）；待交付条目先渲染为
  dim `queued steering: …` / `queued follow-up: …` 行，送达时原位替换成普通用户消息块；运行边框与
  `/help` 广告按键；队列满或 disposed 的错误进 notice 并把文本交回输入框；换会话丢弃队列行。
- **FFI**（`crates/ffi`）：ABI 仍为 1，13 → 16 个符号（加法）：`slimcode_session_steer` /
  `slimcode_session_follow_up`（`int32_t`，0 / -1 + `last_error`）与 `slimcode_session_clear_pending`
  （`char*`，`{"steering":[…],"follow_up":[…]}`）；头文件、`abi_contract` 符号清单、零依赖 Node demo
  （`smoke.mjs` + `demo.mjs`，61 + 10 checks）同步扩展，既有 13 个符号签名与所有权不变。
- **回放诚实性**：`docs/development.md` 的 TUI / GUI / FFI 三节各写一段——交付后的 steering / follow-up
  就是普通 user 消息，无标签无元数据，所以 replay / `messages_json` / JSONL 无法把它与手打 prompt 区分，
  pi 同样如此；TUI 只把自己那行 `queued …` 在位替换，不假装能还原来源。
- 测试：GUI `cargo test`（91 + 5）与 Vitest（111）覆盖 steer 路由 / 队列条 / 撤回 / 满队列 / dispose，
  其中 `steering_while_a_turn_runs_is_queued_and_reaches_the_next_request`、
  `stop_hands_undelivered_text_back_to_the_composer`、`dispose_clears_pending_entries`；TUI 帧缓冲用例
  `enter_while_a_turn_runs_queues_a_steering_message`、`alt_enter_while_a_turn_runs_queues_a_follow_up`、
  `withdrawing_hands_the_queued_text_back_to_the_composer`、`a_delivered_queued_entry_becomes_an_ordinary_user_message_block`、
  `a_rejected_queue_entry_returns_to_the_composer` 及端到端 `steering_while_a_turn_runs_enters_the_next_request_and_the_transcript`
  / `a_follow_up_while_a_turn_runs_is_answered_in_the_same_run` / `an_aborted_turn_hands_the_queued_text_back_and_never_delivers_it`；
  FFI `tests/steering.rs`（6 条）+ 扩展后的 Node demo。
- 已知边界（记录不修）：宿主用「送达的 user 消息文本」匹配撤销队列条目，若待交付文本与 prompt 逐字节相同，
  显示上可能提前一条边界弹出（纯展示层）；TUI 的 steering 文本只进内存 ↑ 召回，不写 CLI `HistoryStore`。
- 验证（集成分支上重跑）：`cargo fmt --all --check`、workspace clippy 0 warning/0 error、
  `cargo test --workspace` 42 个 target 全绿（含 `tui_smoke` 4/4）、`gui/src-tauri` fmt/clippy/test、
  `gui/ui` `tsc --noEmit` + `npm run build` + `npm test`、`bash crates/ffi/demo/run.sh` PASS。
