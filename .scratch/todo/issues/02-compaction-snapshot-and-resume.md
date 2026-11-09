# 02: Compaction 与 resume 保住 Todo 状态

**What to build:** A long Session that triggers Compaction keeps its Todo list. At compaction time the full list is folded into a Todo snapshot on the CompactSummary; resuming starts from that snapshot and replays only the messages appended after compaction, so an `add` from the Kept tail is never applied twice. Repeated compactions inherit automatically, and an old session log that predates the field opens with an empty list rather than erroring. This slice is verifiable end to end by comparing the resumed Todo list against the live one, without any front end.

**Blocked by:** 01 (Todo 工具与状态派生闭环)

**Status:** ready-for-agent

- [ ] CompactSummary gains a separate optional Todo snapshot field with a default; older logs deserialize to an empty list with no migration, rewrite or log replay.
- [ ] The snapshot is structured state, never part of the summary text or previous_summary; it is never injected into model context and the checkpoint's `to_llm` behaviour is unchanged.
- [ ] Compaction writes the full Todo state as it stands at compaction time, replaying the live Message history including the Kept tail; no slicing at the keep boundary is needed when writing.
- [ ] Replay starts from the snapshot and skips the CompactSummary itself plus its `kept_count` Kept tail messages, replaying only newer messages — the reason is that load and live compaction both shape Message history as `[CompactSummary] [Kept tail] [new messages]`, even though the append-only log physically places the checkpoint between the Kept tail and the new messages.
- [ ] After several compactions, including a Kept tail that contains an older checkpoint, the resumed list still equals the live list with no duplicate Todos; `kept_count` keeps its ADR-0025 meaning and is only reused as the skip offset.
- [ ] No new session-log record type is introduced: append-only writes, unknown-type skipping and the load reconstruction order all stay as they are.
- [ ] Table-driven cases at the replay seam cover the snapshot start, the `kept_count` skip, multi-compaction inheritance, a missing snapshot field and an empty list; existing compaction and session-load tests are extended rather than replaced.

## Comments

- 2026-11-08: breakdown approved as-is. Blocking edge stays at 01 only; resume correctness after Compaction is owned here, not by the front-end tickets.
- 2026-11-09: the compaction writer now calls `todo::save(messages)` instead of `replay_todos(messages)`; the read side is `todo::restore(snapshot, newer_messages)`, composed by `replay`. `CompactSummary` types the field as `Option<TodoSnapshot>`. JSON shape and legacy-log fallback are unchanged.
- 2026-11-09: the "extended rather than replaced" half of the last criterion was actually missing — there was no test going through `SessionStore::load`. Added `session::tests::a_reloaded_log_replays_the_same_todo_list_as_the_live_one`: it writes a real log in disk order (`[Kept tail] [CompactSummary] [new messages]`) with `kept_count = 2`, loads it, and asserts the derived list equals the live one with no duplicated `add` and no reused id. The SDK equivalence golden gained exactly one line (the checkpoint now carries `todo_snapshot`), regenerated deliberately with `SLIMCODE_UPDATE_BASELINE=1` and reviewed.
