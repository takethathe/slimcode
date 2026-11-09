# 04: GUI Todo 卡片

**What to build:** In the desktop GUI the same Todo list appears as its own card above the Card view list in the right column. It is visually a card but data-independent: it arrives with the Session snapshot, folds on click, hides when the list is empty, and is entirely outside the Card generator's regeneration, LRU and three-card rules. This slice is demoable on its own in a running webview, including a devshot screenshot that confirms the real rendering rather than only a unit test.

**Blocked by:** 01 (Todo 工具与状态派生闭环)

**Status:** ready-for-agent

- [ ] The Tauri host calls the app-layer replay function while assembling the Session snapshot and includes the Todo list there; message, turn_finished and compacted refreshes carry it with no new Channel event, command or wire variant.
- [ ] The card sits above the scrolling Card list, below the column header; the overall app layout is unchanged and the card is fully hidden for an empty Todo list.
- [ ] Clicking the card header folds and unfolds it following existing card mouse interactions; there is no `Ctrl+T` and no global key listener, because the webview reserves Ctrl/Cmd+T. The folded state shows `done/total` progress.
- [ ] Expanded shows at most five rows with the same window behaviour, mirrored table-driven cases and three-state symbols as the TUI; `- [*]` is drawn by the Todo panel itself and never routed through the Markdown renderer.
- [ ] The card registers no Card kind, never enters the cards array, never goes through the Card generator, and is unaffected by LRU, per-turn regeneration and the three-card cap, so ADR-0030 remains intact.
- [ ] Switching or resuming a Session refreshes the card from the snapshot and never displays the previous Session's Todo list.
- [ ] jsdom + testing-library tests cover empty, folded, expanded, window clipping and Session switch; a devshot screenshot of the running webview confirms the actual rendering.

## Comments

- 2026-11-08: breakdown approved as-is. Blocking edge stays at 01 only; the card mirrors the TUI window case table rather than waiting on 03.
- 2026-11-08: implemented. Notes for the record: the component is `gui/ui/src/components/TodoPanel.tsx` (renamed from `TodoCard` to match the GLOSSARY term, whose `Todo panel` entry lists `Card` under `_Avoid_`); it still renders as a bordered panel above the Card list. devshot captured on a real webview (`.scratch/todo/devshots/gui-todo-card.png`, gitignored) showing `1/3` and all three markers, via a temporary auto-resume hook that was reverted before the gates reran. Because `@tailwindcss/vite` hangs in `vite dev` in this environment, the screenshot was taken against `vite build` output served on the configured `devUrl` with `tauri dev --no-dev-server-wait -c '{"build":{"beforeDevCommand":""}}'`.
- 2026-11-08: one documented coupling: collapsing the whole Card column also folds this panel, because it is one sidebar with one collapse control (ADR-0032 D7). The panel keeps its own fold inside the column; it is still outside the Card generator, LRU and the three-card cap.
