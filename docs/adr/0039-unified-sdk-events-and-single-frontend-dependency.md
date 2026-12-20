# SdkEvent absorbs the agent lifecycle events; frontends depend on the SDK alone

A bot host needs finer events than the four-variant `SdkEvent` (task start/completed/failed,
iteration boundaries, assistant messages, tool calls/results, approval redemption, and run
metadata), and slimcode's own frontends still reach past the SDK into `app`, `ai`, `core` and
`commands` for session listing, skills, config, Todo projection, context estimation, display
mapping and commands — contradicting the idea of one public embedding surface. This ADR records
two paired decisions: `SdkEvent` grows the bot lifecycle vocabulary additively (wire concerns
included), and the SDK becomes the single dependency of every frontend. Source spec:
`.scratch/sdk-universal-harness/spec.md`. Terms: **SdkEvent**, **FFI 模块**, **GUI wire 事件**,
**Session catalog**, **Session store**, **RenderItem**, **DisplayItem** (`GLOSSARY.md`). Pairs with
ADR-0038; revises ADR-0021 D5, ADR-0022 D1/D4, ADR-0024 D1 and ADR-0037's wire-variant note.

## Decisions

### D1 — `SdkEvent` gains the bot lifecycle variants alongside `Display`, additively

`slimbot`'s semantic lifecycle event set joins `SdkEvent`: task started / completed / failed,
pre-iteration / post-iteration, assistant message, tool call, tool result, and approval redeemed.
The existing `Display(DisplayItem)` variant stays for streaming deltas and renderer-facing items
(text / reasoning fragments, notices, skill blocks); `Message`, `TurnFinished`, `Compacted` keep
their semantics and relative order. Every new lifecycle variant carries the generic run metadata
`run_id` and `turn_kind` (attended / unattended) plus a host extension map for host-specific data
(owner identity, attachments). The map is named `extensions` on `EventMeta`, on
`AgentSessionOptions::with_extensions` and on both wire payloads; only the SDK type name
`EventExtensions` keeps the "event" qualifier. Channel-facing status notifications (the host's
`TaskHook` status channel) are not SDK events and stay in the host.

### D2 — Wire vocabularies grow additively; ABI version stays 1

The FFI wire enum and the GUI wire enum add a kind for each new lifecycle event. Existing kinds,
their payload shape and their relative order are unchanged, so existing hosts that switch on
`kind` keep working; unknown kinds are the host's to ignore. The legacy display kind `tool_result`
keeps its name, so the semantic `ToolResult` lifecycle event is encoded as `tool_result_event` in
both wire enums (named in the wire comments and this record). The C ABI keeps version 1 (events are
JSON payloads, so an added kind is compatible). The FFI and GUI wire mapping stays exhaustive (no
wildcard arm), so a new `SdkEvent` variant is a compile error in both hosts until their wire
contracts are updated together. The code-preset equivalence baseline is deliberately updated for
the new events; the pre-existing events are still asserted unchanged in order and content.

### D3 — `tui` stays a zero-dependency widget crate; `cli`, `gui` and `ffi` depend on `slimcode-sdk` alone

- `crates/tui` remains free of any `slimcode-*` dependency.
- `crates/cli` (the single binary), `gui/src-tauri` and `crates/ffi` depend only on
  `slimcode-sdk` among the engine crates (the CLI additionally depends on the `slimcode-tui`
  widget crate).
- `app`, `core`, `ai` and `commands` become internal implementation crates of the SDK; frontends
  never name them.
- `crates/cli/tests/architecture.rs` is tightened to assert these rows (forbidding the old edges
  from `cli` and `gui`).

### D4 — SDK frontend services surface: curated re-export plus new frontend-neutral APIs

Services the frontends previously reached directly from `app` / `commands` / `ai` / `core` are
exposed on the SDK: curated re-exports where a type already is the right vocabulary (continuation
of ADR-0034 D5's style, never a second DTO layer) and new SDK-level functions or snapshot structs
where no frontend-neutral seam exists:

- **Session catalog**: list / resume / delete / snapshot / title over the session store, so the
  TUI session picker and the GUI sidebar stop reading the store directly.
- **Skills**: the skill store, prompt preprocessing (`/skill:name` trigger expansion) and
  completion candidates, including the skill half of `/` completion.
- **Config**: four-layer resolution and host overrides (the GUI's `gui.toml` settings path).
- **Todo projection**: the read-only session Todo list derived from message history.
- **Usage and window estimate**: context-window occupancy and token estimation for the footer,
  the GUI HUD and compaction thresholds.
- **Display mapping**: the event-to-display mapping and usage summary helpers.
- **Commands**: the frontend command registry, aliases, usage text and prediction, including the
  GUI-applicable flag.
- **Input history**: the persisted input-history store used by the CLI.

Two leaks are fixed so "depend on `slimcode-sdk` alone" is literally true: the turn-end component
type and its helpers (`compaction_turn_end` / `noop_turn_end`) are exported from the SDK, and the
trace `SpanRecorder` type is exported from the SDK.

### D5 — The TUI adapter stays in the CLI binary

The SDK-to-`RenderItem` translation, slash-command dispatch, session/skill wiring and the
thread-local emit bridge stay in `crates/cli`, importing only `slimcode-sdk` and `slimcode-tui`.
The SDK does not learn terminal or UI concepts; the command registry is reachable through the SDK
re-export. The binary's thin-shell shape (ADR-0022) becomes a single-dependency shell.

### D6 — GUI Card generation and per-frontend wire enums stay owned by each frontend

The GUI's Card generator switches its imports to SDK re-exports (`Provider`, `BailianProvider`,
`ProviderConfig`, `CancelToken`, message types) and remains a GUI-owned feature; the SDK adds no
one-shot auxiliary LLM API. Each frontend keeps its own wire enum built from SDK types; the SDK
does not own a shared wire DTO. `TurnKind::as_str` is only shared source
vocabulary: each frontend still owns its enum, exhaustive match and encoding,
so no wire DTO or mapping layer is centralized.

## Considered Options

- **Refactor `DisplayItem` so semantic items move out of `Display`** — rejected: it would rewrite
  every frontend's rendering logic and wire mapping; additive variants let each host consume only
  what it needs.
- **A second SDK-owned DTO layer** — rejected: duplicate types and conversions for no gain;
  curated re-export keeps one vocabulary.
- **Move the TUI adapter into the SDK** — rejected: terminal concerns would leak into the engine
  surface; the CLI binary is already the thin shell.
- **A shared wire mapping inside the SDK** — rejected: the FFI and GUI wire encodings differ by
  design (ADR-0023 D3, ADR-0024); sharing only the source vocabulary (`TurnKind::as_str`) is enough.
- **Keep the session picker as frontend logic** — rejected: once the SDK owns the session store
  for both presets, a catalog API keeps the store's file layout from leaking into frontends.

## Consequences

- Existing hosts ignoring unknown event kinds keep working; FFI and GUI wire tables, the C header
  docs and the TypeScript wire types gain the new kinds.
- After the frontend imports are switched, `slimcode-app`, `slimcode-core`, `slimcode-ai` and
  `slimcode-commands` are no longer named by any frontend; the architecture test locks that in.
- The GUI Tauri host drops its `slimcode-app` dependency; the CLI drops `ai`/`core`/`app`/
  `commands` dependencies.
- The SDK exposes a broader frontend-service surface, which must remain stable for the FFI and
  GUI hosts as well as the CLI.
