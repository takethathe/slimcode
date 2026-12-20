# The SDK as a universal harness: bot harness in slimcode, product layer in the host

ADR-0031 prepared a portable Engine inside slimcode for a bot-type host but left every bot harness
behaviour to the host and deferred slimbot's adoption. A follow-up survey of slimbot's agent loop
and harness (2026-12-20) confirmed the loop kernel, the eight-phase pipeline, guardrails, steering,
the event bus, the async facade and the trace seam are already in slimcode, while the rest of
slimbot's generic harness — session storage with metadata, memory and consolidation, context
pressure and governance, approval, the subagent runtime, the tool catalog and result pipeline,
provider failure classification — still lives in slimbot. This ADR records the decision to move the
generic harness into slimcode (implemented in `app`, exposed and assembled by `slimcode-sdk`) and
keep the product layer in slimbot, together with the execution-model, placement and compatibility
rules that follow. Source spec: `.scratch/sdk-universal-harness/spec.md`. Terms: **Engine**,
**Preset**, **Bot session store**, **Ephemeral session**, **Consolidation**, **Governance**,
**Memory service**, **Approval module**, **Subagent runtime**, **ToolCatalog**, **Host shim**
(`GLOSSARY.md`). Respects ADR-0021, ADR-0027, ADR-0031, ADR-0033 and ADR-0037; paired with
ADR-0039.

## Decisions

### D1 — Generic harness moves into the SDK; the product layer stays in the host

The dividing line is whether a capability is specific to slimbot's product (channels, scheduling,
bot features, external edges) or shared by any agent loop host.

Moves into slimcode's `app` crate, exposed and assembled by `slimcode-sdk`: bootstrap/memory/
runtime-context assembly, governance and context-pressure trimming (`drop_orphan` / `backfill` /
`microcompact` / `snip`) anchored to a single window anchor, approval (risk levels, Ask turn-end
redemption), session storage with meta and rollback, the subagent runtime, `ToolCatalog` and
parallel tool dispatch, the trace seam, the memory service and consolidation, provider failure
classification and routing (auth/quota vs context-length vs transient vs content-filter vs other),
the tool-result post-processing pipeline (non-empty, error formatting, long-result persistence and
head/tail truncation), the workspace path sandbox and protected-document refusal seam, the
per-turn `TurnContext` task-local, and the `memory_search` / `subagent` tools that depend on the
moved modules. Modules mount through `BotPreset`'s typed builders (`with_workspace`, `with_context`
/ `with_context_provider`, `with_approval`, `with_subagent`, `with_turn_context`, `with_turn_end`),
and `with_extra_hooks` stays the composable seam for host bundles so approval, subagent,
tool-result and `TurnContext` hooks can share one preset; a bot-mounted `ProviderFailureRouter` is
applied by the SDK runtime on a failed turn.

Stays in slimbot as the product layer: channels (CLI / WebUI / Feishu), `MessageBus`,
`SessionRunner` per-session queues, cron / heartbeat / trigger (sources, virtual sources,
subscriptions, dispatcher), Dream, topic proposal, notes, reflection and run digests, the card
generator, the desktop shell, the codemode sandbox, the MCP connector pool, executors, identity and
delivery, bootstrap templates and the protected-document list, config schema and hot config, the
trace backends (file / OpenTelemetry), and product tools (`message`, `send_file`, `cron`,
`trigger`, `notes`, `executor`, `codemode`, `web_fetch`).

### D2 — The synchronous kernel stays; the async host owns the shim

ADR-0031 D3 is unchanged: the kernel and its operands stay synchronous, the SDK does not depend on
tokio, and the async facade stays runtime-agnostic. slimbot adapts its async provider and tools to
the synchronous operands in a thin host-side **Host shim** (`Handle::block_on` on the dedicated
non-tokio kernel thread) and consumes events through the runtime-agnostic event stream. The bridge
lives in slimbot, not in slimcode. If the shim turns out to be structurally infeasible (pervasive
tokio-context requirements in tools), the fallback is an optional async-operand adapter crate, not
tokio inside the kernel or the SDK.

### D3 — Bot harness is implemented in `app` and exposed through `sdk`

Bot components live in `crates/app` (the frontend-agnostic engine layer); `slimcode-sdk` only
assembles and re-exports them. No new internal crate is added and the architecture matrix's
`sdk → app` edge stays as is (ADR-0031's no-new-crate decision). A host that embeds the Engine
still depends on `slimcode-sdk` alone.

### D4 — Session storage moves in; scheduling stays in the host

slimbot's session persistence model — append-only JSONL plus session meta (consolidation cursor,
last summary, token ratio), session ids of `{channel}:{chat_id}`, and **Ephemeral session**s —
becomes a **Bot session store** inside the SDK, coexisting with slimcode's project-partitioned
**Session store**; the host or preset picks which one it uses. The in-memory serial queue,
`SessionRunner`, `MessageBus` and channel dispatch stay in slimbot (ADR-0031 D5). On-disk layout
and record shapes remain compatible with slimbot's existing files, so old sessions stay resumable
after migration; no format migration tool is introduced. The SDK gains a frontend-facing
**Session catalog** API (list / resume / delete / snapshot / title) in ADR-0039.

### D5 — Memory, two compaction models, and a default bot preset

The SDK ships both replaceable building blocks and a default **bot preset**: context assembly
(bootstrap templates, memory injection, per-turn runtime context), governance, approval hooks,
persistence with rollback, consolidation, usage and events. The **Preset** entry's bot bundle stops
being a plan and becomes a shipped default that hosts may override piecewise.

The two turn-end models coexist without sharing state: the code preset keeps slimcode's checkpoint
compaction, and the bot preset uses **Consolidation** (summary written to a history store, old
messages physically evicted, cursor recorded in session meta). A host mounts the shipped
`ConsolidationTurnEnd` through `BotPreset::with_turn_end` (or
`AgentSessionOptions::with_turn_end`); its pin rule takes a kept prefix and a summary-end clamp so
a live approval round survives eviction. A bot session with no turn-end component runs none, never
the code compaction; a kept prefix makes the eviction non-leading, so applying such an outcome
rewrites the session log and resets the cursor instead of advancing the leading-prefix cursor.
They are separate turn-end components; neither reads the other's state. The **Memory service**
(category-scoped documents, pluggable backend, keyword index search, write snapshots, history
cursor) moves in with it. Dream, topic proposals, notes and reflection are product features and
stay in slimbot.

### D6 — Approval is an opt-in SDK module; the risk table is host-supplied

The **Approval module** moves into the SDK as an opt-in bundle of types and default hooks:
risk levels and control levels, the approval store with pending entries, the gate decision, Ask
turn-end redemption, pending-round history merging and prompt injection, pin protection against
consolidation, and unattended deny (an Ask in a run with no next turn is refused and no pending is
written). An Ask ends its own turn immediately with a staged owner-facing explanation and pending
list; the approval marker on that round drives pin protection. The host supplies the tool-name →
risk-level table. The SDK's `Tool` trait is **not**
extended with risk metadata, so the code preset and its equivalence baseline are untouched; the
code preset does not mount approval.

### D7 — The subagent runtime is an opt-in SDK module

The **Subagent runtime** moves into the SDK: agent definitions loaded from `agents/*.md`, their
registry and prompt section, `ToolCatalog` (tool name → factory, separating which tools exist from
which tools a run mounts, with per-run overrides), the runtime with its concurrency gate,
**Ephemeral session**s, nested synchronous runs executed on the kernel thread, the `subagent`
tool, and result delivery through a host callback seam. The code preset does not mount it; the bot
preset mounts it.

### D8 — Compatibility and acceptance gates

- slimbot's on-disk session, meta, history and memory files stay byte-compatible; old sessions
  resume and existing slimbot tests (including storage loading) stay green.
- Bot components land in slimcode with tests modeled on slimbot's existing behaviour semantics
  (scripted provider and fake tools, asserting external behaviour rather than internals).
- slimbot's full test suite plus the gateway integration tests are the adoption gate; the old
  harness is deleted only after they pass.
- The code preset equivalence baseline is updated only for the deliberate event expansion of
  ADR-0039; the pre-existing events remain asserted item by item.

### D9 — Cross-repo dependency style

slimbot depends on the SDK by path (`../slimcode/crates/sdk`) during co-development; once the
surface stabilizes the dependency is pinned to a git revision or a published package before CI or
release use.

## Considered Options

- **Keep the harness in slimbot and only fill seams** — rejected: two harnesses would keep
  diverging, which is the problem the migration exists to remove.
- **Async operands inside the SDK (or a tokio feature)** — rejected for now: it contradicts
  slimcode's runtime-agnostic positioning; the host shim keeps the bridge in one place.
- **A new internal `slimcode-harness` crate** — rejected: ADR-0031 already chose no new crate and
  `app` is the frontend-agnostic engine layer; split later if it outgrows itself.
- **A unified new session format with migration** — rejected: user data (sessions, memory,
  consolidation cursors) must survive the architecture change and slimbot must stay rollback-able.

## Consequences

- `slimcode-sdk` becomes the single public surface for both a coding-agent frontend and a bot
  host; slimbot shrinks to channels, scheduling and product features plus the narrow host shim.
- The two memory models exist side by side as selectable turn-end components; code-preset
  behaviour is preserved.
- A bot host's provider and tool calls pass through the host shim on the dedicated kernel thread;
  tool and provider implementations that depend on tokio context must be adapted inside the shim.
- `app` grows the bot harness modules; the SDK re-export list grows accordingly (ADR-0039).
