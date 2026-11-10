# 04: contract, ADR-0032 D6 and the final gate

**What to build:** The old full-list derivation path is gone, the ADR and glossary describe the single seam that actually shipped, and the whole change clears the repo's gates and lands in one local commit. After this slice there is exactly one derivation exit for the two panels and one table-driven window case set in the codebase.

**Blocked by:** 02 (TUI adapter renders the Todo projection), 03 (GUI host and webview consume the Todo projection)

**Status:** ready-for-agent

- [x] `replay_todos` is deleted with no compatibility alias; the two remaining tests that need the full `TodoList` call `replay` directly, and `slimcode-app::todo` re-exports `replay` for them.
- [x] The window-start function and window constant become private implementation in core; the Todo projection is the only public derivation interface.
- [x] ADR-0032 D6 is revised in place with its decision number preserved, describing the single projection seam; Consequences records that the TypeScript mirror was superseded. No ADR-0033 is added, and D1/D3/D4/D5/D7/D8/D9 stay intact.
- [x] `GLOSSARY.md` entries (`Todo projection`, `Todo panel`, `RenderItem`) and the development docs match the shipped contract; `docs/index.md` registers the new spec; stale comments about the mirrored window or card wording are gone.
- [x] Final scope check: visible behaviour unchanged (window, markers, folded line, `Ctrl+T`, Compaction and resume); tool results still return the full list plus `next:`; the projection is never persisted; no new wire variant in any of the six layers; no session-log or `kept_count` change; no cross-language golden test added.
- [x] Gates: `cargo fmt --all --check`, clippy `--all-targets --all-features -- -D warnings` with zero warnings, `cargo test --workspace` including all four tmux cases (run serially — never run a second cargo job in parallel), GUI `tsc` / Vitest / `vite build` / host `cargo test`, and a review pass against AGENTS.md. The devshot belongs to ticket 03 and is re-checked here only as part of the review.
- [x] One local commit with an English `<type>(module): <subject>` message; remote untouched; the parent spec stays open and unmodified.

## Comments

- 2026-11-10: 用户批准拆分。本张是 contract 阶段，必须等 02 / 03 两个 migrate 批次把所有调用点迁完才能删旧形式；devshot 已上移到 03，本张只在 review 时复核截图。

- 2026-11-10: implemented. `replay_todos` deleted, `WINDOW` / `window_start` private in core, the two app tests call `replay`. ADR-0032 terms, D6 and Consequences revised; D1/D3/D4/D5/D7/D8/D9 left byte-for-byte as the dated decision record, with the shipped names and the C2 batch-refresh correction recorded inside D6's revision paragraph (two-axis code review finding). Consequences also records why an in-place correction is not a "superseding decision" under that same ADR's rule. `docs/development.md` now describes `project` as the single exit instead of the deleted `todo.ts` mirror; `GLOSSARY.md` `Todo projection` / `RenderItem` match the finished-row contract.

- 2026-11-10: two-axis code review (Standards + Spec) against `.scratch/todo-projection/spec.md` and all four tickets. Fixed findings: restored the untouched decisions; removed the second window case table (`the_five_row_window_prioritises_in_progress_todos` asserted the now-private `window_start`, violating spec L128/L148 — the one table-driven projection case set covers every case); dropped unused `Serialize` / `Deserialize` / `Default` derives on the core projection and the host mirror; moved the mis-attached host doc comment onto `TodoProjectionRow`; renamed `EMPTY_TODOS` → `EMPTY_TODO_PROJECTION` and four stale test names. Accepted judgement calls: the CLI and host each map `TodoStatus` to their own display/wire type (required by the adapter boundary), and `Status: ready-for-agent` stays because `docs/agents/triage-labels.md` defines no "done" label — checkboxes plus Comments are this repo's progress record.

- 2026-11-10: final gates — `cargo fmt --all --check`, clippy `--all-targets --all-features -- -D warnings` (0 warnings), `cargo test --workspace` (all green, tmux 4/4 run serially), GUI `tsc --noEmit`, Vitest 100/100 with `--pool=threads --maxWorkers=1`, `vite build`, host `cargo test`. Note: this sandbox spawns each test binary slowly, so a full workspace run takes ~30 min even though every individual target finishes in under a second; a mid-run `turn_stream` FFI binary was verified independently (9/9 in 0.5s, three times) and is not a hang.
