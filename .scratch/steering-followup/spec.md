# Steering and follow-up messages: queued user input that enters a running turn

Status: resolved

Source conversation: `/grill-with-docs` design rounds (2026-11-28), reference implementation
pi (`~/Downloads/Work/pi`, `packages/agent`). Terms: **Steering message** / **Follow-up message** /
**Prompt** / **Message history** / **Session** / **Session log** / **Engine** / **Phase hook**
(`GLOSSARY.md`). Architectural record: [ADR-0033](../../docs/adr/0033-steering-and-follow-up-messages.md),
which revises ADR-0031.

## Problem Statement

A **Session** embedded through the SDK is single-flight: while a **Prompt** runs, a second call to
`prompt` is rejected. A person or host that wants to correct the agent mid-turn — "stop editing
that file", "also check the tests" — has nowhere to put the text. The workaround added in the last
slice (`AgentSession::inject`) is broken beyond its name: it drains into the run's `RunState`
directly, so the injected **user** message never crosses the message sink. It is therefore absent
from `session.messages`, absent from the JSONL **Session log**, and never emitted as
`SdkEvent::Message`; the **Message history** of the next turn loses it while the assistant's reply
still refers to it. There is also no way to express the weaker intent "queue this, but only answer
it after you finish what you are doing" — today every queued text is treated identically.

## Solution

Adopt pi's two-message model over one shared, bounded queue primitive:

- A **Steering message** is queued while a turn runs and enters **Message history** as a user
  message before the next provider request. It never interrupts a provider call already in flight.
  It is also picked up at the would-stop boundary, so a steer typed during the final answer is not
  stranded until the next **Prompt**.
- A **Follow-up message** is queued while a turn runs and is consumed only when the agent would
  otherwise stop, letting the same run continue with one more iteration instead of ending and
  waiting for a new prompt.

Both mechanisms share one contract: the queued text becomes a real user message through the same
message sink as every other history entry (session state, JSONL, `SdkEvent::Message`), so the model,
the host and the log agree. Queue policy is bounded (64 entries, full = explicit `Err`), drain-all
per boundary, with no queue mode. Steering is owned by the SDK; follow-up is owned by the app layer
(the queue, the would-stop hook and its policy). Core gains the generic seam both need: an eighth
`before_stop` **Phase hook** and a kernel-owned staged-message path. Steering that outlives its turn
— queued while a run was in flight and delivered by neither boundary — degrades into a follow-up for
the next turn instead of being injected in front of the next prompt's first request.

> **Revision (review, D7 wins):** a `steer` issued while **no** turn is running is *not* demoted. It
> is polled at the next run's start and enters that turn's first provider request through `pre_chat`
> (pi parity). Only steering that outlived a turn it was aimed at degrades into a follow-up; US24
> below is read with this correction.

## User Stories

1. As a person chatting in a hosted slimcode UI, I want the text I type while the agent is working to be accepted rather than rejected, so that I do not have to wait for the turn to end before I can redirect it.
2. As that person, I want my mid-turn text to reach the model before its next step, so that I can stop a wrong path without abandoning the work already done.
3. As that person, I want a steering message not to abort a provider request or a tool already running, so that my keystroke does not tear a half-written file or a running command.
4. As that person, I want my steering message to appear in the transcript as my own message, so that I can see exactly what the model was told and when.
5. As that person, I want to queue a follow-up while the agent is still working, so that it is answered right after the current answer instead of being forgotten.
6. As that person, I want a follow-up queued during the final answer to still be picked up, so that the agent does not stop one step before answering me.
7. As that person, I want a steer typed during the final answer to still be picked up, so that text I sent while the agent was finishing is not silently stranded.
8. As that person, I want to withdraw text I have queued but not yet delivered, so that a typo or a change of mind does not reach the model.
9. As that person, I want the withdrawn text handed back to me, so that I can put it back in the composer instead of retyping it.
10. As a host developer embedding the SDK, I want to steer a running turn from any thread, so that a UI thread or an RPC handler can redirect the agent without owning the turn call.
11. As a host developer, I want follow-up to be a queue the engine consumes at would-stop, so that my host does not have to poll turn state or guess when it is safe to submit.
12. As a host developer, I want a full queue to return an explicit error naming the capacity, so that I can tell the user instead of losing text silently.
13. As a host developer, I want delivered steering and follow-up messages to arrive as `SdkEvent::Message`, so that one rendering path shows prompts, steering and follow-ups alike.
14. As a host developer, I want them in `session.messages` and the JSONL **Session log**, so that a resumed **Session** still contains what the model was told.
15. As a host developer, I want `prompt` to remain single-flight, so that a concurrent turn is still an explicit error and hosts learn to use the queues.
16. As a host developer, I want a disposed **Session** to reject later steering, follow-up and prompt calls, so that a dead handle cannot swallow text.
17. As a host developer, I want cancelling a turn to keep undelivered entries, so that an abort made for unrelated reasons does not destroy text the user queued.
18. As the slimbot host, I want steering and follow-up to ride the same public Engine/preset seam as the coding agent, so that one engine serves both and no privileged internal path is needed.
19. As a maintainer, I want a would-stop hook that forgets to stage a message to fail safe by stopping, so that a misconfigured host cannot spin the loop forever.
20. As a maintainer, I want the queue bounded and drain-all, so that a flooding host gets one clear error instead of unbounded memory growth or a per-message interleaving policy to maintain.
21. As a maintainer, I want the previous `inject` API and its broken history behaviour removed rather than kept as a compatibility layer, so that there is exactly one queued-user-message concept.
22. As a test author, I want to observe steering and follow-up only through the public `AgentSession` API with a scripted provider, so that tests describe what the model and the host see, not internal fields.
23. As a future front-end developer, I want the GUI/TUI/FFI entry points ticketed separately, so that this slice stays at the mechanism and the front ends are added without redesign.
24. As a person who typed just after the agent finished, I want that text answered as a follow-up of the next turn rather than folded into my next question, so that the agent is not confused about which request it is answering. *(Revision, review: this holds only for a steer aimed at a turn that then ended. Typing while no turn runs is not "just after" — that text is delivered in the next turn's first request, per D7.)*

## Implementation Decisions

### 1. Core gains an eighth phase: `before_stop`

`PhaseHooks` gains `before_stop: Vec<BeforeStop>` — a `GateHook` like `pre_chat`/`post_iteration`
— that runs at every would-stop boundary: the point where the model returned `FinishReason::Stop`
and the loop would otherwise end. It does not run on cancel, error, iteration cap or timeout. Hooks
run in registration order; `Abort` ends the run as elsewhere. The kernel continues the same run iff
at least one message was staged during the phase (see 2); a `Continue` that staged nothing is
treated as "stop", which is the fail-safe against an infinite loop. There is one `Stop` event and
one `after_turn` phase per run, exactly as today: follow-up continues the run, it does not fake a new
turn.

> **Revision (review):** this said "exactly once per run". The implemented — and required — rule is
> **once per would-stop boundary**, so at most once per stopping point: a boundary that staged a
> message continues the run and can reach another boundary. The per-run reading would strand a steer
> typed during the final answer of a continued run, which is exactly what US7 asks for. What is
> truly per-run is the `Stop` event and `after_turn`.

### 2. Staged user messages cross the message sink (the kernel owns emission)

`RunState` gains a staging method for user messages (`stage_user_message(text)`). Hooks never push
directly into `state.messages`; the kernel, after each phase's hooks have run, flushes whatever was
staged in order — push into the run's **Message history**, then emit `AgentEvent::Message` (usage
`None`) — before the loop proceeds to the next provider request. This is the single place that
emits, so a staged message and a naturally-produced message take the same path into `session.messages`,
the JSONL **Session log** and `SdkEvent::Message`.

Consequence: the SDK's turn builder no longer discards the returned history and no longer relies on
a hook mutating history behind the sink's back. The previous `inject`-specific drain hook in core is
replaced by a generic queue-drain hook factory (see 3), with no inject-specific API left anywhere.

### 3. One bounded queue primitive for both mechanisms

Core exposes a bounded FIFO of user texts, `UserMessageQueue`: `new` (capacity fixed at the exported
`USER_MESSAGE_QUEUE_CAPACITY` = 64), `push(text) -> Result<(), String>` (full = explicit error
naming the capacity, nothing dropped), `drain() -> Vec<String>` (all entries in push order,
non-blocking). It is `Clone` over a shared buffer and safe to push from any thread; it does not
touch the session lock. `with_capacity`, `len`, `is_empty` and a separate `clear` are not part of
the API — capacity is fixed and clearing is `drain` by the owner. The old `InjectQueue` name and
`INJECT_QUEUE_CAPACITY` retire with the old API.

Core also provides the two queue-to-phase adapters both layers use: a `pre_chat` adapter that
stages everything queued (steering's normal entry point) and a `before_stop` adapter that does the
same at the would-stop boundary.

### 4. App owns the follow-up mechanism

`crates/app` exposes a `FollowUpQueue` (the shared queue primitive under the follow-up name) and a
would-stop hook factory, `follow_up_when_stopped(queue) -> BeforeStop<'static>`, which stages every
queued follow-up as a user message. The queue may also hold steering demoted at the end of the
previous turn (see 5); the hook does not care where an entry came from. The hook's return is
`Continue` with the staging being the actual signal; app owns this policy so a bot host can compose
or replace it. The app layer does not own steering: steering's boundary policy (drain before every
provider request, plus the would-stop pickup and the end-of-turn demotion) is the SDK's, assembled
from the core adapters.

### 5. SDK is the steering surface and wires both mechanisms

`AgentSession` gains `steer(text) -> Result<(), String>`, `follow_up(text) -> Result<(), String>`
and `clear_pending() -> PendingMessages` (a struct with `steering: Vec<String>` and
`follow_up: Vec<String>`, in push order per queue). Steering and follow-up queues live beside the
existing cancel token, outside `Inner`, so `steer`/`follow_up` never wait on the turn's take/put
lock and are callable from any thread while a turn runs. Each turn's hook bundle is assembled as:
the code preset hooks, then the steering `pre_chat` adapter, then the steering `before_stop`
adapter, then app's `follow_up_when_stopped` hook — passed as `Preset::Custom`, because the bundle
is no longer exactly `Preset::Code`. The code preset's behaviour is otherwise unchanged.

`clear_pending` drains both queues and returns what was removed; nothing removed there is ever
delivered. `dispose` clears both queues before its existing teardown, and after dispose `steer`,
`follow_up` and `prompt` all return the disposed error.

When a turn ends — Completed, Cancelled or a provider error — any steering that never reached a
provider request is demoted to the follow-up queue instead of waiting to be injected before the
next prompt's first request. A steer that missed both the request boundary and `before_stop` is
stale with respect to the turn it was aimed at; injecting it in front of a new prompt would present
it as part of that new question. Demoted entries append after any follow-up already queued, stay
within the follow-up queue's bound (entries that do not fit remain in the steering queue and are
delivered at the next `pre_chat`, so nothing is lost), and are reported under `follow_up` by
`clear_pending`. A `steer` issued while no turn is running is not demoted — there is no just-ended
turn for it to be stale against; it enters the next turn's first provider request through
`pre_chat`, mirroring pi's start-of-run steering poll.

Because both `before_stop` hooks run, a boundary where steering and follow-up are both pending
delivers both, steering first. This differs from pi, which inspects steering before follow-up and
delays follow-up to a later boundary; the divergence buys one simpler rule ("everything queued at
the stop boundary is delivered there") and is recorded in ADR-0033.

### 6. API shape (interface decision)

```rust
// core
pub const USER_MESSAGE_QUEUE_CAPACITY: usize = 64;
pub struct UserMessageQueue { /* shared bounded FIFO, capacity 64; Clone + Send + Sync */ }
impl UserMessageQueue {
    pub fn new() -> Self;
    pub fn push(&self, text: impl Into<String>) -> Result<(), String>;
    pub fn drain(&self) -> Vec<String>;
}
impl RunState { pub fn stage_user_message(&mut self, text: impl Into<String>); }
pub struct PhaseHooks<'a> { /* … */ pub before_stop: Vec<BeforeStop<'a>> }
pub fn drain_user_messages_pre_chat(queue: UserMessageQueue) -> PreChat<'static>;
pub fn drain_user_messages_before_stop(queue: UserMessageQueue) -> BeforeStop<'static>;

// app
pub type FollowUpQueue = UserMessageQueue;
pub fn follow_up_when_stopped(queue: FollowUpQueue) -> BeforeStop<'static>;

// sdk
impl AgentSession {
    pub fn steer(&self, text: impl Into<String>) -> Result<(), String>;
    pub fn follow_up(&self, text: impl Into<String>) -> Result<(), String>;
    pub fn clear_pending(&self) -> PendingMessages;
}
pub struct PendingMessages { pub steering: Vec<String>, pub follow_up: Vec<String> }
```

Text is accepted verbatim; empty or whitespace-only text is not validated (pi parity) and becomes
an empty user message. There is no new `SdkEvent` variant: delivered entries use `Message`, and the
SDK/FFI surface carries no queue-update event. Each front end tracks its own pending list; the GUI
host additionally publishes that list over its own `queue` wire event (ticket 05, a host-level
addition rather than an SDK contract).

### 7. History and replay semantics

A delivered steering or follow-up message is an ordinary user message in **Message history**: it is
persisted to the JSONL **Session log** and included in the next turn's context and in compaction.
It carries no tag or metadata, so a replay cannot distinguish it from a typed **Prompt**; that
limitation is documented rather than papered over (pi has the same property). Ordering follows the
flush rule: a steering message staged at `pre_chat` appears after the tool results of the previous
iteration and before the next provider request; a follow-up staged at `before_stop` appears after
the final assistant message.

### 8. Documentation and terminology

- `GLOSSARY.md` gains **Steering message** and **Follow-up message**, both cross-referenced to
  **Prompt** and **Message history**; `inject` is no longer a term.
- New ADR-0033 records the phase addition, the staged-message/sink rule, the app/SDK split, the
  bounded/drain-all divergence from pi, and the stop-boundary both-delivered rule; ADR-0031 gets a
  revision note (eight phases; SDK assembles `Preset::Custom`).
- `docs/development.md` catches up in the code slice: SDK surface list gains the three methods, the
  seven-phase description becomes eight, and the stale claim that the SDK assembles exactly
  `Preset::Code` (plus `Engine::code`'s rustdoc) is corrected.

## Testing Decisions

A good test asserts what the model saw and what the host can observe — the message list handed to
each provider call, `session.messages`, the JSONL log, and emitted `SdkEvent`s — never private
fields or hook internals. Existing seams are preferred: the SDK public API with a scripted provider
(prior art: `crates/sdk/tests/pending_inject.rs`, `crates/app/tests/guardrails_rollback.rs`) and the
core loop's phase tests (`crates/core/src/agent.rs`). One new seam is unavoidable — the staged
message path — and it is tested at the core loop level plus end-to-end through the SDK, not
exposed as a test-only hook.

Cases:

1. Steering queued mid-turn enters the next iteration only; the first provider call does not see it (migrated from `pending_inject.rs`).
2. Steering queued before the turn enters the first iteration, after the prompt message.
3. A batch drains in push order; text pushed after the drain waits for the following iteration.
4. Steering queued during the final answer prevents the stop and is answered in the same run (no new prompt).
5. Follow-up queued mid-turn: the model's first stop triggers it, the same run continues, the second stop ends the prompt, with one `TurnFinished` and one `after_turn`.
6. Follow-up queued before the prompt is answered only after the agent's first answer.
7. Delivered entries appear in `session.messages`, in the persisted JSONL (reload equals live state) and as `SdkEvent::Message` in delivery order.
8. `clear_pending` returns both queues' contents in push order (including steering demoted at a turn's end), empties them, and nothing delivered afterwards.
9. A full queue returns `Err` naming the capacity; accepted count equals 64 per queue; nothing is dropped silently.
10. `dispose` clears pending entries and makes later `steer`/`follow_up`/`prompt` return the disposed error without panic or hang.
11. A cancelled turn does not run `before_stop`; leftover steering is demoted into the follow-up queue and survives into the next turn.
12. A would-stop hook that returns `Continue` while staging nothing stops the loop (core-level fail-safe test).
13. A real second thread can `steer` a running turn (std thread + channel), proving the no-session-lock claim.
14. An app-level Engine test shows a `FollowUpQueue` continuing a turn without any SDK involvement.
15. A steer queued while no turn is running is delivered in the next prompt's **first** provider
    request, after that prompt's message (it is not demoted — D7 wins, settled in review). A steer
    that outlived the turn it was aimed at (Completed, Cancelled, error) is absent from the next
    prompt's first provider request and is delivered at that run's would-stop as a follow-up,
    appended after entries already queued; overflow beyond the follow-up capacity stays in steering
    and is delivered at the next `pre_chat`.

## Out of Scope

- GUI, TUI and FFI entry points (`steer`/`follow_up`/withdraw in the front ends, the FFI symbols and
  the Node demo): landed as issue 05 (resolved); the mechanism itself stays at the SDK/app seam.
- Queue modes: no `one-at-a-time`/`all` switch; every boundary drains all (intentional divergence
  from pi, recorded in ADR-0033).
- Configurable or unbounded queue capacity, and any priority/interleaving policy between the two
  queues.
- An async or non-blocking API; hosts may call from any thread as today.
- Message metadata/tags that would let a replay distinguish injected messages from typed prompts.
- Interrupting an in-flight provider request or a running tool from a steering message.
- New `SdkEvent` variants, or SDK/FFI wire events, for queue state (the GUI host's `queue` wire
  event is host-owned; see issue 05).
- Multi-session scheduling, session forking, or changes to compaction thresholds.
- Bot-preset rollback semantics for staged messages (the bot preset's `after_turn` truncation is
  unchanged; a bot host that rolls back also rolls back delivered injected messages).

## Further Notes

- **pi mapping**: `steer` ↔ `agent.steer`, `follow_up` ↔ `agent.followUp`,
  `clear_pending` ↔ `clearQueue` (but returns the texts), `before_stop` ↔ the inner loop's
  "agent would stop" check plus `getFollowUpMessages`, the `pre_chat` adapter ↔ `getSteeringMessages`
  polling at each request boundary, `UserMessageQueue` ↔ `PendingMessageQueue` minus `QueueMode`.
- **Intentional divergences from pi** (all recorded in ADR-0033): bounded 64 + explicit `Err`
  instead of an unbounded silent queue; drain-all instead of `one-at-a-time`; both pending queues
  delivered at one stop boundary instead of steering-first-then-later-follow-up; no queue-update
  event in the SDK/FFI contract (hosts track their own list; the GUI publishes one); no
  `continue()` special case.
- **Why not an outer loop in app**: re-running `Engine::run_turn` for a follow-up would fabricate a
  second turn boundary, duplicate `Stop`/`after_turn`, and break the "one turn = one
  `initial_message_count`" assumption that rollback and compaction rely on.
- **Bounded, not lossy**: every full-queue path returns `Err`; the only silent loss path is
  `dispose`, which is an explicit teardown.
- **Consumer**: slimbot is the intended first host; nothing in this slice requires it to exist in
  the repo, the SDK integration tests stand in for it.
