# SDK after-turn hook and configurable run guardrails

The SDK's `AgentSession` could not host turn-level wrap-up or set loop guardrails: it assembles its
own hook bundle internally and hardcoded `RunConfig::default()` at the turn boundary, while the
kernel already has an `after_turn` phase and per-run `max_iterations` / `timeout` fields. This ADR
records the two creation-time options added to the session seam. Source spec:
`.scratch/sdk-host-turn-control/spec.md` (tickets 01–03). Terms: **After-turn hook**, **Guardrail**,
**AgentSession**, **Engine** (`GLOSSARY.md`). With neither option set, every turn stays
byte-identical; FFI, CLI and GUI surfaces are untouched.

## Decisions

### D1 — One read-only SDK callback rides the kernel's existing `after_turn` phase

`AgentSessionOptions::with_after_turn` registers one callback fixed at session creation. It runs
once per turn on Completed, Cancelled, Abort, MaxIterations and Timeout, at the kernel run-end
boundary before the terminal `Stop` event — therefore before the SDK's `TurnFinished`, compaction
and log closure. It never runs on the provider-error path: an `Err` from any earlier phase returns
before `after_turn`. The callback receives `AfterTurnCtx` with the final `StopReason`, the completed
iteration count and a read-only history snapshot; there is no mutable message access, because the
session rebuilds its history from kernel-emitted `Message` events and discards the kernel-returned
vector, so a rewrite would silently not land (the same one-emission point behind ADR-0034 D1).
Returning `Err` propagates through the adapter's `?`: the turn fails, no `TurnFinished` is emitted,
no compaction runs. No new `StopReason`, `SdkEvent` or phase is introduced. Hosts needing
compaction-aware work keep using `with_turn_end`.

### D2 — Keep the kernel re-export; add a separate SDK callback type

The SDK re-exports the kernel `AfterTurn` / `AfterTurnHook` for Engine hosts (`sdk/src/lib.rs:67`).
That type is `FnMut`, borrow-bound and neither `Send` nor `Sync`, so it cannot be stored on
`AgentSession`, which moves an `Arc<Self>` to a dedicated kernel thread in `prompt_async`. Removing
or renaming the re-export would break the curated Engine seam. The new `AfterTurnCallback` is
therefore `Fn + Send + Sync + 'static` and an adapter wraps it into the re-exported
`AfterTurn<'static>` the Engine already consumes. This mirrors `AfterIterationHook` versus the
kernel's `GateHook` / `PostIteration` (ADR-0034 D2).

### D3 — Guardrails are per-run runtime config, passed through unchanged

`with_run_config(RunConfig)` exposes `parallel_tools`, `max_iterations` and `timeout` together,
matching the Engine seam; the hardcoded `RunConfig::default()` is replaced by the session's stored
value. Defaults stay uncapped. Boundary values pass through with no SDK validation:
`max_iterations: Some(0)` stops before the first provider request, `timeout: Some(Duration::ZERO)`
stops at the first boundary. Provider settings never enter `RunConfig` (ADR-0016).

### D4 — Both options are creation-time and not persisted

Like `with_after_iteration`, `with_provider_policy`, `with_thinking` and `with_temperature`, the
hook and config are supplied at `create_agent_session` and absent from the JSONL session log. A
host resuming a session supplies them again, keeping the resumed run's loop policy explicit rather
than silently inherited.
