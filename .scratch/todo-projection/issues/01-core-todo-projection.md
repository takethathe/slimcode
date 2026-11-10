# 01: core Todo projection and the app re-export (expand)

**What to build:** Any consumer can obtain one read-only Todo projection from a Session's current Message history: exactly the rows a Todo panel should paint, plus the whole list's counts. This slice is verifiable without either frontend — construct a Message history, derive the projection, and assert the clipped rows, literal markers and totals. It is the expand stage of a wide refactor, so the existing full-list path stays in place and the running feature plus its tests remain green throughout.

**Blocked by:** None (can start immediately)

**Status:** ready-for-agent

- [x] `Todo projection` is a read-only value: clipped rows (literal marker, id, title and a `status` for front-end styling) plus the whole list's `total` and `done`. It owns neither the fold state nor the full Todo list.
- [x] One public pure function in core's Todo derivation module produces it from the current Message history, beside the fold, window and marker logic; `slimcode-app::todo` re-exports it. There is exactly one derivation exit for the two panels.
- [x] It is recomputed on every call and never cached, persisted or carried across Sessions. An emptied Todo list yields an empty projection, never the previous counts.
- [x] The five-row window keeps the shipped behaviour: with no `in_progress` show the last five; otherwise keep every `in_progress` visible when the span fits, anchor on the first when the span is too wide, and show the first five when more than five are in progress. One table-driven case set at this seam covers window, markers, counts, empty state and clearing.
- [x] `TodoStatus::mark()` is the sole source of `- [ ]` / `- [*]` / `- [x]`; the projection carries those literals rather than letting a frontend recompute them.
- [x] The existing `replay_todos`, window-start function, window constant, `render()` and `tool_result` remain public and unchanged in this slice; no existing test is edited and the workspace test suite stays green. Making them private belongs to ticket 04.
- [x] Tool results still return the full Todo list plus one `next:` line, with the unchanged `match:` and error replies. `CompactSummary.todo_snapshot`, the session-log format and `kept_count` are untouched — the projection is never persisted.
- [x] No new wire event, variant or command; ADR-0032 D5 still holds.
- [x] TDD red → green → refactor; `cargo fmt` and clippy `-D warnings` are clean for the touched crates.

## Comments

- 2026-11-10: `/to-tickets` 拆成 4 张，用户批准，granularity 与 blocking edges 不变。本张是 wide refactor 的 expand 阶段、frontier ticket，可立即开始；刻意保留水平切片形态，因为把投影值并进两个前端会各自再建一份、反而毁掉单一 seam。

- 2026-11-10: implemented. TDD red (`project` missing, 5 compile errors) → green (`slimcode-core --lib` 133 passed, +2 new projection tests). `TodoProjection` / `TodoProjectionRow` / `project` live in `crates/core/src/todo.rs` beside fold / window / marker, re-exported by `crates/app/src/todo.rs`. One table-driven case set covers empty, three markers, no in_progress, anchored / late / paired in_progress, >5 in_progress, clearing and recompute. `replay_todos`, `window_start`, `WINDOW`, `render()`, `tool_result` untouched; no existing test edited. Gates: `cargo fmt --all --check`, clippy `-p slimcode-core -p slimcode-app --all-targets -D warnings` (0 warnings), `cargo test --workspace --lib` 180 passed with proxies unset.
