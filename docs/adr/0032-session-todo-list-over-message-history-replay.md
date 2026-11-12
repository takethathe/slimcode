# A session Todo list derived from Message history, with two read-only panels

A multi-step task leaves the reader guessing: the only record of what the agent still plans to
do is a growing waterfall of Assistant messages and Tool cards. The GUI already has a
`task-board` Card, but ADR-0030 D1/D2/D4 makes it an observer-generated view: regenerated per
turn, LRU-capped at three, never part of Message history, gone on restart. It cannot be an
authoritative plan, and it cannot survive a resume. Long sessions also compact, so an in-memory
list would disappear exactly when the plan matters most.

We add **Todo list** as a Session-level domain concept: the agent maintains it through one
`todo` tool, both frontends show it read-only, and no new wire event is introduced.

Source spec: `.scratch/todo/spec.md`, tickets `.scratch/todo/issues/01..05`. Revision source:
`.scratch/todo-projection/spec.md` and its `issues/01..04`. Terms: **Todo list** / **Todo** /
**Todo panel** / **Todo projection** / **Todo snapshot** / **CompactSummary** / **Kept tail** /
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
lines plus one `next:` hint, with an `Error: …` line first on a validation failure or an
unknown id. A `list` with a `query` adds one `match: N of M Todo(s) match "…"` line above the
rows and still returns the whole list — search must never narrow the state the model sees, or a
`list` would silently become a different contract from every other action. An unknown id
leaves the list unchanged and is an explicit error, never a silent
no-op. An error reply keeps exactly that shape: it never inherits a `match:` line from an
earlier call, and the `ToolResult` event reports `ok: false` — the tool's own outcome carries
both halves (see D3). "Seven tools" becomes "eight tools" in the tool-set assertions, the SDK equivalence
commentary, the Engine preset vocabulary and the user/development docs.

**Rejected**: four independent tools (`todo_add` / `todo_delete` / `todo_update` / `todo_list`),
which would make eleven tools for no gain, and whole-list replacement, which would force the
model to re-send every item on each state change and make replay a single assignment rather
than a real fold.

### D3 — A tool declares the history it needs and produces its own outcome

A tool's `run` closure used to receive only its arguments, yet the `todo` result must show the
current full list. Rather than give the tool a mutable mirror that would go stale on resume,
the `todo` tool declares — at its construction site — that it needs Message history, and folds
that history into a **Tool outcome**: the text the model reads plus whether the call
succeeded. The runtime consumes the outcome as it is, so no tool name appears in
`slimcode-core` and the result text and the `ToolResult` flag cannot disagree. A tool that
answers from its arguments alone keeps writing `Fn(args) -> Result<String, String>`, which the
plain constructor folds into the same outcome, and a scheduling failure (unknown tool,
arguments that are not JSON) becomes a failed outcome at the same seam. This is the single
reason the fold lives in `slimcode-core` and is re-exported through `slimcode-app`: the tool
and the frontends must share one fold. The model, the TUI and the GUI therefore read one
derived state, and a resumed session needs no seeding of any in-memory mirror.

The replay for a result stops **at the call being answered**, not at the end of history. One
assistant message can carry several `todo` calls, and a later call is built while only the
earlier calls' results exist (the serial path appends between calls; the parallel path appends
the whole batch after every result is built). Folding the whole message instead of stopping at
the call would show call 1 the effects and the error of call 3. The `ToolCall` is therefore
handed to the tool alongside the history, and stopping at its id keeps each result honest and
keeps a failure attached to the call that caused it.

**Revised in place after tool outcomes replaced the name check.** The original D3 gave `run`
only its arguments, so the runtime had to recognise `todo` by name while building the result
message and overwrite both the text and the success flag with a replay. That left `run`'s
return value unread, split the answer across three modules, and allowed an event to report
success around a failure line. `Tool::run` now takes `(history, call, args)` and returns a
`ToolOutcome`; `Tool::new` adapts the old `Fn(args) -> Result<String, String>` shape at the
construction site, `Tool::with_history` declares the history dependency, and `build_result`
has one path. The `ToolReply` type this replaced is deleted — no alias, no conversion. Failure
text uses the shared `Error: ` prefix; `todo` still appends the unchanged full list.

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
progress show the first five.

**Revised in place after the TypeScript mirror was superseded.** The original D6 applied the
case table twice: the CLI applied it for the TUI and `todo.ts` mirrored it in TypeScript for
the GUI, with the same table-driven cases on both sides. That left three copies of the window
and marker rules (Rust fold, CLI adapter, TypeScript) with no equivalence assertion between
them. `slimcode-core` now owns one **Todo projection**: `project` replays the Message history,
clips the window, stamps every row with the literal `TodoStatus::mark()` and returns the
finished rows plus whole-list counts. Both the CLI adapter and the GUI host consume that one
value; `RenderItem::TodoList` and `SessionSnapshot.todos` keep their names but carry only
finished rows. One Rust table-driven case set is the sole authority, the window helper and
window constant are private implementation, and the TypeScript mirror, its cases and the
TUI's status-to-marker table are deleted. No cross-language golden test replaces them:
with one implementation, equivalence has nothing left to compare.

D1, D5 and D9 keep their original wording as the dated decision record; this revision is the
authority for the shipped names. `replay_todos` is gone with no alias: the one fold is
`slimcode-core::todo::replay` (re-exported by `slimcode-app`), and the panels call `project`,
which composes it. The tool result still renders the full list, not the projection. On the
GUI pull path the snapshot refresh now fires when a batch **contains** any `message`,
`turn_finished` or `compacted` event rather than only when the last event has one of those
kinds, and a dedicated request sequence stops a late older snapshot (or one from a previous
Session) from overwriting the panel. Neither change adds a wire variant.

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
  fold, the `project` projection, the private window function and the tool-result renderer;
  `AgentMessage::CompactSummary` gains one optional field. Every result the core runner
  builds comes from the tool's own outcome, so no tool name is special-cased (D3, revised
  in place).
- `slimcode-app` re-exports `replay` / `project` (plus `save` / `restore`), registers the
  eighth tool and writes the Todo snapshot with `save` during compaction. `slimcode-tui`
  gains one `RenderItem` variant, a three-state dock height and a `Ctrl+T` key; the CLI
  adapter maps projection rows to display tones but no longer clips. The GUI host adds a
  `todos` field to `SessionSnapshot`; `gui/ui` gains `TodoPanel.tsx` and two local state
  fields. `replay_todos` was deleted with no alias once both production callers migrated.
- The TypeScript mirror (`gui/ui/src/todo.ts`), its table-driven cases and the component
  cases that asserted clipping were superseded and deleted: D6 now records the single
  projection seam. This is a correction to D6 under the same decision number, not a new ADR;
  the older dated ADRs keep their wording as historical records.
- The only new test seam is the Todo projection in `slimcode-core`, exercised through the
  app-layer function. Everything else reuses existing seams: tool-set assertions, compaction
  and session-load tests, `TestBackend` buffer assertions, jsdom component tests, a host-side
  snapshot serialization test and devshot.
- Three pre-existing documentation discrepancies were noticed and recorded here without
  changing behaviour: ADR-0025 D1's "immediately before" is looser than the load code (which
  skips older checkpoints in between); one load-test comment says an older checkpoint "drops
  out" while its assertion keeps it in the Kept tail; and the `CompactSummary` glossary entry
  had omitted `kept_count` (fixed during design).
- ADR-0021 / 0022 / 0031 and the completed specs under `.scratch/` keep their original
  "seven tools" wording: they are dated records of what those decisions shipped, not a
  description of the current tool set. The current-count prose (README, `docs/user-manual.md`,
  `docs/development.md`, `GLOSSARY.md`, the SDK docs) and the tool-set assertions all say
  eight. Superseding decisions are written as a new ADR rather than by rewriting history. The
  in-place correction to D6 above is not a superseding decision: it fixes a mis-stated
  implementation detail within this ADR, keeps the decision number and leaves every other
  decision and the older dated ADRs untouched.
- A Todo list lives exactly as long as its Message history: it survives resume and compaction,
  starts empty in a new Session, and is invisible to one-shot CLI, SDK and FFI consumers.
  Checkbox interaction, subtasks, priorities and manual scrolling remain out of scope.
