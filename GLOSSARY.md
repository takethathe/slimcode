# slimcode

slimcode is a Rust coding-agent CLI: a prompt runs a read/write/edit/bash/grep/find/ls tool loop against a target directory, with streaming output, token-usage tracking, and saveable/restorable sessions.

## Language

**Prompt**:
A single user input submitted to the agent for one turn. A prompt may span multiple lines (a multi-line prompt). Distinct from a **Steering message** and a **Follow-up message**: those are queued into a turn already running, while a prompt starts one.
_Avoid_: input, question

**Steering message**:
A user message queued while a turn is running and delivered to the model before its next provider
request; it never interrupts a request already in flight. It is also picked up at the would-stop
boundary and, if it never reaches either, demoted into the follow-up queue at the turn's end. It
enters **Message history** exactly like a **Prompt**.
_Avoid_: injection, injected prompt, mid-turn prompt

**Follow-up message**:
A user message queued while a turn is running and delivered only when the agent would otherwise
stop, continuing the same turn with one more iteration instead of waiting for a new **Prompt**. It
enters **Message history** exactly like a **Prompt**, and it is where a **Steering message** that
outlived its turn waits.
_Avoid_: queued prompt, next-turn prompt, follow-up prompt

**Iteration**:
One loop pass: a provider request plus the Tool batch its response calls for, numbered 1-based
within a turn. A **Follow-up message** continuation adds iterations to the same turn, so an
iteration is neither a whole turn nor one Tool batch.
_Avoid_: turn, tool batch, provider request

**Command**:
A `/xxx` control instruction in an interactive frontend (currently the TUI), e.g. `/session`; distinct from a Prompt.
_Avoid_: slash-command

**Skill**:
An installable set of agent instructions (a `SKILL.md` with frontmatter `name` /
`description` / `disable-model-invocation`), discovered from a user scope
(`<home>/skills/`) or a project scope (`<cwd>/.slimcode/skills/`) and triggered
like a Command via `/skill:name`. `disable-model-invocation: true` keeps the skill
out of the system prompt so the model only uses it on an explicit `/skill:name`
trigger. A `/skill:name` trigger injects the skill body plus its file location
(`<location>`) and directory (the base for relative paths in the body) as that
turn's user message, wrapped in a `<skill>` XML block (pi-style). Skills without
`disable-model-invocation` are advertised in the system prompt as a `## Skills`
markdown index, one bullet per skill (`- name: description [Read from
<file>]`), and the
model applies a skill when its name/description matches the task or when the user
references it explicitly as `/{name}`. A model `read` of the skill's own
`SKILL.md` is served as the same `<skill>` active block (not the raw file), and
in the TUI both the `/skill:name` trigger and a skill-reading `read` render as
a dedicated `[skill] <name>` block rather than a plain prompt or tool block; the
one-shot CLI injects the block for a leading `/skill:name` or `/{name}` trigger.
The TUI block mirrors pi's `SkillInvocationMessageComponent`: collapsed to one
`[skill] <name> (Ctrl+O to expand)` line by default (the skill content is hidden),
expanded by the global Ctrl+O flag to the name plus the content. The block's
content is the inner `<skill>` block (name/`location` split off, pi's
`ParsedSkillBlock`). If the
skill was already loaded in an earlier message of the same conversation, its body
is replaced by an already-loaded notice (the base-dir line is kept, and the notice
re-states the skill's base directory and where to search its resources —
references, scripts, …) so the model finds the instructions in the earlier message
instead of reloading.
_Avoid_: plugin, extension

**Skill active block**:
The display unit a Frontend shows when a Skill is activated, standing in for the raw
`<skill>` text so the reader sees an activation, not an XML dump. It has two arrival
paths that render distinctly: a **user-triggered** skill (a leading `/skill:name` or
`/{name}`) is a Prompt, so it lands in the Transcript as the user's own message with
its trigger token emphasised (a Transcript chip); a **model-activated** skill (the model
`read`s the skill's own `SKILL.md`, which the SDK serves as the `<skill>` block) has no
user message, so it renders as its own dedicated block — a `[skill] <name>` line in the
TUI, a `Skill "<name>" activated` notice in the GUI. A Frontend tells the two paths apart
by detecting the `<skill>` block in the message/tool-result text (a skill-reading tool
result and a skill-trigger prompt both start with it), so live streaming and a session
replay render the same skill block; no separate activation event crosses the wire.
_Avoid_: skill invocation message, skill card, skill notice (a specific GUI spelling)

**Session**:
A conversation with a stable id, timestamp, message history, optional title, and its own in-memory
token usage; persisted as an append-only session log and restorable through the Session picker
(`/session`).
_Avoid_: conversation (used interchangeably)

**Session log**:
One Session's `<id>.jsonl` file: a log header line followed by one record per line
(`{"type":"message","message":{…},"stop_reason":…}`, `{"type":"title","title":…}`), appended as messages enter
history and never rewritten — the only writes are the header-plus-backlog write that creates the
log, one record per message after that, and the sealing newline a lenient load may add to a torn
tail. A record whose `type` is unknown is ignored, so new record kinds stay compatible with older
readers. Message records are what the model was shown: the system prompt is assembled per request
and never recorded, and a legacy system record is skipped on load. `stop_reason`/`error` are record
metadata (omitted when absent), not message payload. The title is a record, never a header field.
_Avoid_: session file (ambiguous with the legacy `<id>.json`), dump, snapshot

**Log header**:
The first line of a session log —
`{"type":"session","v":1,"id":…,"created_at":…,"project_home":…}` — carrying the Session's
immutable identity, the log format version, and the project home it was created under
(informational: the project-key directory, not the header, decides where a session is found).
_Avoid_: metadata, front matter

**Tool batch**:
The set of `tool_calls` carried by one assistant message, executed together as a unit: calls run
concurrently, results enter history in the order the model emitted them (by `index`), and events
flow out in completion order. A batch may hold one call (the common case) or several.
_Avoid_: tool group, 工具组

**Tool outcome**:
The single result of one call: the text the model reads plus whether the call succeeded, in one
value the tool itself produces. A tool whose result depends on Message history — because it keeps
no in-memory state — declares that dependency where it is constructed; every other tool answers
from its arguments and the constructor folds that answer into the same shape. Because one value
carries both halves, a failed call cannot be reported as a success. Distinct from a Tool batch
(the unit of execution) and from ToolDecision (what a pre-tool hook returns for one call).
_Avoid_: ToolReply, tool result string, tool result tuple

**Dangling tool batch**:
A read state in which an assistant message's `tool_calls` have no matching tool results (a crash or
cancel mid-batch), or a tool result has no matching `tool_calls`. Repaired in memory on load —
missing results filled in with an `Error: interrupted` tool result, orphan results dropped — so the
replayed message history always pairs every `tool_call_id`; the log itself is never rewritten.
_Avoid_: broken tool call, incomplete turn

**Parallel tool call**:
A `tool_calls` array carrying more than one invocation in a single assistant response, enabled by
default on the request side (`parallel_tool_calls: true`); the model uses it for independent calls
and falls back to serial rounds for dependent ones. Distinct from a Tool batch (the execution unit):
parallel tool calls are a request-side capability, a Tool batch is the runtime's handling of
whichever calls arrive.
_Avoid_: parallel function call, 并行函数调用

**AgentRunner**:
The runtime loop of one run as a value: it holds that run's tools, config, cancel token, event
subscription and optional phase hooks, and takes the provider, system prompt and message history per
call. It replaced the free loop functions, so a boundary (a hook, a subscriber) has one place to
attach to.
_Avoid_: executor, driver, agent loop (as a function)

**ToolDecision**:
What a pre-tool hook returns for one call: run it, or skip execution and supply the result the
model will see. A skip still yields a tool result, because every `tool_call` must be paired with
one.
_Avoid_: verdict, action, permission

**Engine**:
The portable agent loop underneath the SDK — a single reusable loop kernel plus its public seams — that
drives both a coding agent and a bot agent. It is what a host embeds to borrow only the loop and own
everything else; distinct from the SDK, which is a whole-product session embed on top of it.
_Avoid_: runtime, executor, agent loop (the informal name)

**Loop skeleton**:
The one irreducible, non-replaceable part of the Engine: iterate — assemble context, call the
provider, handle the response, dispatch tools, collect results — until the model stops calling tools,
or the caller cancels, or the provider errors. Everything around it lives on a seam.
_Avoid_: kernel (bare — collides with no-OS meaning), core loop

**Operand**:
Something the loop skeleton calls directly to make progress — the provider and the tool execution, plus
the run's inputs (message history, cancellation, guardrails). Operands are handed to the Engine by the
host and are deliberately not hooks; they are the skeleton's verbs, not cross-cutting behavior.
_Avoid_: hook, component, service

**Phase hook**:
A cross-cutting seam at one of the loop's boundaries where a host registers behavior — it receives the
run's mutable state and may rewrite the message list about to enter history, veto or skip a tool call,
stage a user message, or abort the run. The boundaries are the eight turn phases (pre-turn, pre-chat,
after-chat, pre-tool, after-tool, post-iteration, before-stop, after-turn); multiple hooks attach to
one phase and run in order. Here, "after tool call" means the `post_iteration` boundary — after the
whole Tool batch has landed — not `after_tool` (per result in completion order, which cannot control
the loop). `before_stop` is the would-stop boundary — it runs once per would-stop
boundary, where the model returned a final answer and the loop would otherwise end, and the run
continues only if the phase staged a user message. Staged text is the kernel's to flush: a hook
never pushes user messages into history itself, and a phase's abort never discards what it staged.
The loop's own turn maintenance — assembling context, calling the provider, appending and persisting
results — belongs to the skeleton and its Operands, not to a phase hook; a host may nonetheless
register a hook that rewrites that history, overriding the default. slimcode wires its defaults across
the seam that fits each: cross-cutting veto/rewrite as phase hooks, the provider and tool execution as
operands, compaction as a turn-end component, persistence as the message sink — no single seam holds
them all.
_Avoid_: middleware, interceptor, plugin

**Preset**:
The Engine configured with one bundle of defaults for an agent kind. A **code preset** is the
Engine with the coding-agent bundle (context files, skills, JSONL persistence, turn-end compaction,
the eight tools) and is behavior-identical to today's slimcode; a **bot preset** swaps in the
bot bundle (memory and runtime-context injection, governance, rollback, consolidation, channel
broadcast, trace). The two kinds are one Engine differing only in which defaults are wired into its
seams. The SDK's own `AgentSession` is neither bundle verbatim: it assembles `Preset::Custom` —
the code hooks plus the steering adapters plus the app layer's follow-up hook — so `Preset::Code`
stays the public "code defaults only" constructor for hosts.
_Avoid_: profile, mode, config

**Event bus**:
The Engine's read-only event channel: streamed deltas, per-message history entries, turn finish,
compaction, and span start/end are published to a bounded bus so a slow subscriber cannot stall the
loop thread and bursts are absorbed. The turn's terminal events are delivered only after the run's
taken state is put back, so a subscriber reading the session there sees the finished turn, never the
pre-turn snapshot.
_Avoid_: callback, notifier, signal

**Async facade**:
The Engine's asynchronous front — a non-blocking prompt future and a runtime-agnostic event stream —
over a synchronous loop kernel running on its own thread. The kernel and its operands stay
synchronous (a coding-agent host crosses no bridge); an async host adapts its own provider/tool to
the synchronous operands at this boundary. slimcode stays free of any specific async runtime.
_Avoid_: async engine, event loop, reactor

**Guardrail**:
An optional per-run loop cap — a maximum iteration count or a wall-clock timeout — that stops a run
under control at a turn boundary and reports a distinguishable stop reason. Both default to unset, so
a coding agent runs uncapped (the model decides when to end); a bot run sets them. A timeout is
honored at boundaries like a cancel, never mid-request.
_Avoid_: budget, quota, limit (bare — collides with the session storage quota)

**Rollback cursor**:
The message count a run started with (`initial_message_count`), the baseline a bot-type default
after-turn hook truncates back to when a turn is interrupted (cancelled or aborted), so a half-applied
turn leaves the session where it began. The kernel never rolls back on its own; registering the hook is
what enables it, leaving the code preset's path unaffected.
_Avoid_: undo, checkpoint (bare — collides with the compaction checkpoint)

**Session store**:
The project-scoped place sessions are persisted: one directory per project
(`<home>/sessions/<project-key>/`) holding one session log per Session; the Session picker sees
only the current project's directory, and legacy `<id>.json` files in it are neither listed nor
loaded (they still count toward the storage quota).
_Avoid_: sessions dir, archive

**Current session**:
The Session the frontend holds in memory right now (`session_id` on the status line): the one
`/new` created or the one the picker last loaded. It may have no log file yet — a fresh session's
log is created with its first assistant message, and a logless session is therefore absent from
the picker's list rather than listed as a synthetic row (ADR-0018 D3). Selecting the current
session's row is a no-op, so the in-memory history that is ahead of the log cannot be dropped.
_Avoid_: active session, open session

**Session picker**:
The full-screen view `/session` opens: the current project's saved sessions, newest first, one row
each — the title (or the id when the log has no title record), the message-record count and the
log file's mtime — with `*` marking the Current session, `›` marking the cursor row, an `(i/n)`
indicator when the list overflows, and `Esc`/`↑`/`↓`/`PgUp`/`PgDn`/`Enter` as its whole keymap. It
is a TUI view fed by CLI-owned rows (`SessionRow { id, title, meta }`); picking a row emits
`Effect::LoadSession { id }`, and closing the view is not a command, so `Esc` produces no effect
(ADR-0018 D2).
_Avoid_: session selector, resume screen, session list

**Project key**:
The deterministic name of a project's directory inside the session store: the project
home's basename plus a hash of its full path, so a given project always maps to the same
directory and same-named projects at different paths stay separate.
_Avoid_: project slug, project id

**Storage quota**:
The byte ceiling on the whole session store (`[sessions] max_mb`, default 500 MiB),
distinct from any single session's size.
_Avoid_: size limit, cache

**Eviction**:
Removing session logs once the session store exceeds the storage quota: oldest-first by mtime, down
to half the quota, never the active session; legacy `<id>.json` files are invisible to the picker but
still counted, so they disappear through eviction rather than migration. An **empty session log**
(zero-byte, or replaying to no assistant record — residue of a crash during log creation) is
removed by a separate startup sweep that touches only the current project.
_Avoid_: cleanup, pruning, GC

**Message**:
A single LLM-visible message (role, content parts, tool calls) as it goes on the provider wire, owned by `slimcode-ai`. Produced from an AgentMessage by `to_llm`; never the unit a Session stores.
_Avoid_: wire message, llm message

**Part**:
One content element of a Message, owned by `slimcode-ai`: a text part or an Image part, kept in call order so a message can mix them. The unit the SDK `chat` entry accepts and the wire mapper walks; the `slimcode_session_chat` C symbol and the GUI `chat` command accept the same serde shape (`{"type":"text","text":"…"}` / `{"type":"image","data_url":"…"}`), so hosts share one decoder with message events and the JSONL log. Distinct from a ToolCall, which is a separate field on the Message.
_Avoid_: content type, content block (the provider wire shape), segment

**Image part**:
A Part carrying a base64 data URL string so a user message can deliver a picture to the model. Only a user message emits it on the wire; an Image part on another role is dropped at the wire boundary. The domain model holds no validation and no cache marker — both are provider concerns. The FFI forwards `data_url` verbatim; the GUI composer creates them from clipboard paste, file picker and drag-and-drop, and the transcript renders a user Image part as a thumbnail only for `data:image/` URLs (other schemes become a placeholder, never a remote fetch). Assistant Markdown remote images are a separate, still non-loading path.
_Avoid_: image content, attachment, image block (the provider wire shape)

**AgentMessage**:
A message in a Session's message history, owned by `slimcode-core`: the user/assistant/tool messages the model sees, plus the session-only CompactSummary it must never see as such. `to_llm` converts the LLM variant or drops the checkpoint on the way to the provider.
_Avoid_: session message (ambiguous with a session-log record), stored message

**Compaction**:
Replacing an older span of a Session's message history with one CompactSummary so a long conversation keeps fitting the context window. Compaction triggers after a completed turn once the estimated history leaves at most 16k tokens of the assumed 200k window (`estimate >= window − 16_000`), or on demand (`/compact` in the TUI, `compact_now` on the SDK); it keeps the most recent 16k tokens (~8% of the window) as the Kept tail and asks the provider for a structured summary (merging any previous summary). A failed compaction leaves the history untouched.
_Avoid_: summarization (the LLM step inside compaction), truncation, pruning

**CompactSummary**:
The session-only `AgentMessage` variant a compaction writes: the structured summary text, the
estimated tokens before compaction, the summary it supersedes (if any), the `kept_count` of
messages to walk back to the first kept message on a resume, and an optional Todo snapshot. It
is persisted in the session log and restored on load, but never sent to the provider directly.
On disk it follows its Kept tail; loading pulls it to the front as
`[CompactSummary] ++ Kept tail ++ everything appended after it`, so a resumed session matches
the live one; `ContextBuilder` then injects its text as a `user` message at that position. The
Todo snapshot is a separate structured field, not part of that text.
_Avoid_: compaction entry (ambiguous with the boundary position), summary message

**Kept tail**:
The recent messages a compaction deliberately preserves alongside its CompactSummary, so the turn right after a compaction still has exact recent context. It precedes the checkpoint in the append-only log and is recorded by the checkpoint so it survives a resume.
_Avoid_: recent window, kept messages (verbose), tail (bare — collides with a torn log tail)

**Message history**:
The conversation messages of a Session (`session.messages`), restorable through the Session picker. A delivered **Steering message** or **Follow-up message** is an ordinary entry here — it carries no tag, so a replay cannot tell it from a **Prompt**. The system prompt is not part of it: it is assembled per request and never stored.
_Avoid_: history (bare — collides with input history)

**Todo list**:
The ordered Todos of one Session, authored and revised by the agent one Todo at a time and
replayed from Message history rather than held as an independent state. A Session has at most
one Todo list; it starts empty, survives a resume (including across a Compaction), and begins
empty again in a new Session. Distinct from the `task-board` Card of the Card view, which is a
derived view that is regenerated, never belongs to Message history and never survives a restart.
_Avoid_: checklist, task list, Card, 待办清单

**Todo**:
One entry of a Todo list: a stable id, a title and a state of pending, in_progress or completed.
A reader sees the id and title alongside a check box; the check box reflects the state and is
not an input control.
_Avoid_: task, checklist item, Card, 待办

**Todo panel**:
A frontend's display unit for the Todo projection, independent of the Card view and of the Card
generator, and holding no authority over the Todo list. In the TUI it is a fixed panel above the
Prompt input; in the GUI 前端 it is a standalone panel above the Cards in the Card view column.
Hidden when the Todo projection is empty and collapsible when it is not.
_Avoid_: Card, widget, sidebar, task-board

**Todo snapshot**:
The full Todo list as it stood at a Compaction, stored on the CompactSummary as a separate
optional field together with the next id, so a resumed Session cannot reuse a deleted id.
`todo::save` folds the live Message history into this value; `todo::restore` starts from it
and replays only the `todo` calls appended after the checkpoint, skipping the Kept tail by
`kept_count` — otherwise a kept `add` would be applied twice. `todo::replay` composes both:
read the checkpoint, skip the Kept tail, restore over the newer messages. Structured state:
never part of the summary text injected into the Context, never rewritten by the LLM, and never
sent to the provider. A checkpoint from a log written before Todos existed carries none and
replays from an empty Todo list.
_Avoid_: summary, checkpoint todos, 待办快照

**Todo projection**:
The read-only value a Todo panel renders: the Todo list as one clipped five-row window with the
whole list's counts, derived fresh from the current Message history by `todo::project` and never
cached, persisted, or carried across Sessions. Rows arrive finished — window already clipped and
literal markers already stamped — so no adapter or frontend recomputes them. Distinct from the
Todo list (the full ordered Todos), the Todo snapshot (the state persisted at a Compaction) and
the Todo panel (the display unit).
_Avoid_: Todo view, view model, clipped list, window state

**Input history**:
The previously submitted Prompts in an interactive frontend, persisted across runs; a frontend concern, not part of a Session.
_Avoid_: history (bare — collides with message history), shell history

**Context**:
The assembled list of Messages for one turn, produced by `ContextBuilder::build()`
and handed straight to the agent runtime. Built from a base system prompt (default or
overridden), injected context files (global + project `AGENTS.md`), an advertised
skills list, an optional message history, and a user prompt or skill trigger. Distinct
from message history (`session.messages`, which may be the `with_history` input) and
from input history.
_Avoid_: context window (collides with the LLM notion), assembled messages

**Exact system prompt**:
A system message sent to the provider verbatim, without the Environment, project context and Skills sections that normal Context assembly adds. It is either the session's base supplied by the host or a one-turn override for a single Prompt.
_Avoid_: host system prompt, raw system prompt, custom system prompt

**Context file**:
A discovered `AGENTS.md` injected into the system message's `## Project context`
markdown section (pi-style, but with a markdown header instead of a
`<project_context>` XML wrapper). Two scopes: **global** (`<home>/AGENTS.md`, i.e.
`$SLIMCODE_HOME` or `~/.slimcode`, applies to every project) and **project**
(`AGENTS.md` in the working directory itself and in the git repository root —
the nearest ancestor holding a `.git` entry, whether a directory or a
`gitdir:` file marker; ordered root-first so cwd lands last). Each injected
file's content is wrapped in a `<project_instructions path scope>` XML block
(its `scope="global|project"` attribute labels the intent), and the section
declares that project requirements override global ones when they conflict.
When no `AGENTS.md` can be injected the whole section is omitted, so the system
message is byte-identical to a run without this feature. Discovery is
infallible (missing files yield none) and deduplicated by path in favour of the
global scope. Distinct from a Skill (instructions on demand via
`/skill:name`) — a context file is always loaded into the system message.
_Avoid_: project instructions file (ambiguity with scope), rules file

**Global home**:
The slimcode home directory (`$SLIMCODE_HOME` or `~/.slimcode`) as named in the system prompt's `## Environment` info — the global scope where context files and skills live. Same directory as `home`; the "global" modifier mirrors the `global|project` scope labels of context files.
_Avoid_: user home, OS home

**Project home**:
The directory the agent is grounded in, surfaced in the system prompt's `## Environment` info: the nearest ancestor of the working directory holding a `.git` entry (a directory or a `gitdir:` file marker, per `context_files::find_git_root`), falling back to the user home when no ancestor is a git repo. Distinct from the working directory (cwd, which may be a subdirectory of the project home) and from the slimcode home (home / global home).
_Avoid_: project root (ambiguous with git root), working directory

**User home**:
The OS user home directory (`$HOME`); the fallback value of project home when no ancestor of the working directory holds a `.git` entry. Distinct from `home` / global home (the slimcode home, which defaults to `~/.slimcode` under the user home).
_Avoid_: home (bare — collides with slimcode home), global home

**Multi-line prompt**:
A Prompt entered across multiple lines in the TUI input box (Shift+Enter or Ctrl+J inserts a newline; Enter submits). Stored and submitted as a single Prompt.
_Avoid_: block, paste

**Completion popup**:
The fuzzy candidate list a Frontend shows while a partial `/` command is typed (commands + installed skills, ranked best-first from the shared `complete()` source); it sits directly above the input so the input box stays put when it opens/closes. `↑`/`↓` move the selection, `Tab` commits it to the buffer, `Esc` cancels; the TUI binds `Enter` to execute the selection, while the GUI 前端 binds `Enter` to the same commit-to-buffer as `Tab`. Distinct from the post-submit "did you mean" notice.
_Avoid_: autocomplete box, suggestion popup, picker

**Commit to buffer**:
The action of accepting a Completion popup selection: the selected `/` spelling is written into the input buffer with a trailing space and the cursor placed after it, ready for an argument; the command is **not** submitted. `Tab` always commits this way; the TUI's `Enter` commits without the trailing space and submits immediately, while the GUI's `Enter` commits exactly like `Tab` (a later `Enter`, with the popup closed, submits).
_Avoid_: 上屏, fill, autofill, insert completion

**Prompt preprocessing**:
The shared `slimcode-app` seam (`prepare_user_prompt`) that turns raw user input into what a turn
sends: a plain Prompt, or a Skill trigger's rendered `<skill>` block (deduped against the message
history) plus its display unit. Every Frontend consumes it, so skill-injection logic is written once
(supersedes the "skill semantics stay on the CLI side" half of ADR-0013 D3; ADR-0026). Command
dispatch is **not** part of it — commands become frontend effects, not a prompt.
_Avoid_: input parsing, prompt normalization (a sub-step, not the seam)

**Command chip**:
The highlighted badge a Frontend wraps around a committed `/` command or `/skill:name` sitting at the
start of the input, to emphasise that the leading token is a Command rather than prompt text; it shows
only while that token is an exact, recognised candidate spelling (the popup closed). A display-only
overlay — the buffer stays editable plain text.
_Avoid_: pill, tag, token (bare — collides with LLM tokens)

**Transcript chip**:
The inline badge a Frontend renders inside an already-submitted Transcript block to emphasise
a leading `/` token as a Command or Skill rather than prose — the submitted-side sibling of the
input-side Command chip. It decorates a user message whose text starts with `/{token}`: a
Skill-trigger token (reconstructed from a leading `<skill>` block) and a Command token read
distinct colours; ordinary prompt text gets no chip. A display-only styling of the message's
own leading token, not a separate Transcript block.
_Avoid_: pill, tag, badge (bare), Command chip (the input-side twin)

**Frontend**:
One of slimcode's user-facing entry surfaces: the `slimcode` CLI (one entry point driving one-shot text and the interactive TUI, ADR-0022) and the GUI 前端 (a Tauri desktop app). Each frontend owns its display adapters, `/` command semantics, input history and session picker, and drives turns through the SDK.
_Avoid_: UI, client

**CLI**:
The `slimcode` binary — the sole entry point, and a thin shell over the SDK (ADR-0022). Owns argv, mode selection, the terminal, `/` command semantics, input history, the session picker list, the display adapters (TextRenderer / TUI adapter), and the session objects (creating, switching, disposing an AgentSession); everything a turn does comes from `slimcode-sdk`, with config resolved once at startup and pinned into the session.
_Avoid_: binary, main, entrypoint

**TUI**:
slimcode's terminal graphics library (ratatui + crossterm): transcript model, components, input reducer, and frame loop. Entered by the CLI; holds no argv, config, provider, session or command semantics, and depends on no other slimcode crate.
_Avoid_: REPL, frontend, UI

**GUI 前端**:
slimcode's web-based frontend: a Tauri v2 desktop app (the third entry surface, after the CLI and the TUI) whose UI is built on web technology (React + Vite + Tailwind) and runs in a native window. Its Rust backend (the Tauri 宿主) embeds slimcode-sdk directly, runs one active AgentSession at a time on a worker thread, and streams events to the webview as GUI wire 事件. Lives outside the cargo workspace at `gui/`.
_Avoid_: desktop app, web app, GUI client

**Renderer**:
The component that turns DisplayItems into frontend output. The implementations live in the CLI (the text renderer for one-shot output and the TUI adapter for the interactive TUI); the GUI 前端 renders DisplayItems itself from GUI wire 事件. The TUI itself does not implement it.
_Avoid_: printer, formatter

**DisplayItem**:
The frontend-agnostic unit a Renderer consumes (turn marker, streamed text fragment, reasoning line, tool start/result, stop marker, or token usage), produced from an AgentEvent by a shared mapping function.
_Avoid_: RenderText, view model

**RenderItem**:
The TUI's own display vocabulary: what the CLI's TUI adapter produces from a DisplayItem, and from CLI-owned state that is not an agent event (notices, errors, prompts, branch, session change, token usage), before the TUI applies it (`App::apply`) to its transcript. `RenderItem::TodoList` carries the finished rows of the Todo projection; `App::apply` routes that variant to the panel state, not to the transcript. Distinct from DisplayItem (frontend-agnostic) and from Entry (the TUI's transcript model).
_Avoid_: view model, ui event, display item

**Effect**:
The reducer's intent vocabulary: the only thing `App::handle_key` produces (submit this prompt, the user typed this `/` command, quit, cancel, steer the running turn with this text, queue this text as a follow-up). `Effect::Steer(String)` and `Effect::FollowUp(String)` carry the intent, not the outcome: the front end queues them through `UiHandler::steer` / `UiHandler::follow_up` while a turn runs, because a concurrent `prompt` is refused. It carries no semantics — `Command { name, arg }` means "the user asked for this command", not what it does; the CLI's UiHandler answers it (ADR-0013 D3).
_Avoid_: action, command, event

**UiHandler**:
The runtime seam the CLI implements and the TUI library drives: answers Effects on the UI thread (`on_effect`), runs one turn on the library's worker thread (`submit`), cancels a running turn (`cancel`), queues a **Steering message** (`steer`) or a **Follow-up message** (`follow_up`) for the running turn from the frame loop — both must not wait on the session lock, and an `Err` hands the text back to the composer — and withdraws every undelivered queued message (`withdraw_pending`), whose text the frame loop drops from the transcript and puts back in the composer. The library owns the frame loop, the render-item channel and the worker thread; the handler owns everything that decides what should happen.
_Avoid_: controller, application, backend

**CompletionProvider**:
The `/`-candidate source injected into `App::new`: the reducer asks it for ranked `CompletionItem`s on every keystroke. The CLI builds it from the command registry and the skills store, so the TUI imports neither.
_Avoid_: completer, registry, skill store

**Theme**:
A semantic color-token system (accent, border, borderAccent, muted, dim, userMessageBg, toolPendingBg, toolSuccessBg, toolErrorBg, markdown tokens, ...) whose names and hex values mirror pi's `dark.json`; the TUI resolves tokens to terminal colors at render time. Dark only.
_Avoid_: palette, colors, style sheet

**Entry**:
One item of the TUI's transcript model: the startup header, a boxed user prompt, an assistant text block, a thinking block, a tool block (paired start/result, with a status colour), a pending line, a notice, or an error. A pending line is the queued-but-undelivered state of a **Steering message** or **Follow-up message**: one dim italic `queued steering: …` / `queued follow-up: …` line (continuation lines indented) at the transcript position it was typed in, which turns into an ordinary user-prompt block in place once the message is delivered; `Esc` drops it and hands the text back to the composer. Consecutive streamed fragments of the same kind merge into the last Entry of that kind. An Entry is not a markdown block: one Entry may render as several markdown blocks, and the transcript separates Entries while the markdown renderer separates the blocks inside one.
_Avoid_: row, line, message (a Message is model-facing; an Entry is rendered)

**Transcript**:
The scrollable top region of the TUI holding the startup header, user/assistant messages, and tool blocks; it scrolls, the dock below it never does. The mouse wheel and `PgUp`/`PgDn` are the same family of Transcript scroll gestures — view-only, stopping follow on the way up, re-following at the bottom, showing the fading scrollbar; the wheel is **not** `↑`/`↓` and never enters Input history recall (ADR-0017).
_Avoid_: chat area, message list

**Dock**:
The fixed bottom region of the TUI (completion popup, editor, footer) that never scrolls; the transcript scrolls above it. The popup (0 rows when closed) sits directly above the editor so opening it never shifts the input box or footer.
_Avoid_: footer bar, bottom bar

**Footer**:
The bottom two lines: a dim cwd/branch/session line plus a dim token-stats line with the model name right-aligned and, after the stats, the ContextUsage segment (`45.3%/200k`) colored by its level (dim ≤ 70%, yellow > 70%, red > 90%). Distinct from the runner status embedded in the editor's top border.
_Avoid_: status bar, statusline, status line

**ContextUsage**:
The footer's estimated share of the assumed context window: a `percent` (0–100) and the `window` size in tokens, owned by `slimcode-tui`. The CLI computes it with the app layer's compaction estimator and window (so the footer percentage and the auto-compact trigger always agree) and feeds it to the TUI with each assistant message's accumulated usage; the TUI renders it as the footer's context segment. Fully determined — slimcode uses a constant window and estimates it itself, so there is no pi-style unknown state. A SessionChanged hides it until the CLI re-establishes it.
_Avoid_: context bar, token gauge, window usage

**Status indicator**:
The runner status embedded in the editor's top border while a turn runs: a braille spinner + "Working..." drawn left-aligned on the top `─` line, in the running border color (`borderAccent` cyan); idle is a plain `─` border line. Replaces the old separate spinner row above the editor (ADR-0007 D2).
_Avoid_: loading bar, RUNNING flag, spinner line

**Config**:
The resolved, non-secret application settings (model, base URL, cache flag) produced by the four-layer resolution (frontend overrides > env > `config.toml` > defaults), handed to the frontends as a `ProviderConfig`. Distinct from credentials.
_Avoid_: settings file, options

**ProviderConfig**:
The provider-owned settings carried across the `Provider::chat` seam (api key, base URL, model,
explicit-cache flag, thinking flag, and an optional sampling temperature), owned by `slimcode-ai`.
Thinking is on by default and its wire field is omitted while on; temperature defaults to unset and
is omitted from the wire until set. Deliberately provider-agnostic in name so `app`/`cli` never name
a concrete provider; the provider instance itself is stateless and reads every setting from this
argument (ADR-0016). A per-request **Provider settings patch** may layer over it without changing
the base configuration.
_Avoid_: BailianConfig, endpoint settings, LLM options

**Provider settings patch**:
A partial set of provider-owned settings for one provider request: currently thinking and
temperature. Each field either states a value or stays unset to inherit the layer below; a
**Provider policy**'s patch is authoritative for its request, then a hook's sticky override, then
the static/base configuration. It is not a new provider configuration and never rewrites the base.
_Avoid_: provider config patch, provider override (bare)

**Provider policy**:
A per-iteration host callback evaluated before every provider request, including the first request
of a turn and iterations added by a **Follow-up message**. It receives the upcoming 1-based
**Iteration** number and returns a **Provider settings patch**; the fields it states win for that
request, while fields it leaves unset fall back to the **After-iteration hook** override and then
the static/base layer. A decision does not leak into a later request.
_Avoid_: provider hook, model-policy callback

**After-iteration hook**:
A host hook at the end of a tool-call **Iteration**, after the whole Tool batch has entered Message
history and before the next provider request (the `post_iteration` boundary, not `after_tool`). It
may continue or stop the run, append user messages for the next iteration, and adjust provider
settings for later requests. It is a narrowed view of a **Phase hook**: user messages are appended
through the kernel's staged path, never by rewriting existing history.
_Avoid_: post-tool hook, message rewrite hook

**After-turn hook**:
A host hook that runs once at the run-end boundary of a **Phase hook** pipeline — on a clean stop, a
cancel, an abort, or a **Guardrail** stop, but never on a provider error. It sees the final stop
reason, iteration count and a read-only history snapshot, and cannot veto the stop or rewrite the
history. At the SDK level it runs before the terminal **SdkEvent** and before turn-end compaction;
consolidation that needs the provider belongs to the turn-end component instead.
_Avoid_: turn-end hook, turn finalizer

**provider-owned concern**:
A setting or wire behavior whose implementation differs from provider to provider — told apart by "would this behave differently if I swapped the provider?". Cache-mark syntax and placement are the canonical example; `RunConfig` (runtime behavior like `parallel_tools`) and `app`/`cli` composition are the other two buckets (ADR-0016).
_Avoid_: provider setting, LLM config

**cache mark**:
The `cache_control: {"type": "ephemeral"}` marker a provider places on the request so the endpoint caches a stable prefix. Placement is provider-owned: the Bailian provider marks the system message and the last cache-able conversation message — one with a text part, or a user message with an Image part, so a pure-image user message can be the endpoint — and serializes every non-empty-text message as array-form content so the prefix bytes stay stable across turns (ADR-0016, ADR-0035 D4). Distinct from the **cache flag** (`ProviderConfig.cache`), which merely turns marking on or off.
_Avoid_: cache header, cache tag, cache annotation

**config.toml**:
The user-level config file at `~/.slimcode/config.toml` (or `$SLIMCODE_HOME/config.toml`): a TOML `[ai]` table with optional `base_url` / `model` / `cache` / `api_key`. Edited by hand or interactively via `slimcode config`. Distinct from credentials management.
_Avoid_: config directory, rc file

**gui.toml**:
The GUI-only settings file under slimcode_home (next to `config.toml`): `model` / `base_url` / `cache`, optionally a plaintext `api_key` written with 0600 permissions, plus the full session configuration — `system_prompt`, `system_prompt_exact`, tri-state `thinking` (absent / `true` / `false`), `temperature` and a nested `[run_config]` table with `parallel_tools` / `max_iterations` / `timeout_ms` (milliseconds). Every field is optional: absent stays absent and the SDK default applies. The provider-overrides subset is read at startup and passed to every AgentSession as SDK overrides (the highest-precedence layer, ADR-0021); the session fields apply through the rebuild-and-resume path, leave Card generation untouched, and offer no per-turn system override. Deliberately never `config.toml`, so GUI settings cannot change CLI/TUI behavior.
_Avoid_: settings file, gui config, options file

**API key / credential**:
A secret (e.g. `DASHSCOPE_API_KEY` / `[ai] api_key`) with source precedence `--api-key` > env > `config.toml`, distinct from non-secret Config. When stored in `config.toml` it is plaintext on disk, so slimcode suggests `chmod 600` on loose permissions and `slimcode config` tightens to 0600 after writing a key.
_Avoid_: config value, setting

**SDK**:
The `slimcode-sdk` crate — a programmatic, session-centric API that embeds slimcode in another
Rust process (pi's `pi-coding-agent` SDK is the model). It wraps the app layer (`run_turn_with_hooks`,
`ContextBuilder`, `SessionStore`, skills, context files, config, the eight tools) behind a
`create_agent_session` factory and an `AgentSession` object, without the terminal binary. It does
not interpret `/` commands (a frontend concern) and stays synchronous (no async runtime).
`AgentSessionOptions` pins the home (`with_home`) and resumes an existing conversation by id
(`with_session_id`); `AgentSession::compact_now` forces a compaction outside a turn. It also owns the
creation-time `thinking` / `temperature` / `run_config` settings and the callback hooks
(`after_iteration` / `provider_policy` / `after_turn`); the async facade (`prompt_async` /
`event_stream`) is SDK-only too. The CLI runs as a thin shell over it (ADR-0022). The `FFI 模块`
(cdylib + C ABI) is the SDK's non-Rust consumer face (ADR-0023); ADR-0037 mirrors the SDK input
surface (options plus `prompt_with_system` / `chat`) into it and the `Tauri 宿主`, while hooks and
the async facade stay behind the Rust boundary.
_Avoid_: library, embedding API

**AgentSession**:
The SDK's conversation object returned by `create_agent_session`: `prompt` (one synchronous,
single-flight agent turn returning `StopReason`; a concurrent `prompt` fails with "a turn is
already running"), `steer` (queue a **Steering message** for the running turn) and `follow_up`
(queue a **Follow-up message**), both callable from any thread without touching the session lock,
`clear_pending` (withdraw both queues and hand the unwritten text back, so a front end can refill
its composer), `subscribe` (event listener + `Unsubscribe`), `abort` (cross-thread cancel via
the shared `CancelToken`, never waiting on the session lock), `dispose` (rejects later `prompt` /
`steer` / `follow_up` with "session is disposed", cancels an in-flight turn, clears every listener
and **drops** both pending queues — the one silent loss path, because it is an explicit teardown),
and read-only accessors (`messages` / `session_id` / `title` / `usage`). It reuses the same `Session` data
structure the CLI/TUI use; `persist: false` keeps it purely in memory. Distinct from `Session` (the
CLI/TUI's conversation unit) — an `AgentSession` is the programmatic equivalent on the SDK side, and
in the thin-shell CLI it *is* the current conversation object (created, switched and disposed by
the CLI, ADR-0022 D2).
_Avoid_: session object, session handle

**compact_now**:
The SDK's on-demand Compaction (`AgentSession::compact_now`): forces a compaction outside a turn,
ignoring the threshold, single-flight with `prompt` (a turn in progress is rejected), and returns
the before/after token counts or the provider error. Succeeds by emitting `SdkEvent::Compacted` —
the same event the automatic path emits — so both paths render identically; the CLI's `/compact` is
its frontend spelling (ADR-0022 D3).
_Avoid_: manual compaction, force compact

**with_session_id**:
The SDK option that resumes an existing Session by id from the internal store when the
`AgentSession` is created: a lenient replay of messages and title (usage starts from zero, since it
is not persisted). Errors when combined with `persist: false`, because a load without a store would
be a silent lie. The CLI's `/session` picker loads through it (ADR-0022 D3).
_Avoid_: load session, open session, resume flag

**SdkEvent**:
The SDK's event payload a subscriber receives from `AgentSession::subscribe`. The original four
variants remain byte-for-byte in meaning and order: `Display(DisplayItem)` (streamed display units,
reusing the app-layer enum), `Message { message, usage }` (one event per message as it enters history
— the user prompt and tool results carry `usage: None`, assistant replies carry the request's
usage), `TurnFinished { stop_reason }` (the authoritative end of one `prompt`, roughly pi's
`agent_settled`), and `Compacted { before, after }` (an auto-compaction just replaced an old history
span). ADR-0039 adds nine semantic lifecycle variants: `TaskStarted`, `TaskCompleted`, `TaskFailed`,
`PreIteration`, `PostIteration`, `AssistantMessage`, `ToolCall`, `ToolResult`, `ApprovalRedeemed`.
Every new variant carries the same `EventMeta`: a stable `run_id`, a `turn_kind` (`Attended` /
`Unattended`) and the host-owned `extensions` map (owner identity, attachments); the SDK option and
both wire payloads call that map `extensions`, while the type is named `EventExtensions`. Published
through the bounded event bus and delivered in subscription order. The turn-end pair
(`TurnFinished`, then an optional `Compacted`) is delivered after the turn's taken provider / tools /
session state is put back, so a listener reading the session there (`messages()` / `usage()`) sees the
finished turn, never the pre-turn snapshot.
_Avoid_: event, session event

**事件订阅 (event subscription)**:
The SDK's listener mechanism: `AgentSession::subscribe(listener) -> Unsubscribe`; the returned
`Unsubscribe` stops delivery. Distinct from the core `AgentEvent` stream (the runtime's raw events
`run_turn` maps to `DisplayItem`).
_Avoid_: callback, event stream

**FFI 模块**:
The `crates/ffi` crate (`slimcode-ffi`, `cdylib` + `rlib`) exposing the SDK over a plain C ABI
with opaque handles: options arrive as one UTF-8 JSON object (unknown fields rejected), events
leave as flat UTF-8 JSON strings, a failure is `NULL` / `-1` plus a thread-local
`slimcode_last_error()`, every returned string is library-owned and released with
`slimcode_free_string()`, and a panic is converted into an error code instead of unwinding
across the ABI. Every fallible entry point clears the previous message on entry and sets this one
on failure; `abi_version`, `abort`, `dispose`, `last_error` and `free_string` never touch it, so
the pointer stays valid until the next call that updates it on the same thread. `include/slimcode.h`
is the written-once contract (signatures, return codes,
`timeout_ms` semantics, handle lifetime, ownership, threading, ABI version), and the crate
depends on `slimcode-sdk` only. A host drives slimcode from Node ≥ 26 (built-in `node:ffi`) or
Python (ctypes/cffi) — no subprocess, no terminal parsing. The FFI slice landed the whole ABI
(all 18 symbols: `abi_version` / `create` / `prompt` / `prompt_with_system` / `chat` / `next_event`
/ `compact_now` / `abort` / `steer` / `follow_up` / `clear_pending` / `dispose` / `session_id` /
`title` / `usage_json` / `messages_json` / `last_error` / `free_string`), and its acceptance
evidence is the zero-dependency Node demo under `crates/ffi/demo/` (ADR-0023). The two ADR-0037
symbols are additive mirrors: `prompt_with_system` sends a one-turn exact system message (exact
sessions only), `chat` sends a JSON array of **Part** values including **Image part**; there is no
combined parts-plus-system call. Options JSON accepts creation-time `thinking` / `temperature` /
nested `run_config`, but callback hooks (`after_iteration` / `provider_policy` / `after_turn`) and
the async facade (`prompt_async` / `event_stream`) remain SDK-only, and no C callback ABI is
introduced — the host pumps the event queue itself. One handle = one session; `dispose` invalidates the pointer and drops
the pending queues.
_Avoid_: bindings, addon, extension module

**FFI 事件队列 (FFI event queue)**:
The per-handle unbounded event queue behind `slimcode_session_next_event`. At `create` the FFI
subscribes one listener (dropping the returned SDK `Unsubscribe` keeps it subscribed), encodes
every `SdkEvent` into the flat wire JSON and pushes it; a host takes events with the blocking
`slimcode_session_next_event(handle, timeout_ms)` (`< 0` waits forever, `0` polls, `> 0` waits at
most that long). Events are never dropped or merged while the session is live — the host drains
the queue while a turn runs — and an event the FFI cannot encode (unreachable for the current wire
types) is reported through the turn thread's `last_error` instead of being dropped silently. A
timeout or an empty poll returns `NULL` with an EMPTY
`last_error`; a NULL / unknown / already-disposed handle at call time returns `NULL` with
`last_error` set — the two `NULL` kinds are told apart by `last_error` alone. A waiter already
blocked when `dispose` closes the queue wakes with `NULL` and an empty `last_error` (the session
ended, not a failure), and dispose drops the unconsumed events. The C side never calls back into
the host language, so any language and thread model can pump it.
_Avoid_: callback, channel, subscription

**Tauri 宿主 (Tauri host)**:
The Rust process behind the GUI 前端: a Tauri v2 app whose backend embeds slimcode-sdk plus the app layer's SessionStore (shared with the CLI/TUI, ADR-0011 D2), owns the session registry (one current AgentSession, single active session), runs each turn on a worker thread, bridges SdkEvents to the webview as GUI wire 事件, and persists GUI settings to gui.toml (read as SDK overrides). Its `chat(parts, channel)` command mirrors the SDK chat entry for text/Image parts; the older `prompt` command delegates to it. Full session settings (system prompt / exact, thinking, temperature, `[run_config]`) apply through the rebuild-and-resume path, never feed Card generation, and there is no per-turn system override or installed callback hook. Never writes `config.toml`.
_Avoid_: backend, core process, GUI core

**GUI wire 事件 (GUI wire event)**:
The flat JSON event enum the GUI frontend consumes, produced by the Tauri 宿主 from each SdkEvent with an exhaustive match (mirroring the FFI 模块's wire enum, ADR-0023 D3 — `SdkEvent` / `DisplayItem` cannot derive `Serialize`), and delivered per turn over a Tauri `Channel` (both the `prompt` and `chat` commands). ADR-0037 adds no wire variant: **AgentMessage** in `message` events and snapshots already carries **Part** values, so image parts and thumbnails reuse the existing event. The frontend never sees an `SdkEvent`.
_Avoid_: GUI event, wire payload, channel event

**Heading marker**:
The literal `#` characters (one per level) a GUI heading keeps in front of its text when rendering markdown, drawn dim and monospaced so the heading's own weight and size read separately from its level. The marker count is the first signal of hierarchy and typographic size only decorates it (two tiers), because size alone cannot tell a level-2 heading from a level-3 one. The TUI drops the marker and carries level through colour; the GUI's retention is a deliberate divergence (ADR-0028).
_Avoid_: heading prefix, hash prefix, heading level indicator

**Usage HUD**:
The four resident badges in the GUI's top-right corner — `↑` cumulative prompt (input) tokens, `↓` cumulative completion (output) tokens, `CH` the most recent request's cache-hit rate, and the ContextUsage segment (e.g. `↑3.4k ↓101 CH98.2% 12.3%/200k`). All four stay shown, zero values included, so their position never jumps; hovering reveals the cache read/write counts and the full cumulative summary. It replaces the per-message usage row the GUI used to append to the transcript. `CH` reads the **latest** request while the tooltip's summary percentage is the **session cumulative** — a deliberate fork from the TUI footer and `/usage`, which report the cumulative rate (ADR-0029). The `usage_summary` wording the tooltip mirrors now serves only the TUI/CLI; the GUI reproduces it in the frontend rather than carrying it on the wire. Cumulative usage is not persisted, so a resumed session's HUD restarts at zero (ADR-0029).
_Avoid_: usage line, usage bar, stats row, token gauge

**Card view**:
The GUI 前端's right-hand column that shows the Current session's Cards as json-render
output: a fixed-width, collapsible panel beside the Transcript, empty until a Card exists.
It renders whatever the Tauri 宿主 last produced, holds no authority over the Card data
(Rust does), and is cleared when the Current session changes. Distinct from the Transcript
(which shows Message history) and from the `usage` HUD.
_Avoid_: sidebar (the left session list), dashboard, canvas, right pane

**Card**:
One generated view of the Current session — a json-render Spec under a fixed **Card kind**
(`task-board` / `result` / `insight`) that plays the role of its identity, so re-generating
a kind replaces that Card instead of adding a fourth. A Session holds at most three Cards
(most-recently-updated first, the stalest evicted), only in the Tauri 宿主's memory — a Card
is never part of Message history and never survives a session swap or a restart. Derived
from the conversation, not authored by it: the main agent neither writes nor sees Cards.
_Avoid_: widget, panel, tile, result view (a Card kind, not the concept)

**Card generator**:
The one-shot provider request the Tauri 宿主 issues when a turn completes: two messages (the
system prompt generated from the TS catalog, the user prompt assembled in Rust from a session
digest plus the current Cards), streamed as SpecStream ops into one Card. It uses its own
worker thread, cancel token and `max_tokens` cap, forces thinking off (a Card never renders a
reasoning pass, and it would delay the first patch), is single-flight, and is cancelled as soon
as the next Prompt starts. It is **not** an AgentSession: no tools, no turn loop, nothing
enters Message history, and its token usage is not folded into the Session's usage or the
Usage HUD.
_Avoid_: json render agent, card agent (collides with AgentSession), summarizer

**SpecStream op**:
One line of RFC 6902 JSON Patch (`{"op":…,"path":…,"value":…}`) in json-render's streaming
format, terminated by a newline; a Card is built by applying its ops in arrival order. Applied
twice per line — in the webview by json-render's compiler (which paints the Card) and in the
Tauri 宿主 by a tolerant mirror (which holds the authoritative Spec) — from the same bytes,
with the same six-operation semantics and the same trailing-partial-line buffering, so the two
specs agree once the stream ends. Granularity is one **element**, not one token: a Card's
structure grows op by op, and a single op carrying the whole tree would stall the visible
progression.
_Avoid_: patch (bare), delta (the provider's text fragments), op command, JSONL line

**Bot session store**:
The bot-side session persistence model the SDK hosts alongside the project-scoped **Session store**:
append-only JSONL plus session meta (consolidation cursor, last summary, token ratio) and
`{channel}:{chat_id}` session ids, disk-compatible with slimbot's existing files; the host or
preset selects which store a session uses. The in-memory serial queue and cross-session scheduling
are not part of it and stay in the host (ADR-0038 D4).
_Avoid_: bot database, chat history store

**Ephemeral session**:
A session whose messages live only in memory and are discarded when its run ends, never persisted
nor consolidated; used by subagent and background runs.
_Avoid_: temporary session, in-memory session

**Consolidation**:
The bot-side turn-end summary model: older messages are summarized into a history store, the old
messages are physically evicted, and a cursor is recorded in session meta. `ConsolidationTurnEnd`
mounts it as a `TurnEndComponent` through `AgentSessionOptions::with_turn_end`; a host pin rule
supplies a kept prefix and a summary-end clamp so a live approval round survives eviction. Distinct
from **Compaction**, which replaces a history span with a **CompactSummary** checkpoint; the code
preset and the bot preset use their own turn-end component and never share state (ADR-0038 D5).
_Avoid_: compaction, summarization (bare)

**Governance**:
The bot-side loop maintenance run before provider requests: drop orphan tool results, backfill
missing tool results, microcompact, snip, and apply the tool-result budget; every limit derives from
the single window anchor.
_Avoid_: cleanup, history repair (bare)

**Memory service**:
Category-scoped long-term memory with a pluggable backend, keyword search index, write snapshots
and a history cursor; its documents and templates are host-supplied.
_Avoid_: memory store, memory db

**Approval module**:
The SDK's opt-in risk gate: risk levels and control levels, an approval store of pending entries,
the gate decision, Ask turn-end redemption, pending-round history merging and prompt injection, pin
protection against consolidation, and unattended deny. An Ask ends its turn immediately with a
staged owner-facing explanation and pending list; the same approval marker keeps that round
pin-protected. The host supplies the tool-name → risk-level table; the SDK's Tool trait carries no
risk metadata (ADR-0038 D6).
_Avoid_: permission system, sandbox, veto hook

**Subagent runtime**:
The SDK's opt-in nested-agent facility: agent definitions loaded from `agents/*.md`, their
registry, a concurrency gate, **Ephemeral session**s, synchronous nested runs, the `subagent` tool,
and result delivery through a host callback seam (ADR-0038 D7).
_Avoid_: child agent, worker pool

**ToolCatalog**:
The registry mapping tool names to factories, separating which tools exist from which tools a run
mounts, with per-run overrides; subagent definitions select from it.
_Avoid_: tool registry, tool manager

**Session catalog**:
The SDK's frontend-facing session management surface — list, resume, delete, snapshot, title — over
a session store, so frontends never read session files directly (ADR-0039 D4).
_Avoid_: session manager (a host's queue-bearing type), session list

**Host shim**:
An async host's thin adapter that wraps its asynchronous provider and tools as synchronous
**Operand**s (via `block_on` on the dedicated non-tokio kernel thread) and consumes the event
stream; it lives in the host, keeping the SDK free of any async runtime (ADR-0038 D2).
_Avoid_: bridge (bare), async adapter crate
