# Host-owned turn wrap-up and loop guardrails at the SDK session seam

Status: resolved

Source conversation: `/grill-with-docs` design rounds (2026-12-19). Terms: **After-turn hook**,
**Guardrail**, **AgentSession**, **SDK**, **Engine**, **Phase hook**, **StopReason**, **SdkEvent**
(`GLOSSARY.md`). Decision record: ADR-0036. Respects ADR-0016, ADR-0021, ADR-0023, ADR-0031,
ADR-0033, ADR-0034, ADR-0035.

## Problem Statement

The SDK's `AgentSession` is the whole-product embed hosts use for a full turn (persistence,
steering, follow-up, compaction, event bus). Two loop controls exist in the kernel but are
unreachable from that seam:

- `after_turn` is the kernel phase that always runs at run end (Completed / Cancelled / Abort),
  before the terminal `Stop` event. `AgentSession` builds its own `Preset::Custom` bundle internally
  (`sdk/src/lib.rs:1093`) and exposes no option to register an `after_turn` hook. The kernel type
  `AfterTurnHook<'a> = Box<dyn FnMut(&RunSpec, &mut RunState, &StopReason) -> Result<(), String> + 'a>`
  is `FnMut`, borrow-bound and neither `Send` nor `Sync`, so it cannot be stored on
  `AgentSession`, which must stay `Send + Sync + 'static` (`prompt_async` moves an `Arc<Self>` to a
  dedicated kernel thread).
- `RunConfig` carries the loop guardrails (`parallel_tools`, `max_iterations`, `timeout`), but the
  SDK hardcodes `RunConfig::default()` at the turn boundary (`sdk/src/lib.rs:1062`). A host cannot
  set an iteration cap or a timeout through `AgentSessionOptions`.

Engine hosts can already build their own `PhaseHooks` with `AfterTurn` hooks and pass a `RunConfig`
directly; this feature is about the session seam only, without changing the Engine contract.

## Solution

Add two creation-time options to `AgentSessionOptions`:

1. `with_after_turn(Arc<AfterTurnCallback>)` — one SDK-owned callback, fixed at session creation and
   not persisted. `AfterTurnCallback = dyn Fn(&AfterTurnCtx) -> Result<(), String> + Send + Sync`.
   `AfterTurnCtx` is read-only: the final `StopReason`, the completed iteration count, and a snapshot
   of the final history. There is no mutable message access and no history rewrite — the SDK
   rebuilds session state from kernel-emitted `Message` events and discards the kernel-returned
   history, so a hook-level mutation would silently not land in the session (the same one-emission
   point that shapes ADR-0034 D1). An adapter wraps the callback into the kernel's re-exported
   `AfterTurn<'static>` and appends it to the code preset's `after_turn` phase. The re-exported
   `AfterTurn` / `AfterTurnHook` types stay untouched; the Engine still consumes the same type.
2. `with_run_config(RunConfig)` — the whole runtime config, fixed at session creation and not
   persisted; stored on `AgentSession` and substituted for the hardcoded default at turn assembly.
   Defaults stay `parallel_tools: true`, `max_iterations: None`, `timeout: None`.

No new `StopReason`, `SdkEvent`, phase, FFI symbol/wire value, CLI spelling or GUI event. The
`turn_end` component and SDK `close_turn` keep their existing semantics and ordering: the hook
runs at the kernel `after_turn` boundary (before `Stop`, before SDK compaction and log closure);
hosts wanting compaction-aware work keep using `with_turn_end`.

## Decisions

### D1 — One read-only SDK callback, adapted into the existing kernel phase

`AfterTurnCtx` exposes the stop reason, completed iteration count and a read-only history snapshot.
The callback runs once per turn on Completed, Cancelled, MaxIterations, Timeout and Abort, never on
the provider-error path (the kernel runs `after_turn` only after reaching run-end, and an `Err`
propagated out of any earlier phase skips it). Returning `Err` from the SDK callback propagates
through the adapter into the kernel's `?`, making the whole turn fail: no `Stop` event, `prompt`
returns `Err`, the log closes on an error boundary. No new event or reason variant is added.

### D2 — Keep the kernel type re-export; add an SDK-owned callback type

The SDK re-exports the kernel `AfterTurn` / `AfterTurnHook` as part of its curated Engine seam
(`sdk/src/lib.rs:67`). Removing or renaming that re-export would be a breaking change and is not
done. The new SDK callback is a separate `Fn + Send + Sync` type so `AgentSession` stays movable
across threads. The adapter's output is the re-exported `AfterTurn<'static>`, so the Engine reuses
the same hook type it always has. This is the same shape as `AfterIterationHook` versus the kernel
`PostIteration` / `GateHook`.

### D3 — Guardrails are per-run runtime config, passed through unchanged

`with_run_config` exposes all three `RunConfig` fields at once, matching the Engine seam. Defaults
are unchanged so an unset option is byte-identical. Boundary values pass through with no SDK
validation: `max_iterations: Some(0)` stops before the first provider request with
`StopReason::MaxIterations`, `timeout: Some(Duration::ZERO)` stops at the first boundary with
`StopReason::Timeout`. Provider settings never enter `RunConfig` (ADR-0016).

### D4 — Creation-time, not persisted

Both options are fixed at `create_agent_session`, like `with_after_iteration`, `with_provider_policy`,
`with_thinking` and `with_temperature`. They are not written to the JSONL session log; a host
resuming a session supplies them again.

## Unchanged surfaces (explicit no-s)

- FFI options / symbols / `abi_version` / C header: unchanged.
- CLI flags and commands, GUI wire events and Card generator: unchanged.
- `StopReason`, `SdkEvent`, `AgentEvent`, `PhaseHooks`, `RunConfig` definitions: unchanged.
- `code_phase_hooks` and `bot_phase_hooks`: unchanged.
- With neither option set, turns are byte-identical to the current behavior.

## Acceptance criteria

- [ ] `AgentSessionOptions::with_after_turn` accepts a single `Arc<AfterTurnCallback>`; session stays `Send + Sync`.
- [ ] `AfterTurnCtx` is read-only (stop reason, iterations, messages); no history rewrite entry point.
- [ ] Hook runs exactly once per turn on Completed / Cancelled / MaxIterations / Timeout / Abort, before `TurnFinished`, not on provider error.
- [ ] Hook `Err` fails the turn: `prompt` returns `Err`, no `TurnFinished`, no compaction.
- [ ] `AgentSessionOptions::with_run_config` stores the config; the hardcoded `RunConfig::default()` is gone from the turn path.
- [ ] `max_iterations` cap and zero-boundary values behave as the kernel defines; hook sees the resulting stop reason.
- [ ] Defaults and no-option path keep the equivalence baseline green.
- [ ] Re-exported `AfterTurn` / `AfterTurnHook` unchanged; Engine seam tests still pass.
- [ ] `cargo fmt --all`, clippy JSON zero warnings/errors, `cargo test` green.

## Tickets

- `issues/01-sdk-after-turn-hook.md`
- `issues/02-sdk-run-config-option.md`
- `issues/03-docs-adr-glossary-and-gate.md`
