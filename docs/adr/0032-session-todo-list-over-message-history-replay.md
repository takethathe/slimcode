# A session Todo list derived from Message history, with two read-only panels

A multi-step task leaves the reader guessing: the only record of what the agent still plans to
do is a growing waterfall of Assistant messages and Tool cards. The GUI already has a
`task-board` Card, but ADR-0030 D1/D2/D4 makes it an observer-generated view: regenerated per
turn, LRU-capped at three, never part of Message history, gone on restart. It cannot be an
authoritative plan, and it cannot survive a resume. Long sessions also compact, so an in-memory
list would disappear exactly when the plan matters most.

We add **Todo list** as a Session-level domain concept: the agent maintains it through one
`todo` tool, both frontends show it read-only, and no new wire event is introduced.

Source spec: `.scratch/todo/spec.md`, tickets `.scratch/todo/issues/01..05`. Terms: **Todo
list** / **Todo** / **Todo panel** / **Todo snapshot** / **CompactSummary** / **Kept tail** /
**Message history** / **Card view** / **Card** (`GLOSSARY.md`).

## Decisions

### D1 — Todo list is a derived state, not a second authority

One public pure function in `slimcode-app` (`replay_todos`) folds the `todo` tool calls found
in Message history into the current Todo list. There is no in-memory Todo store, no separate
state file and no Todo record type in the append-only session log. Live, resumed, TUI and GUI
consumers all call this one function, so they cannot drift.

A Todo has an id, a title and one of `pending` / `in_progress` / `completed`. Ids are
tool-assigned, monotonically increasing and never reused; `next_id` is part of the Todo
snapshot so a resume cannot hand out a deleted id. Multiple `in_progress` Todos are allowed —
the tool never implicitly demotes another item.

**Rejected**: an independent authoritative list held in the session or the frontend. It would
need a six-layer event mapping (`AgentEvent` → `DisplayItem` → `SdkEvent` → FFI wire → GUI
wire → TS union), all of which are exhaustive matches, and would create a third state that can
disagree with the log.

### D2 — One tool with four actions, not four tools

The eighth tool is `todo` with `action` ∈ `add` / `delete` / `update` / `list`; `list` takes an
optional `query` and doubles as search. The schema is flat (`action` required, the rest
optional and validated per action) rather than a `oneOf` branch, because OpenAI-compatible
endpoints handle the flat shape more reliably. The description is a single sentence; the
per-action contract lives in the parameter descriptions.

Every action returns the same shape: the full current list rendered as three-state checklist
lines plus one `next:` hint, with an `error: …` line first on a validation failure or an
unknown id. A `list` with a `query` adds one `match: N of M Todo(s) match "…"` line above the
rows and still returns the whole list — search must never narrow the state the model sees, or a
`list` would silently become a different contract from every other action. An unknown id
leaves the list unchanged and is an explicit error, never a silent
no-op. An error reply keeps exactly that shape: it never inherits a `match:` line from an
earlier call, and the `ToolResult` event reports `ok: false` even though the tool itself only
validated the arguments (see D3). "Seven tools" becomes "eight tools" in the tool-set assertions, the SDK equivalence
commentary, the Engine preset vocabulary and the user/development docs.

**Rejected**: four independent tools (`todo_add` / `todo_delete` / `todo_update` / `todo_list`),
which would make eleven tools for no gain, and whole-list replacement, which would force the
model to re-send every item on each state change and make replay a single assignment rather
than a real fold.

### D3 — The tool validates; the runner renders the result from replay

A tool's `run` closure receives only its arguments, not Message history, yet the result must
show the current full list. Rather than give the tool a mutable mirror that would go stale on
resume, the `todo` tool only validates its arguments. The core runner recognises the tool name
when building a tool-result message and generates the text with the same replay function over
the history it is about to store. This is the single reason the fold lives in `slimcode-core`
and is re-exported through `slimcode-app`: the runner and the frontends must share one fold.
The model, the TUI and the GUI therefore read one derived state, and a resumed session needs
no seeding of any in-memory mirror.

The replay for a result stops **at the call being answered**, not at the end of history. One
assistant message can carry several `todo` calls, and the runner builds their results in order;
folding the whole message would show call 1 the effects and the error of call 3. Stopping at
the call id keeps each result honest and keeps a failure attached to the call that caused it.

### D4 — Compaction folds the state into a Todo snapshot; replay skips the Kept tail

`CompactSummary` gains an optional `todo_snapshot: Option<TodoList>` field with
`serde(default)` — a structured field, never part of `summary` (which `ContextBuilder`
injects as a user message) or `previous_summary` (which the LLM rewrote). Older logs without
the field load with an empty list, so there is no migration and no log rewrite. `to_llm`
still drops the checkpoint, so the snapshot never reaches the provider.

The snapshot is the **complete Todo state at compaction time**: replay the whole live history
before replacing it. On a resume, replay starts from that snapshot and applies only messages
after `[CompactSummary] ++ Kept tail`, i.e. `&messages[1 + kept_count..]`. Skipping is what
stops a kept `add` from being applied twice. Repeated compactions inherit automatically,
because a new snapshot is itself produced by replaying the previous live history.

Two orders are both true and must not be confused. On disk the append-only log is
`[Kept tail] [CompactSummary] [new messages]`; after `SessionStore::load` (and in the live
compacted history) it is `[CompactSummary] [Kept tail] [new messages]` (ADR-0025 D2), which
is the shape replay runs on. `kept_count` keeps its ADR-0025 meaning — how many non-checkpoint
messages to walk back to the first kept message — and is merely reused here as a skip offset.

**Rejected**: taking the snapshot *before* the Kept tail (equivalent but needs a fragile slice
at the keep boundary), a new JSONL record type (breaks ADR-0009's append-only/unknown-type
contract), and putting the list inside the summary text (it would enter model context and be
rewritten by the LLM).

### D5 — Zero wire events; two different delivery paths

No variant is added to `AgentEvent`, `DisplayItem`, `SdkEvent`, the FFI wire, the GUI wire or
the frontend event union. The GUI host calls `replay_todos` while assembling
`SessionSnapshot`, which the frontend already re-fetches after `message`, `turn_finished` and
`compacted` batches — the same pull path as the Usage HUD. The TUI cannot depend on any
`slimcode-*` crate, so the CLI adapter derives and clips the rows and emits one CLI-owned
`RenderItem::TodoList`; `App` holds only render data and a local fold bool. One-shot CLI does
not print the list; SDK and FFI expose no read accessor in this slice.

### D6 — Literal markers and one shared five-row window

Rows are `- [ ]`, `- [*]`, `- [x]` followed by id and title. `- [*]` is deliberately *not*
GFM, so both panels draw the markers themselves and never route them through the Markdown
renderer (ADR-0028 D5 downgrades GFM task lists to `☐` / `☑`). The check box is read-only.

The window is recomputed on every change, with no manual scrolling: with no `in_progress`
show the last five; otherwise keep **every** `in_progress` row visible — one row of context
above the first, scrolled just enough that the last one fits whenever the span allows it;
anchor on the first one when the span is wider than the window; and when more than five are in
progress show the first five. The Rust fold owns the case table;
the CLI applies it for the TUI and `todo.ts` mirrors it in TypeScript for the GUI, with the
same table-driven cases on both sides.

### D7 — The fold is local UI state

TUI: the panel sits between the completion popup and the input box
(`Transcript | popup | Todo panel | input | Footer`), costs 0 rows for an empty list, folds to
one `todo (done/total)` line, and toggles with `Ctrl+T` as a pure view gesture in the same
shape as `Ctrl+O` — no `Effect`, no handler change. The gesture also works while a turn runs,
because that is exactly when the list changes; `handle_key_running` flips the same bool before
falling through to its ignore-everything-else path. GUI: a standalone card above the
scrolling Card list, folded by clicking its header; no `Ctrl+T`, because the webview reserves
Ctrl/Cmd+T for a new tab. The folded state is never persisted and resets on a session swap.
Collapsing the whole Card column does fold this panel too: it is one sidebar with one collapse
control, and the panel keeps its own fold inside that column.

### D8 — Todo panel is not a Card

The GUI panel (component `TodoPanel`, named after the glossary term rather than after its
looks) registers no Card kind, never enters the `cards` array, never goes through the
Card generator and is unaffected by LRU, per-turn regeneration and the three-card cap
(ADR-0030 D1/D2/D4). The `task-board` kind stays as the derived observer view; the two
coexist and answer different questions (authoritative plan vs. a per-turn snapshot).

**Rejected**: making Todo a fourth Card kind, which would put authoritative state under the
observer's regeneration and eviction rules, and deleting `task-board`, which would break an
existing ADR without replacing its purpose.

### D9 — Explicit `save` / `restore` boundary around the fold

The two halves of the checkpoint round trip are public pure functions in `slimcode-core::todo`,
re-exported by `slimcode-app::todo`:

- `save(messages) -> TodoSnapshot` folds a live Message history into the value a Compaction
  persists. It carries the items **and** `next_id`, so a deleted maximum id is never reissued.
- `restore(snapshot: Option<&TodoSnapshot>, messages) -> TodoList` starts from that value and
  folds the `todo` calls recorded after it. A missing snapshot is the legacy-log case.
- `replay(messages)` composes them: read the checkpoint, skip `1 + kept_count`, then restore
  over the tail. The TUI, GUI and tool-result renderer call this one.

`TodoSnapshot` is a type alias of `TodoList`, so the persisted JSON shape stays unchanged and
older logs need no migration. Naming the two directions matters: the compaction writer used to
call `replay` while the resume path did its own checkpoint slicing, which hid the fact that
both operate on the same value. Making the boundary explicit also gives the `next_id`
invariant one testable seam (`save` → snapshot → `restore` is an identity, and a later `add`
allocates from the saved counter rather than from the surviving items).

**Rejected**: storing only the items and recomputing `next_id` as `max(id) + 1` on a resume,
which reissues a deleted id; and letting each caller read `todo_snapshot` itself, which spread
the `kept_count` skip across layers.

## Consequences

- `slimcode-core` gains the Todo model, the action parser, the `save` / `restore` / `replay`
  fold, the tool-result renderer and the window function; `AgentMessage::CompactSummary` gains
  one optional field. The core runner special-cases exactly one tool name when building a
  result message.
- `slimcode-app` re-exports the derivation as `replay_todos` (plus `save` / `restore`),
  registers the eighth tool and writes the Todo snapshot with `save` during compaction. `slimcode-tui` gains one `RenderItem` variant,
  a three-state dock height and a `Ctrl+T` key; the CLI adapter owns the clipping. The GUI
  host adds a `todos` field to `SessionSnapshot`; `gui/ui` gains `todo.ts`, `TodoPanel.tsx` and
  two local state fields.
- The only new test seam is the Todo fold in `slimcode-core`, exercised through the app-layer
  function. Everything else reuses existing seams: tool-set assertions, compaction and
  session-load tests, `TestBackend` buffer assertions, jsdom component tests and devshot.
- Three pre-existing documentation discrepancies were noticed and recorded here without
  changing behaviour: ADR-0025 D1's "immediately before" is looser than the load code (which
  skips older checkpoints in between); one load-test comment says an older checkpoint "drops
  out" while its assertion keeps it in the Kept tail; and the `CompactSummary` glossary entry
  had omitted `kept_count` (fixed during design).
- ADR-0021 / 0022 / 0031 and the completed specs under `.scratch/` keep their original
  "seven tools" wording: they are dated records of what those decisions shipped, not a
  description of the current tool set. The current-count prose (README, `docs/user-manual.md`,
  `docs/development.md`, `GLOSSARY.md`, the SDK docs) and the tool-set assertions all say
  eight. Superseding decisions are written as a new ADR rather than by rewriting history.
- A Todo list lives exactly as long as its Message history: it survives resume and compaction,
  starts empty in a new Session, and is invisible to one-shot CLI, SDK and FFI consumers.
  Checkbox interaction, subtasks, priorities and manual scrolling remain out of scope.
