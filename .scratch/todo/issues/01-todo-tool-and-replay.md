# 01: Todo 工具与状态派生闭环

**What to build:** The agent can manage one Session's Todo list through a single `todo` tool with `add` / `delete` / `update` / `list` actions, and every reader sees the same list because it is derived from Message history by one app-layer pure replay function — there is no independent in-memory copy. This slice is verifiable without any front end: issue a sequence of actions, read back a correct stable Todo list from the resulting Message history, and see the full list plus a one-line `next:` hint on every tool return. The shared five-row window contract and its table-driven case set also land here, so both front ends can mirror one behaviour instead of inventing two.

**Blocked by:** None (can start immediately)

**Status:** ready-for-agent

- [ ] The eighth tool is registered; tool-count assertions, the SDK equivalence baseline and the Engine preset all pass at eight tools, and no wire event variant is added anywhere.
- [ ] `add` assigns a monotonically increasing integer id that is never reused after deletion; the model supplies only title and initial status.
- [ ] `delete` and `update` locate a Todo by id; an unknown id returns an explicit `error: …` and leaves the list unchanged, never a silent no-op; `list` accepts an optional query and never changes state.
- [ ] All actions, including `list`, return the same shape: the full current Todo list rendered with `- [ ]` / `- [*]` / `- [x]`, id and title, plus exactly one `next:` line; an error also returns the unchanged list.
- [ ] The tool description is a single sentence; action and parameter details live only in the flat schema's field descriptions; no `oneOf` branches.
- [ ] Multiple `in_progress` Todos may coexist and the tool never implicitly demotes another Todo; clearing the list produces an empty Todo list.
- [ ] One app-layer pure replay function derives the Todo list from Message history; table-driven tests at this one new seam cover action order, id allocation, unknown-id tolerance, clearing, and the no-CompactSummary case (start empty, replay all messages).
- [ ] The five-row window behaviour is fixed as a pure function over a Todo list — prioritise all `in_progress` Todos, otherwise show the last five, cap at five when `in_progress` exceeds five — with a table-driven case set that the TUI asserts in Rust and the GUI mirrors in TypeScript; no manual scrolling.
- [ ] A new Session starts with an empty Todo list; one-shot CLI prints no list; SDK and FFI expose no read accessor.

## Comments

- 2026-11-08: breakdown approved as-is. Granularity and blocking edges unchanged; this is the frontier ticket and can start immediately.
- 2026-11-09: per user request, `todo` now exposes `save` / `restore` beside `replay`. `TodoSnapshot` (an alias of `TodoList`) is the explicit persisted value; `next_id` travels with it, so a resumed Session cannot reissue a deleted id. Added five tests at the fold seam.
