# 02: TUI adapter renders the Todo projection

**What to build:** In the TUI the Todo panel still paints the same folded `todo (done/total)` line and the same five three-state rows, but the CLI adapter now consumes the one Todo projection and hands the TUI finished rows. This slice is verifiable end to end with `TestBackend` buffer assertions and the tmux smoke cases, while the TUI crate keeps zero `slimcode-*` dependencies.

**Blocked by:** 01 (core Todo projection and the app re-export)

**Status:** ready-for-agent

- [x] The CLI adapter derives its rows solely from the Todo projection; `RenderItem::TodoList` keeps its variant name but changes shape, and `App::apply` receives finished rows with no derivation logic left in the TUI.
- [x] `TodoState` and the render-time marker match are deleted; the three-state literals come only from the Rust projection, so there is no third copy of the marker table.
- [x] The folded line, the three-state height (0 rows / 1 row / up to 5 rows), `Ctrl+T` in both idle and running turns, the completion popup's layering and the anchored input box and Footer all keep their shipped behaviour.
- [x] The three existing `route_event` trigger points are unchanged; the TUI still has zero `slimcode-*` dependencies (ADR-0014).
- [x] Existing `TestBackend` layout assertions and all four tmux smoke cases pass; rendering assertions feed finished rows instead of recomputing a window.
- [x] No new wire variant, no session-log change, and no change to tool results, Compaction or resume behaviour.
- [x] TDD red → green → refactor; `cargo fmt` and clippy `-D warnings` are clean for the touched crates.

## Comments

- 2026-11-10: 用户批准拆分。只依赖 01（投影值必须先存在），与 03 无依赖、可并行；它和 03 一起构成按 blast radius 分批的 migrate 阶段。

- 2026-11-10: implemented. TDD red at the TUI seam (`TodoRow` had no `mark`/`tone`, `TodoTone` missing) → green. `RenderItem::TodoList` keeps its variant name; `TodoRow` now carries the projection's literal `mark` plus a display-only `TodoTone`, `TodoState` and the render-time marker match are gone, `TODO_VISIBLE` and both `take`/`min` clips are gone. `todo_rows` / `todo_item` in the CLI adapter copy `slimcode_app::todo::project` and only map status → tone. CLI window case tests deleted (window now asserted once at the core seam); one adapter test asserts the finished rows, one the empty state; a new TUI test proves an unknown marker `- [?]` is painted verbatim. Gates: `slimcode-tui`/`slimcode` lib+bins 181 passed, tmux smoke 4/4 (12.59s), architecture 10/10, clippy `-D warnings` 0, fmt clean.
