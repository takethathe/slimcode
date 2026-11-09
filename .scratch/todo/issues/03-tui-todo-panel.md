# 03: TUI Todo panel

**What to build:** In the TUI the agent's Todo list becomes a fixed panel directly above the input box, drawn like the input box with a `todo` title. It costs no vertical space when the list is empty, folds to one progress line by default, and expands with `Ctrl+T` to show up to five checklist rows whose window automatically brings `in_progress` Todos into view. The completion popup stays above the panel and the input box and Footer never move. This slice is demoable on its own: run the TUI, let the agent add Todos, watch the panel appear and toggle it.

**Blocked by:** 01 (Todo 工具与状态派生闭环)

**Status:** ready-for-agent

- [ ] Layout order is `Transcript | 补全弹框 | Todo panel | 输入框 | Footer`; the panel takes space from the Transcript and the input box and Footer stay anchored.
- [ ] Height has three states: empty list → 0 (fully hidden), folded → 1 line, expanded → at most 5 rows clamped so a small terminal cannot squeeze out the Transcript or Footer.
- [ ] The folded line shows the `todo` title plus `done/total` progress; expanded rows render `- [ ]` / `- [*]` / `- [x]` followed by id and title, and the check box is read-only.
- [ ] `Ctrl+T` toggles folding as a pure view gesture following the existing `Ctrl+O` pattern: flip one local bool, no new Effect, no handler seam change, no CLI round trip.
- [ ] Fold state is local UI state only: not persisted, not restored on resume, and reset when the Session changes.
- [ ] The five-row window recomputes on every Todo change with no manual scrolling, using the same table-driven cases as the GUI; when `in_progress` Todos exceed five, show the first five.
- [ ] The CLI display adapter delivers the list as one new RenderItem variant; the App holds only render data plus the fold bool and never derives Todo state itself; no wire event variants are added.
- [ ] Existing hardcoded layout assertions are parameterised first so the panel's variable height does not break them; TestBackend buffer assertions then cover the three heights, the folded line, window clipping and the unchanged popup order.
- [ ] A live TUI run shows a list produced by real `todo` tool calls, folded by default and expanded on `Ctrl+T`.

## Comments

- 2026-11-08: breakdown approved as-is. The layout-assertion prefactor stays folded into this ticket; no dependency on 02.
- 2026-11-08: implemented. `Ctrl+T` also works while a turn is running (`handle_key_running` flips the same bool before its ignore path) — the list changes most during a turn, so the gesture must not be swallowed. The window rule was tightened after review: every `in_progress` row stays visible whenever their span fits the five rows, instead of anchoring on the first one only; the Rust `window_start` and the TS `todoWindow` stay mirrored case for case.
