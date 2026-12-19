# Per-iteration provider settings and a narrow after-iteration hook

A host embedding slimcode through the SDK or the Engine could not steer provider settings from one
Iteration to the next. `ProviderConfig` was read once for a whole run: thinking stayed fixed and
temperature did not exist at the provider seam. The SDK also exposed no hook at the end of a
tool-call Iteration, even though the Engine kernel already has a `post_iteration` boundary. A host
could neither decide whether the run should continue after a tool batch nor add a corrective user
message for the next provider request. Mutating the message list from an outside seam would bypass
the single emission point that keeps `session.messages`, the JSONL Session log and `SdkEvent::Message`
in agreement (ADR-0033 D2).

This ADR records the shape added over the existing eight-phase pipeline. Source spec:
`.scratch/iteration-policy-hook/spec.md` (tickets 01–05). Terms: **Iteration**, **After-iteration
hook**, **Provider policy**, **Provider settings patch** (`GLOSSARY.md`). With no new option set,
requests and every public observable surface stay byte-identical to the previous behavior.

## Decisions

### D1 — The SDK after-iteration hook is a narrow append-only hook at `post_iteration`

The SDK exposes one optional `with_after_iteration` callback, fixed at session creation. It runs at
the kernel's existing `post_iteration` boundary: after a tool batch has been applied to Message
history and before the next provider request, including when every tool in the batch was skipped by
`pre_tool`. It does **not** run at the would-stop final-answer boundary (`before_stop`), after
cancellation, after a `pre_tool` abort, or on a provider error. No ninth phase is introduced.

`AfterIterationCtx` is deliberately narrow: it gives the 1-based Iteration just finished and a
read-only view of the full history (including the batch's results), lets the host stage user
messages in call order through the kernel's staged-message path, and lets it set/reset thinking and
temperature. There is no supported SDK operation to rewrite, truncate, insert into or delete from
existing history, and no direct mutable message vector. Staged appends are flushed by the kernel
after the phase, so they take the same route as a naturally produced user message into history,
`AgentEvent::Message`, `session.messages`, the Session log, `SdkEvent::Message`, resume replay and
the next provider request. This preserves ADR-0033 D2's one-emission-point rule.

"After tool call" in this design always means `post_iteration` — after the whole Tool batch — never
`after_tool` (per result in completion order, a boundary that cannot control the loop). A host that
needs several behaviors composes them inside the one SDK closure; Engine `PhaseHooks` still support
several hooks per phase in registration order.

### D2 — Stop reuses the existing `Abort` path and stays `Completed`

`IterationAction::Continue` lets the next iteration run. `IterationAction::Stop` maps to the core
`HookAction::Abort` path: the phase's staged user messages are flushed first (never dropped), the
abort reason is recorded in run extensions, `after_turn` still runs, and the externally visible
`StopReason` is `Completed`. A hook returning `Err` instead takes the provider-error path — no
`after_turn`, no `Stop`, `prompt` returns `Err`, the log closes on an error boundary, and no
message or setting change accumulated by that hook is applied.

No new `StopReason`, `SdkEvent`, event shape, FFI wire value, CLI spelling or GUI event is added.
"Hook stopped" is deliberately not distinguishable from "the model completed" to a consumer; a host
that needs a record of why keeps it in its own closure state.

### D3 — One unified provider policy; transient patch cleared per request

Provider settings use one partial **Provider settings patch** (`thinking: Option<bool>`,
`temperature: Option<f32>`; `None` means "no opinion"). Lowest to highest, the layers are:

1. the base configuration — `RunSpec::provider_config`, immutable for the run;
2. the after-iteration hook's sticky `RunState` overlay — set/reset by any phase hook, persisting
   across iterations until changed or reset;
3. the provider policy's transient per-request patch — installed in `pre_chat` for the upcoming
   request and cleared by the kernel at the top of every loop pass before `pre_chat` runs.

The kernel computes the effective `ProviderConfig` immediately before each provider call. Fields a
policy states win for that request; fields it leaves unset fall back to the hook overlay and then
the static/base layer. Because the request patch is cleared per pass, a policy decision never leaks
into a later request where that field is unset. The policy sees the upcoming 1-based Iteration on
every provider request: the first request of a turn, every tool continuation, and every iteration
added by a follow-up. Static `with_thinking` / `with_temperature` defaults apply only to loop
iteration requests; turn-end compaction keeps its own fixed provider configuration. With both
overlays empty the base configuration reference is passed through unchanged, keeping the
equivalence baseline byte-for-byte stable.

A single policy callback is preferred over one callback per field or per layer: it avoids duplicate
invocations and makes precedence unambiguous. Hooks own sticky decisions that survive iterations;
the policy owns authoritative one-request decisions.

### D4 — Only finiteness is validated; valid ranges remain provider-owned

Temperature is a **provider-owned concern** (ADR-0016): it crosses the `Provider::chat` seam and its
allowed range can differ per endpoint. slimcode rejects only non-finite values (NaN, `±inf`), which
could never become a valid JSON number, at five boundaries: `create_agent_session` for a static
`with_temperature`, `AfterIterationCtx::set_temperature`, the provider-policy adapter before it
installs a patch, `RunState::set_temperature` on the Engine side, and the kernel's backstop
immediately before every provider call (so even a raw Engine host installing a transient patch
cannot send an invalid float on the wire). All five share one finite-check helper and the same
error text. No clamp or client-side range constant is added; the provider decides what finite
values are legal.

### D5 — `slimcode-sdk` re-exports a curated Engine construction/hook surface

Engine hosts already have the whole capability through `Engine` / `Preset::Custom` / `PhaseHooks`,
`RunSpec`, `RunState` and the `post_iteration` hooks with mutable state and staged user messages.
Requiring such a host to add a second direct dependency on `slimcode-app` would duplicate the SDK's
wrapping layer and pin it to the implementation crate's public surface. `slimcode-sdk` therefore
re-exports a curated set of these Engine construction and hook types plus `ProviderSettingsPatch`,
so a bot-style host can depend on `slimcode-sdk` alone. `slimcode-app` remains the implementation
home; the re-export is a narrow list, not a blanket `pub use` of internals.

## Relationship to earlier ADRs

- **ADR-0016** — temperature joins `ProviderConfig` as a provider-owned setting; the config seam,
  stateless provider and byte-determinism contract are unchanged. D4 here only adds finiteness
  checks, not a range policy.
- **ADR-0021** — the SDK remains the session-centric embed; the new builder options are
  creation-time session configuration and are not persisted, like the host-owned system prompt. A
  resumed session receives them again from the host. No new SDK object or second turn loop appears.
- **ADR-0023** — the FFI options JSON, symbols, ABI version and event wire are untouched. New SDK
  options are host-side Rust configuration only.
- **ADR-0031** — the work rides the public Engine seam and the existing eight-phase pipeline; the
  loop skeleton, operands, presets and async facade stay as decided. D2 here extends the mutable
  `RunState` with provider patches and per-request patch methods; the immutable `RunSpec` stays the
  base configuration.
- **ADR-0033** — `before_stop`, staged user messages and the single emission point are left intact.
  The SDK's `Preset::Custom` bundle gains a `pre_chat` policy adapter and a `post_iteration` hook
  adapter, but steering/follow-up ordering and semantics are unchanged. This ADR deliberately puts
  the new hook at `post_iteration`, not `before_stop`.

**Revised:** ADR-0016's `ProviderConfig` field list gains thinking and temperature (classification
unchanged); ADR-0031's `RunState` seam gains provider overlays; ADR-0033 D6's SDK custom bundle gains
two adapters. **Left untouched:** ADR-0016's provider-owned boundary and byte determinism,
ADR-0021's session lifecycle, ADR-0023's C ABI, ADR-0031's phase set and loop skeleton, and
ADR-0033's staged-message path and would-stop rules.

## Considered options

- **Arbitrary SDK-level history rewriting** — rejected: it would bypass the message sink and make
  the model, the session object and the log disagree (ADR-0033 D2).
- **A new `StopReason` / `SdkEvent` "hook stopped"** — rejected: it would ripple through SDK, FFI and
  GUI contracts for a distinction the host can keep locally.
- **Separate hooks for thinking, temperature and continuation** — rejected: ambiguous precedence and
  repeated callback evaluation; one policy plus one after-iteration hook keeps one decision order.
- **Client-side temperature range clamp** — rejected: the valid range is provider-owned (ADR-0016).
- **A direct `slimcode-app` dependency for Engine hosts** — rejected: the SDK already wraps it and
  can expose a curated seam (D5).

## Consequences

- Default sessions need no new options and remain externally unchanged, including request bytes,
  event order, `StopReason` and all frontend/ABI contracts.
- Hosts can express per-Iteration provider behavior and react to tool batches without forking the
  loop or bypassing the message sink.
- Compaction requests are unaffected by loop-only static settings and per-request overlays.
- Non-finite temperatures fail loudly at the boundaries in D4; other invalid values are the
  provider's to diagnose.
