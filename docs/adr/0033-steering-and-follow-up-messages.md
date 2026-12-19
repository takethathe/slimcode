# Steering and follow-up messages ride one staged-user-message path through an eighth phase

> **Revised by [ADR-0034](./0034-per-iteration-provider-settings-and-after-iteration-hook.md):**
> the SDK's `Preset::Custom` bundle gains a `pre_chat` provider-policy adapter and a
> `post_iteration` after-iteration hook adapter; `before_stop` and the staged-message path stay
> unchanged.

A **Session** is single-flight: while a turn runs, a second `prompt` is rejected. A host that wants
to redirect the agent mid-turn therefore has nowhere to put the text. The previous slice added
`AgentSession::inject`, but it drained straight into `RunState.messages`: the injected user message
never crossed the message sink, so it was missing from `session.messages`, from the JSONL session
log, and from `SdkEvent::Message`, while the assistant's reply still referenced it — the next
turn's context silently lost half the conversation. pi solves the same problem with two concepts,
**steering** (mid-run) and **follow-up** (when the agent would stop). We adopt both, split by layer:
steering on the SDK surface, follow-up in the app layer, over one kernel path that makes queued user
text indistinguishable from any other history entry.

Source spec: `.scratch/steering-followup/spec.md`, tickets `01..05`. Reference implementation:
pi `packages/agent` (`agent-loop.ts`, `agent.ts`, `types.ts`). Terms: **Steering message** /
**Follow-up message** (`GLOSSARY.md`). Revises ADR-0031.

## Decisions

### D1 — `before_stop` is an eighth phase, and only a staged message continues the run

`PhaseHooks` gains `before_stop`, run once per run at the point where the model returned
`FinishReason::Stop` and the loop would end (never on cancel, error, iteration cap or timeout). The
kernel continues iff the phase staged at least one message; a `Continue` action with nothing staged
is treated as a stop. This single rule is the fail-safe: a host hook cannot spin the loop, and a
follow-up hook does not need a second "please continue" flag that could disagree with the message it
delivered. One `Stop` event and one `after_turn` per run stay true — a follow-up extends the turn, it
does not fabricate a second one.

> **Revised in review (D1, cadence):** `before_stop` runs once per **would-stop boundary**, not once
> per run. A boundary that staged a message continues the run, which can reach another boundary, so
> the phase runs as many times as the run is about to stop. The per-run reading was wrong because it
> is incompatible with what the phase is for: a steer typed during the final answer of a continued
> run must still be picked up, and that answer's stop is a second boundary of the same run. What is
> per-run remains the pair this decision is really about — one `Stop` event and one `after_turn`.

**Rejected**: an app-layer outer loop that re-runs `Engine::run_turn` for each follow-up. It would
produce a second turn boundary, duplicate `Stop`/`after_turn`, and break the "one turn = one
`initial_message_count`" assumption behind rollback and compaction.

### D2 — The kernel emits; hooks only stage

Hooks cannot reach the message sink through the current `GateHook` signature, which is exactly why
`inject` bypassed history. Rather than widening every hook to carry an event sink, `RunState` gains
`stage_user_message`; the kernel flushes staged messages after each phase in order — push to
**Message history**, then emit `AgentEvent::Message` (usage `None`) — before the loop proceeds. One
emission point, so a staged message takes the same path as a naturally produced one into
`session.messages`, the JSONL log and `SdkEvent::Message`; the SDK's turn builder no longer needs to
merge a returned history vector.

**Rejected**: adding `&mut dyn FnMut(AgentEvent)` to `GateHook` (blast radius across all phases and
their tests, and hooks could emit arbitrary events); keeping the direct-push drain hook (the bug D2
exists to remove).

### D3 — One bounded queue primitive, steering in the SDK, follow-up in the app

Core owns `UserMessageQueue`: a cloneable, thread-safe, bounded FIFO of user texts (capacity 64,
full = explicit `Err`), with `push`/`drain` and no mode, capacity setter or separate `clear`. The SDK
owns steering's boundary policy (drain before every provider request via a `pre_chat` adapter, plus a
would-stop pickup so a steer typed during the final answer is not stranded). The app layer owns the
follow-up mechanism — `FollowUpQueue` (the same primitive under its domain name) and
`follow_up_when_stopped`, a `before_stop` hook that stages everything queued.

Divergences from pi, chosen for a library that cannot assume a responsive UI: a bounded queue that
errors instead of growing silently; drain-all instead of `one-at-a-time`; no `QueueMode` dimension
and no `continue()` special case.

**Rejected**: unbounded pi parity (a host that never drains would leak); `QueueMode` (a second policy
dimension with no consumer yet); a separate follow-up queue implementation (duplication).

### D4 — At a stop boundary, both pending queues are delivered (steering first)

pi inspects steering before follow-up and delays a pending follow-up to a later boundary. We run both
`before_stop` hooks and deliver whatever either staged, steering first. The rule is simpler and
matches the meaning of the boundary — the agent is stopping, so both "redirect me now" and "answer
this after you finish" are due — and it still produces exactly one further provider request.

**Rejected**: pi's steering-priority/skip-follow-up rule (an ordering subtlety with no observable
benefit once both queues are drained at the same boundary).

### D5 — Lifetime: completion consumes, cancellation retains, disposal clears

`before_stop` runs only on model completion. A cancelled or failed turn keeps pending entries for the
next prompt (leftover steering becomes follow-up per D7); `dispose` clears both queues and rejects
later `steer`/`follow_up`/`prompt` with the disposed error. `clear_pending` drains both queues and
returns the texts so a host can refill its composer — the only way text leaves the system
undelivered, and it is explicit.

### D6 — The SDK now assembles a `Preset::Custom`

The bundle is no longer exactly the code preset, so `AgentSession` builds
`code_phase_hooks + steering pre_chat + steering before_stop + follow_up_when_stopped` as
`Preset::Custom`. `Preset::Code` remains the public "code defaults only" constructor for hosts; its
rustdoc and `docs/development.md` must stop claiming it is what `AgentSession` assembles.

### D7 — Steering that outlives its turn degrades into a follow-up

When a turn ends — Completed, Cancelled or a provider error — any steering that never reached a
provider request is moved into the follow-up queue (appended after entries already queued). A steer
that missed both the request boundary and `before_stop` is stale with respect to the turn it was
aimed at; keeping it as steering would inject it *before* the next prompt's first provider request,
presenting it as part of a question it never addressed. Degrading it to a follow-up means the next
turn answers it after its own answer, which is the honest reading of "I typed this too late".

The demotion respects the follow-up queue's bound: entries that do not fit remain in the steering
queue and are delivered at the next `pre_chat`, so nothing is lost and no new failure surface (an
error nobody can observe at turn end) is created. The move is a single primitive,
`UserMessageQueue::move_front_into`: it locks both buffers and moves entries straight from the
steering buffer into the follow-up buffer, so concurrent touches of the two queues can neither lose
an entry nor reorder one. Demoted text is reported under `follow_up` by
`clear_pending`. A steer issued while no turn is running is not demoted — there is no just-ended
turn for it to be stale against — and enters the next turn's first request through `pre_chat`.

**Rejected**: leaving late steering in place (it hijacks the next prompt's first request);
dropping it (silent loss); auto-starting a new turn to answer it (invents turn boundaries and an
idle scheduler this design deliberately does not have).

## Consequences

- ADR-0031's seven phases become eight; its D2/D5 wording is revised in place via a pointer note.
- The SDK loses `inject` (pre-1.0 breaking change) and gains `steer`/`follow_up`/`clear_pending`.
- Delivered steering/follow-up messages are ordinary user messages: persisted, replayed,
  compacted, and **indistinguishable from typed prompts after the fact** (no tag or metadata). pi
  has the same limitation; it is documented rather than simulated.
- The entry points landed as ticket `05` (`.scratch/steering-followup/issues/05`, resolved): the FFI
  grew to 16 symbols (`steer` / `follow_up` / `clear_pending` over the existing 13), the TUI turns a
  running turn's Enter into a steering message and Alt+Enter into a follow-up, keeps a queued entry in
  the transcript as a `queued steering: …` / `queued follow-up: …` line and hands it back on Esc
  (`withdraw_pending`), and the GUI 前端 carries a queue strip over the same three SDK calls plus a
  `steer` / `follow_up` / `clear_pending` Tauri command trio. No queue-state event enters the SDK or
  the FFI contract; each host tracks its own pending list. The GUI host publishes that list over its
  own `queue` wire event (alongside pruning it from delivered `Message` events) — a host-level
  addition, not a change to the SDK surface.
