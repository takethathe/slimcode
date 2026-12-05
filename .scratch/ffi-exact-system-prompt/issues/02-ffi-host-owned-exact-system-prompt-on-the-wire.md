# 02: FFI host-owned Exact system prompt on the wire

**What to build:** a C host can author the whole system message, and every provider request in a turn sees it verbatim with no injected Environment, project context or Skills sections. This is the tracer bullet that proves the seam is usable from a second host.

**Parent:** 01: FFI host-owned Exact system prompt

**Blocked by:** None (can start immediately).

**Status:** resolved

- [ ] The session-create options JSON accepts `system_prompt` (string) and `system_prompt_exact` (bool), translated at one point into session options with SDK semantics.
- [ ] With exact mode and a supplied prompt, the first message on the provider request is the supplied text byte-for-byte.
- [ ] The exact system message contains none of `## Environment`, `## Project context` or `## Skills`, and the user prompt remains the last message.
- [ ] Every provider request in one turn carries the same system message, including follow-up tool rounds and queued user input.
- [ ] The capability is observable through the existing provider-boundary harness; no new seam, accessor or ABI symbol is introduced.
- [ ] The existing ABI symbol-set check stays green; ABI version and header guard are unchanged.

## Answer

Landed as `a6ceb7b feat(ffi): accept host system prompt options`, with the steered-turn case added by the review fix `e22550a`.

`FfiOptions` now carries `system_prompt: Option<String>` and `system_prompt_exact: Option<bool>`, named exactly as in the SDK, with `deny_unknown_fields` retained; `into_agent_options` is still the single translation point and now routes every field through the SDK builders that exist (`with_system_prompt` / `with_system_exact` included), so absent fields keep the SDK defaults. Exact mode is the SDK's own behavior, not reimplemented: `if !system_prompt_exact` gates the Environment / project context / Skills sections.

Wire proof, through the existing mock SSE endpoint only:

- `exact_mode_sends_only_the_exact_system_prompt` — first message is the supplied text byte-for-byte, none of `## Environment` / `## Project context` / `## Skills`, user prompt last.
- `every_request_of_a_turn_carries_the_same_system_message` — both requests of a tool round carry it.
- `a_steered_turn_carries_the_same_system_message_on_every_request` — `Reply::SseGated` + `common::steer` mid-turn; every captured request carries the identical message and the steered text enters history as a user message.

Symbol set, `ABI_VERSION` and the header guard are untouched (`src/abi/` has zero diff for this ticket).
