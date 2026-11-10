# 03: GUI host and webview consume the Todo projection, with the refresh fix

**What to build:** In the running desktop GUI the Todo panel still shows `done/total` and up to five three-state rows after the host stops sending the full Todo list and starts sending the one Todo projection. The same slice closes the refresh gap: a batch whose last event is not a `message` still refreshes the panel, and a late older snapshot cannot overwrite a newer one. It is verifiable end to end in a real webview via devshot, not only through hand-built jsdom snapshots.

**Blocked by:** 01 (core Todo projection and the app re-export)

**Status:** ready-for-agent

- [x] `SessionSnapshot.todos` keeps its field name but now carries the Todo projection; host and TypeScript types change together. No new wire event or command, no version field, and no compatibility layer preserving the old array (ADR-0032 D5, Q11). Host and webview ship at the same version; dev hot reload requires a full page refresh.
- [x] `TodoPanel` renders the rows it receives. The TypeScript window helper, its table-driven case tests and the component cases that assert clipping themselves are deleted; frontend tests cover rendering, folding and session switches only.
- [x] The folded line stays `done/total` with no `rows X–Y/total` suffix; an empty projection hides the panel; click-to-fold and the local fold reset on a session swap are unchanged (ADR-0032 D7).
- [x] The refresh condition becomes "the batch contains any `message`, `compacted` or `turn_finished` event" instead of reading only the last event's kind. `turn_finished` must remain a trigger — dropping it would be a regression.
- [x] A dedicated request sequence number lets only the newest snapshot write into the panel state; `usageEpoch` is not reused; no revision field and no new event are introduced.
- [x] App-level jsdom tests cover the mount snapshot, `compacted` refresh, New session clearing, resume replacement, a batch whose last event is not a `message`, and an out-of-order late snapshot.
- [x] `tsc --noEmit`, Vitest, `vite build` and the host's Rust tests are green.
- [x] A real webview devshot following the development docs protocol confirms the folded line, the five-row window and all three literal markers; the capture is reviewed before this ticket is done. Vitest snapshots alone cannot prove the host emits the new shape.
- [x] No visible behaviour changes beyond the refresh fix; TDD red → green → refactor.

## Comments

- 2026-11-10: 用户批准拆分。C2 按 Q8 并入本张、不独立成 ticket。用户同时批准把 devshot 从 04 移到本张：这里改的是 host → webview 的 wire 形状，必须当场眼见为实才算「可独立验证」，spec 与 04 的验收已同步调整。

- 2026-11-10: implemented. TDD red at the App seam (12 failures: the old panel called `.filter` on the new object; the two new refresh/ordering cases failed) → green. `SessionSnapshot.todos` now carries a GUI-owned `TodoProjection` mirror (`rows` with `mark`/`status` + `total`/`done`); `gui/ui/src/todo.ts`, `todo.test.ts` and the three clipping cases in `TodoPanel.test.tsx` are deleted; `TodoPanel` only paints the rows it receives. Refresh condition is `pending.some(message | compacted | turn_finished)`; a dedicated `todoRequestSeq` (not `usageEpoch`) fences late snapshots and is bumped on a session swap. App-level jsdom tests: 6 snapshot cases + 2 refresh cases + 1 out-of-order case. Gates: tsc 0, Vitest 100/100, `vite build` ok, host `cargo test` 81 + 5 (new `get_session_carries_the_todo_projection_shape` asserts the serialized wire is an object with `rows[].mark`/`status` and no `hiddenBefore`). Real webview devshot at `.scratch/todo-projection/devshots/gui-todo-projection.png`: the host derived the projection from eight real `todo` tool calls in Message history (temporary hook, reverted after the capture; the frontend had no hook), and the webview painted `3/8` with exactly five rows showing all three literal markers (`- [x] 4. Wire the model`, `- [ ] 5. Write tests`, `- [*] 6. Run the gates`, `- [ ] 7. Review the diff`, `- [ ] 8. Ship release`). Devshot run used `vite build` + a static server on 1420 + `tauri dev --no-dev-server-wait --no-watch -c '{"build":{"beforeDevCommand":""}}'`; the screenshot was reviewed with the image tool.
