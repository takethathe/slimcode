# Per-iteration provider settings and the after-iteration hook

Status: resolved

Source conversation: `/grill-with-docs` design rounds (2026-12-19). Terms: **Iteration** (new),
**After-iteration hook** (new), **Provider policy** (new), **Provider settings patch** (new),
**Phase hook**, **Engine**, **Preset**, **RunState** (kernel state carried across phases), **SDK**,
**AgentSession**, **ProviderConfig**, **provider-owned concern**, **Message history**,
**Session log**, **SdkEvent**, **Steering message**, **Follow-up message** (`GLOSSARY.md`).
Decision record: ADR-0034 (to be written); respects ADR-0016, ADR-0021, ADR-0023, ADR-0031,
ADR-0033.

## Problem Statement

A host embedding slimcode through the **SDK** or the **Engine** cannot steer provider settings
from one **Iteration** to the next. `ProviderConfig` is borrowed once for a whole run: the thinking
flag (`enable_thinking`) is the same for every provider request in a turn, and temperature does not
exist in provider settings or on the wire at all. A host that wants a cheap, non-reasoning first
iteration, a reasoning pass only after tools run, or a per-iteration sampling temperature has no
place to express it short of forking the loop or handing the provider a pre-baked request.

At the same time, the SDK's `AgentSession` exposes no host hook at the end of an iteration. The
kernel already has a `post_iteration` phase hook boundary, but `AgentSession` assembles its own
`Preset::Custom` internally and a host depending only on `slimcode-sdk` cannot reach it. A host
(e.g. a bot runtime built on the Engine) therefore cannot stop a run after a tool batch, cannot
decide whether the next iteration should run, and cannot add a corrective or reminder user message
for the next iteration. Mutating the message list directly from an outside seam is not an option:
the **Session log**, `session.messages`, and `SdkEvent::Message` are driven by kernel-emitted
message events, so a bypassed message makes the model's history disagree with what the host and
the log see.

## Solution

Add two capabilities over the existing eight-phase pipeline, exposed at both the **Engine** seam and
the **SDK** `AgentSessionOptions`:

1. **Per-iteration provider settings** — thinking and temperature become overridable per provider
   request. The kernel gains a sticky per-request **Provider settings patch** on its run state;
   each provider request uses the base `ProviderConfig` layered with the current override.
   The SDK adds static defaults (`with_thinking`, `with_temperature`), a per-iteration
   **Provider policy** callback evaluated before every provider request with the upcoming 1-based
   **Iteration** number, and hook-side setters/resets. Precedence is policy callback > hook
   override (sticky) > static defaults.
2. **After-iteration hook** — an SDK host hook at the existing `post_iteration` boundary: after a
   Tool batch has been applied and before the next provider request, the hook may continue or stop
   the run and may append user messages that enter **Message history** through the kernel's staged
   user-message path. The hook gets a read-only view of the full history (including the batch's
   results), never direct mutable access to the message list.

Both capabilities also exist for Engine hosts directly through the existing `PhaseHooks` /
`Preset::Custom` seam; `slimcode-sdk` re-exports a curated copy of the Engine construction and hook
types so an external host can depend on the SDK crate alone. Default behavior is untouched: with
no new options and no override, requests and every public observable surface stay byte-identical to
today.

## User Stories

1. As an SDK host developer, I want a session option to set thinking for every loop iteration, so that I can turn reasoning off (or on) for a session without patching the provider.
2. As an SDK host developer, I want thinking to stay at today's default when I do not set it, so that an ordinary session is unchanged.
3. As an SDK host developer, I want a session option to set a temperature for loop iteration requests, so that I can control sampling without custom provider code.
4. As an SDK host developer, I want temperature omitted from the request when unset, so that default requests keep the exact wire bytes they have today.
5. As an SDK host developer, I want a per-iteration provider policy callback, so that different iterations in one turn can use different thinking and temperature settings.
6. As that host, I want the policy callback evaluated before every provider request — including the first request of a turn and every iteration produced by a follow-up message — so that no provider call bypasses the policy.
7. As that host, I want the policy callback to receive the upcoming 1-based iteration number, so that I can express rules like "no thinking on iteration 1, thinking afterwards".
8. As that host, I want the policy callback to return a partial patch where an unset field means "make no policy decision", so that I only state the fields I want to control.
9. As that host, I want a field the policy leaves unset to fall back to the after-iteration hook override and then the static default, so that precedence is predictable.
10. As that host, I want an earlier policy value not to leak into a later request where the policy leaves that field unset, so that per-iteration decisions are genuinely per-iteration.
11. As that host, I want the policy callback to be authoritative over the hook override and static defaults for the fields it sets, so that one place always has the last word per request.
12. As that host, I want a non-finite temperature (NaN, infinity) returned by the policy to fail the turn with an error, so that an invalid value never reaches the provider wire as `null`.
13. As an Engine host, I want to set and reset thinking and temperature from any phase hook through the run state, so that a custom `Preset::Custom` bundle can steer provider settings per iteration.
14. As an Engine host, I want an override set by a hook to remain in effect for subsequent iterations until changed or reset, so that I do not have to reapply it every iteration.
15. As an Engine host, I want resetting an override to fall back to the base provider configuration, so that a temporary setting can be undone cleanly.
16. As an Engine host, I want the kernel to compute an effective provider configuration per provider request from the base configuration plus the override, so that the provider sees the intended settings on every call.
17. As an Engine host, I want no override to pass the base configuration unchanged, so that the equivalence baseline stays byte-for-byte identical.
18. As an SDK host developer, I want an after-iteration hook that runs after each tool-call iteration's Tool batch has landed and before the next provider request, so that I can react to the batch's results before the model sees them.
19. As that host, I want the hook to run even when every tool call in the batch was skipped by a pre-tool hook, so that the boundary is tied to the iteration, not to tool execution success.
20. As that host, I want the hook not to run at the would-stop final-answer boundary, so that follow-up and steering behavior remains where it is (`before_stop`), not duplicated.
21. As that host, I want the hook not to run when a batch was cancelled or cut short before results landed, so that it never observes a half-applied batch.
22. As that host, I want the hook to return a Continue or Stop decision, so that I can let the next iteration run or end the run under control.
23. As that host, I want Stop to end the turn as an ordinary completion with the existing abort path, so that no new stop reason, event, or wire value is introduced.
24. As that host, I want the hook to read the full current message history, including the tool results that just entered it, so that my decision can depend on what the model just saw.
25. As that host, I want the history view to be read-only, so that I cannot accidentally desynchronize the model, the session state, and the session log.
26. As that host, I want the hook to append one or more user messages in order, so that I can inject a correction, reminder, or next-step instruction before the next iteration.
27. As that host, I want each appended user message to become a first-class history entry — emitted as `SdkEvent::Message`, mirrored into `session.messages`, appended to the JSONL **Session log**, replayed on resume, and present in the next provider request — so that everything agrees on what the model was told.
28. As that host, I want an appended user message to be flushed even when the hook also returns Stop, so that an explanation or handoff note is not silently dropped.
29. As that host, I want the hook to set and reset thinking and temperature for subsequent iterations, so that an after-tool decision can change the next provider request's behavior.
30. As that host, I want a non-finite temperature rejected at the set point, so that the hook gets an explicit error instead of sending an invalid value.
31. As that host, I want the hook returning an error to fail the turn like a provider error, so that failure handling is uniform: `after_turn` does not run, `prompt` returns `Err`, and the log closes as an error.
32. As that host, I want messages appended before a hook error not to be flushed, so that a failed turn does not leave partial extra history behind.
33. As that host, I want the hook registered once at session creation and fixed for the session, so that turn execution has no lock or configuration race.
34. As that host, I want the single hook to be composable inside one closure, so that SDK options stay simple while the Engine layer still supports multiple hooks per phase.
35. As an Engine host, I want to register an `after_iteration` behavior directly as a `post_iteration` phase hook with mutable run state and staged user messages, so that the Engine seam alone provides the full capability without the SDK layer.
36. As an Engine host (e.g. a bot runtime), I want to depend only on `slimcode-sdk` and reach the Engine construction and hook seam through re-exports, so that I do not need a second direct dependency on the app crate.
37. As an SDK host, I want static thinking and temperature options to affect loop iteration requests only, so that turn-end compaction keeps its own fixed provider configuration.
38. As an SDK host, I want session options to be supplied at session creation (not persisted), so that a resumed session receives the same options from its host, matching how the host-owned prompt works.
39. As an SDK host, I want the after-iteration hook and provider policy to work with the async prompt facade as well, so that a host driving turns on the dedicated kernel thread gets the same behavior.
40. As a host developer, I want temperature range validation to stay provider-owned, so that a provider with a different allowed range is not constrained by an SDK constant.
41. As a maintainer, I want the staged-user-message path to remain the only route for hook-added messages, so that ADR-0033's one-emission-point rule is preserved.
42. As a maintainer, I want no new `StopReason` and no changes to FFI, CLI, or GUI contracts, so that existing hosts and equivalence baselines are unaffected.
43. As a maintainer, I want the kernel to validate non-finite temperatures before a provider call as a backstop, so that even a raw Engine host cannot send an invalid float on the wire.
44. As a maintainer, I want `ProviderConfig` to stay cloneable and comparable for tests, accepting `PartialEq` without `Eq` because of the float field.
45. As a test author, I want to assert all new behavior through public seams with a scripted provider that records the messages and `ProviderConfig` it receives, so that tests describe external behavior, not internal state.

## Implementation Decisions

### 1. Temperature becomes a provider-owned setting

- `ProviderConfig` gains `temperature: Option<f32>`, defaulting to `None`, with a builder setter
  (`with_temperature`). It is a **provider-owned concern** (ADR-0016) that crosses the provider
  seam; no `config.toml` key, environment variable, or frontend flag is added.
- Because a float cannot implement `Eq`, `ProviderConfig` derives `PartialEq` only (drop `Eq`).
  Any test or type bound relying on `Eq` is adjusted; nothing in production code required `Eq`.
- The wire request gains an optional `temperature` number serialized only when `Some`; `None`
  omits the field entirely, so an ordinary request keeps today's byte shape. The provider passes
  `config.temperature` through verbatim as a JSON number.
- No client-side range clamp (0..=2 etc.) is imposed; the provider decides valid ranges.
  Finiteness is validated at the boundaries described below.

### 2. Per-request provider settings patch on the kernel run state

- A public partial-patch value — `ProviderSettingsPatch { thinking: Option<bool>,
  temperature: Option<f32> }` — lives in core (re-exported by app and SDK). A field that is `None`
  means "no opinion / inherit the layer below".
- `RunState` carries a sticky patch initialized empty for each run. Hooks may set/reset fields:
  - `set_thinking(bool)` / `reset_thinking()`
  - `set_temperature(f32) -> Result<(), String>` (rejects non-finite) / `reset_temperature()`
- Sticky means a set value remains in effect for later iterations until changed or reset; reset
  clears the field so the base configuration applies again.
- Before each provider request the kernel computes the effective `ProviderConfig` from the run's
  base configuration layered with the current patch, and passes that to the provider. With no
  override it passes the base configuration unchanged (equivalence gate). The kernel also rejects a
  non-finite temperature as a backstop before issuing the call.
- `RunSpec.provider_config` remains the base configuration (read-only collaborators stay
  immutable); overrides live on the state. The patch is per run/turn and never persisted across
  turns.

### 3. The hook boundary is the existing `post_iteration` phase

- No new phase is added. The boundary is the existing `post_iteration` **Phase hook**: after a
  Tool batch has been applied and before the next provider request. It runs only when the model
  finished with tool calls (even if every tool was skipped by `pre_tool`). It does not run at the
  would-stop final-answer boundary (`before_stop`), after cancellation, after a `pre_tool` abort, or
  on provider error.
- "Do not continue the next iteration" reuses the existing `HookAction::Abort` path: staged user
  messages are flushed first (never dropped), the abort reason is recorded in run extensions,
  `after_turn` still runs, and the externally visible `StopReason` is `Completed`. No new
  `StopReason`, event, or wire value is added.
- Message additions stay on the single staged path: hooks only call `stage_user_message`; the
  kernel flushes staged messages after the phase, pushing each into **Message history** and
  emitting `AgentEvent::Message` (which drives `session.messages`, the **Session log**,
  `SdkEvent::Message`, and resume). Direct pushes into the message list are not exposed as a
  supported SDK operation.

### 4. Engine host surface and SDK re-exports

- The Engine construction seam shape is unchanged (`Engine`, `Preset::Code` / `Preset::Custom`
  with `PhaseHooks`, `RunSpec`, `RunState`, `HookAction`, `ToolHookAction`, `RunConfig`, `Tracer`).
  Engine hosts attach behavior at `post_iteration` (or any phase) and steer provider settings via
  the new `RunState` setters/resetters.
- `slimcode-sdk` re-exports a curated set of these Engine construction/hook types plus
  `ProviderSettingsPatch`, so an external host depending only on `slimcode-sdk` can use the Engine
  seam directly. `slimcode-app` remains the implementation home.

### 5. SDK provider settings options

- `AgentSessionOptions` gains:
  - `with_thinking(bool)` — static default for loop iteration requests. Unset preserves today's
    behavior (thinking on, wire omits `enable_thinking`).
  - `with_temperature(f32)` — static default for loop iteration requests. Unset leaves the wire
    field omitted. A non-finite value is rejected by `create_agent_session` with `Err`.
  - `with_provider_policy(Arc<dyn Fn(usize) -> ProviderSettingsPatch + Send + Sync>)` — the
    **Provider policy** callback.
  - `with_after_iteration(Arc<dyn Fn(&mut AfterIterationCtx) -> Result<IterationAction, String> +
    Send + Sync>)` — the **After-iteration hook**.
- Static defaults are applied by deriving the session's loop provider configuration (resolved
  configuration plus static thinking/temperature); the configuration used by turn-end compaction
  is not modified, so compaction keeps its own fixed settings and adding temperature does not
  change compaction requests.
- The policy callback is evaluated before every provider request: the first request of a turn and
  every iteration produced by a **Follow-up message** continuation. Its input is the upcoming
  request's 1-based **Iteration** number (no message snapshot).
- Policy patch fields that are `Some` are authoritative for that request. Fields that are `None`
  fall back to the after-iteration hook's sticky override, then the static default; a value the
  policy returned on an earlier request never leaks into a later request where the policy leaves
  that field unset. A non-finite temperature returned by the policy fails the turn as an `Err`.
- Precedence: provider policy (per request) > after-iteration hook override (sticky) > static
  option defaults. Hook resets fall back to the static/base layer.
- Options are creation-time session configuration and are not persisted; a resumed session receives
  them again from the host.

### 6. SDK after-iteration hook contract

- The hook is a single optional callback fixed at session creation, `Send + Sync + 'static`, and
  runs on the loop thread; a host needing several behaviors composes them in one closure. The
  Engine layer still supports multiple `post_iteration` hooks in registration order.
- `AfterIterationCtx` provides:
  - the 1-based **Iteration** number that just finished;
  - `messages() -> &[AgentMessage]`, a read-only snapshot of the full current history including
    the tool results just applied;
  - `append_user_message(text)` — may be called multiple times; appends are staged in call order
    and flushed by the kernel after the phase;
  - `set_thinking(bool)` / `reset_thinking()`;
  - `set_temperature(f32) -> Result<(), String>` (rejects non-finite) / `reset_temperature()`.
- `IterationAction` is `Continue` or `Stop`:
  - `Continue`: staged appends are flushed in order, then the next iteration runs and sees them;
  - `Stop`: maps to the core `Abort` path; staged appends are still flushed in order, then the run
    ends as `Completed`;
  - `Err(...)`: the turn fails along the provider-error path — `after_turn` does not run,
    `AgentSession::prompt` returns `Err`, the session log closes on an error boundary, and any
    messages accumulated by the hook before the error and any config mutations are not applied.
- The SDK implements the hook as a `post_iteration` phase hook adapter that validates and applies
  the context's staged messages and overrides only after the closure returns `Ok`.

### 7. Documentation and unchanged surfaces

- Add/update `GLOSSARY.md` terms: **Iteration**, **After-iteration hook**, **Provider policy**,
  **Provider settings patch**; update provider-config vocabulary to include temperature.
- Write ADR-0034 recording: narrow append-only SDK hook vs arbitrary message rewrite, reusing
  `Abort` instead of a new stop reason, unified provider policy and precedence, temperature
  validation boundary, and Engine re-export rationale.
- Update architecture/usage docs for the Engine seam and SDK options.
- Unchanged: FFI options/symbols/ABI, CLI flags/commands, GUI wire events and Card generator,
  `StopReason` variants, `SdkEvent` variants, compaction behavior, and the default request bytes
  when no new option is set.

## Testing Decisions

**What makes a good test.** Assert only what a host, a provider, or a caller can observe: the
messages and `ProviderConfig` handed to each provider request, the stop reason returned by a turn,
the ordered `SdkEvent` stream, `session.messages()`, the persisted JSONL **Session log** and its
replay, and error returns. Do not assert private fields, internal helper calls, source text, or
module structure.

**Seam choice — existing seams only, three layers, no new test seam.** The primary behavioral seam
is the public SDK surface; the Engine and wire seams are used only for capability that lives at
those layers.

1. **SDK public seam (primary, highest).** Drive `AgentSession` through `AgentSessionOptions` with
   an injected scripted `Provider` that records the messages and `&ProviderConfig` it receives per
   call, and subscribe to `SdkEvent`s. Existing prior art: the SDK integration suites that inject
   a scripted provider and assert messages, events, persistence and replay (steering, follow-up,
   exact system prompt, auto-compaction, resources/config, async facade). This seam pins static
   thinking/temperature, provider policy evaluation per iteration (including follow-up-created
   iterations, partial patch fallback, no leakage of earlier policy fields, precedence),
   after-iteration hook Continue/Stop/append/multiple appends/set/reset/error behavior,
   event/log/session consistency for appended user messages, default byte behavior when options
   are unset, compaction unaffected, and the async facade path.
2. **Engine public seam.** Drive `Engine` with `Preset::Custom(PhaseHooks)` and a scripted provider
   plus recording renderer. Existing prior art: the app integration suites for follow-up,
   guardrails/rollback, trace and equivalence baseline. Covers an Engine host setting/resetting
   thinking and temperature on `RunState` in `post_iteration`/`pre_chat`, staging user messages,
   sticky override and reset-to-base, `Abort` semantics, and byte-equivalence when no override is
   set.
3. **Provider wire seam.** Request serialization tests for the endpoint provider: temperature
   omitted when `None` and serialized as a number when `Some`, `enable_thinking` omission unchanged
   when on, and the locked default request bytes unchanged. Existing prior art: the wire tests that
   lock the full request JSON literal and the `enable_thinking` omission/serialization test.

**Regression guards.** The existing SDK and app equivalence baselines (`baseline_goldens`
snapshots and equivalence-baseline suites) must stay unchanged and green, proving the code preset's
default observable surface did not move. Existing steering and follow-up tests continue to pin
`before_stop` behavior; the new hook must not alter them.

**Test coverage checklist (behavioral):**

- Static `with_thinking(false)`/`with_thinking(true)`/unset and `with_temperature(0.3)`/unset are
  observed on every loop provider request; compaction's request is unaffected by the static
  temperature.
- Wire request omits `temperature` when unset and includes the number when set; default bytes
  unchanged.
- Provider policy receives 1-based iteration numbers across a multi-iteration tool turn and a
  follow-up continuation; Some fields win, None fields fall back to hook override then static;
  a field set by policy on iteration 1 and left unset on iteration 2 does not leak.
- Policy returning non-finite temperature fails the turn with `Err`.
- After-iteration hook runs after each tool-call batch (including all-skipped batches), does not
  run at the final-answer boundary or after cancel/abort.
- Hook `Continue` stages one or many user messages: next provider request has them in order;
  `SdkEvent::Message`, `session.messages()`, JSONL log and replay all contain them.
- Hook `Stop` with staged user messages flushes them then returns `Completed`; no new stop reason
  or event shape.
- Hook `set_thinking`/`set_temperature` sticky across iterations; `reset_*` restores static/base;
  non-finite `set_temperature` returns `Err`; hook `Err` fails the turn and discards unflushed
  appends.
- Engine host path: `RunState` setter/resetter observed on provider requests; no-override run
  matches baseline; staged user message at `post_iteration` enters history and events; `Abort`
  keeps staged message then completes.
- Config creation rejects non-finite static temperature with `Err`.
- Exhaustive-ish sanity: `AgentSession` remains `Send + Sync`; `prompt_async` with hook and policy
  produces the same observable behavior as synchronous `prompt`.

## Out of Scope

- Any FFI change: no new symbols, no options JSON fields, no ABI version bump, no event changes.
- CLI flags, TUI display, `config.toml` / environment keys, GUI settings or wire events, and the
  GUI Card generator configuration.
- Arbitrary SDK-level rewriting, truncating, inserting, or deleting of existing messages in
  **Message history**; rewrites of the append-only **Session log**; new log record or checkpoint
  kinds.
- A new `StopReason` variant or any externally visible distinction between "hook stopped" and
  "model completed".
- New phase-hook boundaries; multiple after-iteration hooks at the SDK option level (compose in
  one closure; the Engine `PhaseHooks` list already supports many).
- Provider settings beyond thinking and temperature (e.g. `top_p`, `max_tokens`, model switching),
  and per-message provider overrides (the patch is sticky per run).
- Message-content-based inputs to the provider policy (input is only the 1-based iteration number).
- Client-side temperature range clamping or validation beyond rejecting non-finite values.
- Reconfiguring hooks/policy/static settings after session creation.
- Interaction with the Exact system prompt or compaction system message; changes to compaction.
- slimbot adoption itself and cross-repository packaging.

## Further Notes

- **Terminology to add to `GLOSSARY.md` (without implementation detail):**
  - **Iteration** — one loop pass: a provider request plus the Tool batch its response calls for;
    numbered 1-based within a turn; a follow-up continuation adds iterations to the same turn.
    Distinct from a turn (one Prompt run) and from a Tool batch.
  - **After-iteration hook** — a host hook at the end of a tool-call iteration, before the next
    provider request; it may continue or stop the run, stage user messages, and adjust
    per-request provider settings. It is a narrowed view of a **Phase hook**: no arbitrary message
    rewrite.
  - **Provider policy** — a per-iteration callback that returns a **Provider settings patch**
    before each provider request; authoritative over hook and static layers.
  - **Provider settings patch** — partial per-request provider-owned settings; unset fields
    inherit lower layers; currently thinking and temperature.
- **Wording correction captured in design:** "after tool call" in the request means the
  `post_iteration` boundary (after the whole Tool batch), not `after_tool` (per result in
  completion order, which cannot control the loop).
- **Landing order:** (1) `ProviderConfig`/wire temperature + equivalence byte tests; (2) kernel
  `RunState` provider settings patch + effective config per request + Engine seam tests;
  (3) SDK curated Engine re-exports; (4) SDK options, policy adapter and after-iteration hook
  adapter with SDK integration tests; (5) glossary, ADR-0034, `docs/development.md`,
  `docs/index.md`.
- **Rationale recap:** append-only staging preserves ADR-0033 D2's single emission point;
  reusing `Abort` avoids touching the `StopReason` wire contract across SDK/FFI/GUI; a single
  unified provider policy avoids duplicate callbacks and ambiguous precedence; validating only
  finiteness keeps provider range ownership at the provider (ADR-0016).
- **Options lifetime:** the new options are session-creation-time and never persisted, like the
  host-owned system prompt; a resumed session supplies its options again.

## Implementation

- Integration branch: `integration/iteration-policy-hook` (tip
  `672897f88f71dbe52c7f03330ec8f0f98f57d3d9`).
- `b9d150f65a987e22c13e7930c783d21f8923c420` — ticket 01, static thinking and temperature loop
  options (`feat(sdk): add static thinking and temperature loop options`).
- `3b5e4d8e7ec5b5bbcd38b70cdbd213e9534d11b0` — ticket 02, kernel patch + Engine seam
  (`feat(agent): add layered provider settings patches and engine seam`).
- `0c0d94b787e74033cd91c495a123743c2525e6b5` — ticket 03, after-iteration hook
  (`feat(sdk): add after-iteration hook option and adapter`).
- `5499330122e0ab452fb5db6718da68c4916e195b` — ticket 04, provider policy
  (`feat(sdk): add per-iteration provider policy with layered precedence`).
- Documentation (ADR-0034, glossary, development/index) landed in
  `83031f849ecfde1afff939fc839ef2e04348406b`.
- Ticket resolution (`Status: resolved` for tickets 01–05) landed in
  `672897f88f71dbe52c7f03330ec8f0f98f57d3d9`
  (`docs(scratch): resolve iteration policy hook tickets`).
