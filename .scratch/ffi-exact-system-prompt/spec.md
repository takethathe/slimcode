# FFI host-owned Exact system prompt

Status: ready-for-agent

Source: `/improve-codebase-architecture` review of the last two SDK commits, followed by `/grill-with-docs` rounds on 2026-12-05. Terms: **Exact system prompt**, **Prompt**, **Session**, **Context**, **Engine** (`GLOSSARY.md`). Decision record: ADR-0023 (FFI C ABI and options JSON), amended in place.

## Problem Statement

A host embedding slimcode through the C ABI cannot own the whole system message. Every session it creates receives the coding-agent base prompt plus `## Environment`, `## Project context` and `## Skills` sections, even when the host is not a coding agent — a memory assistant or a bot host must accept instructions it did not author.

The Rust SDK already exposes this capability: `AgentSessionOptions` carries a host-owned base prompt and an exact flag, and `AgentSession` has a per-turn override. The FFI options JSON is a separate, deliberately narrow interface. Its field set is eight optional values, and unknown fields are hard errors, so a C host cannot express either capability without patching the ABI module. The host's only alternatives are to accept the wrong prompt or to fork the SDK.

The gap is also a documentation problem. Even after the fields exist, a host needs to know that an **Exact system prompt** is never stored in the **Session**, that a resumed session must be given the prompt again, and that turn-end compaction keeps its own fixed summarization system message.

## Solution

Add two optional fields to the FFI session-create options JSON — `system_prompt` and `system_prompt_exact` — mirroring the SDK names and semantics exactly. Translate them into `AgentSessionOptions` at session creation; no new ABI symbol, no version bump, no FFI-specific validation.

Document the fields, the exact-mode behavior, the resume requirement and the compaction scope in the C header's options JSON section. Amend ADR-0023 D4's field list in place. Leave the SDK, CLI, GUI, symbol set and turn-end component untouched.

The result: a C host can own the entire system message for every **Prompt** in a **Session**, with the same behavior a Rust host already gets.

## User Stories

1. As a C host developer, I want to supply my own system prompt at session creation, so that the agent follows my instructions instead of a coding-agent base prompt.
2. As a C host developer, I want to suppress Environment, project context and Skills sections, so that the provider sees exactly the message I authored.
3. As a C host developer, I want the field names to match the Rust SDK, so that documentation and examples transfer without translation.
4. As a C host developer, I want a typo in the options JSON to remain a hard error, so that a misspelled prompt field never silently falls back to the default.
5. As a C host developer, I want a wrong field type to be rejected at create, so that a number or object cannot be read as a prompt string.
6. As a C host developer, I want empty, long and CJK prompt strings to pass through unchanged, so that my own text is never normalized by the bridge.
7. As a C host developer, I want exact mode without a supplied prompt to send the SDK default base prompt alone, so that I can suppress injected sections without authoring new text.
8. As a C host developer, I want exact mode to stay off by default, so that existing hosts keep today's byte-for-byte system message.
9. As a C host developer, I want a custom base prompt without exact mode to keep the usual sections, so that I can extend rather than replace the code-agent context.
10. As a C host developer, I want the prompt to apply to every provider request in a turn, so that steering, follow-ups and tool rounds do not revert to the base prompt.
11. As a C host developer, I want the prompt to be rebuilt for each turn from my options, so that a long-running session stays consistent.
12. As a C host developer, I want the prompt not to be written into the session log, so that derived text is not duplicated and a resumed session stays portable.
13. As a C host developer resuming a session, I want to know that I must resend the prompt options, so that I do not assume the prompt was persisted.
14. As a C host developer, I want the header to say that exact mode governs agent-turn requests only, so that I do not expect the compaction summary to use my prompt.
15. As a C host developer, I want no new ABI symbol, so that my existing header, linker setup and symbol checks keep working.
16. As a C host developer, I want no ABI version bump, so that my compatibility check does not reject a purely additive options change.
17. As a C host developer, I want no new error codes, so that create failures keep the same NULL / last-error contract.
18. As an end user of a hosted agent, I want the host's instructions to reach the model unchanged, so that the assistant behaves as the product promises.
19. As an end user, I want no injected coding-agent sections in a host-owned session, so that the assistant does not follow irrelevant project instructions.
20. As an end user resuming a conversation, I want the same host instructions to apply again, so that the assistant's persona does not change after reload.
21. As a maintainer, I want the FFI options module to be the single translation point, so that the contract is not duplicated across ABI entry points.
22. As a maintainer, I want the options field list recorded in ADR-0023 D4, so that future reviews read the current contract in one place.
23. As a maintainer, I want no new ADR for this additive change, so that the decision record stays proportional to the risk.
24. As a maintainer, I want the CLI, SDK and GUI untouched, so that the review surface stays inside the FFI crate.
25. As a reviewer, I want the C header to describe semantics, not just field names, so that a host developer can use the feature without reading Rust source.
26. As a test author, I want the options JSON contract tested at session create, so that acceptance and rejection behavior is pinned without private accessors.
27. As a test author, I want the wire shape asserted through the captured provider request, so that the test sees what the model sees.
28. As a test author, I want the default path still asserted byte-for-byte, so that this additive change cannot alter existing hosts.
29. As a test author, I want empty, long and CJK values asserted at the provider boundary, so that pass-through is proven rather than assumed.
30. As a test author, I want no source-scanning or private-field assertions, so that tests keep describing external behavior.
31. As a future host developer, I want a per-turn override considered separately, so that this slice does not freeze a symbol set around a capability no current C host uses.

## Implementation Decisions

**Two fields on the FFI options JSON.** The options object gains `system_prompt` (`Option<String>`) and `system_prompt_exact` (`Option<bool>`), named exactly as in the SDK. The existing `deny_unknown_fields` behavior is retained: an unknown or misspelled key remains a create-time error. Missing fields keep SDK defaults.

**One translation point.** The options module maps the two values into `AgentSessionOptions` when `slimcode_session_create` builds a session. No other ABI entry point translates them. The SDK builders are used rather than writing the fields directly where a builder exists.

**Semantics are inherited, not reinvented.** FFI performs no content validation and adds no new error message. Empty strings, long strings and CJK text pass through verbatim. Exact mode suppresses Environment, project context and Skills sections; without exact mode, a supplied base prompt is followed by those sections. Exact mode with no supplied prompt sends the default base prompt alone.

**No per-turn symbol.** The SDK's per-turn system override stays reachable only from Rust. Adding an ABI symbol would expand the frozen symbol set and the C header for a capability no present C host requests.

**ABI stays stable.** The symbol set remains at sixteen entries. `abi_version`, the header guard and the existing symbol contract are unchanged. The change is additive JSON surface only.

**Header documentation.** The options JSON section of the C header documents both fields, exact-mode behavior, pass-through of values, the requirement to resend options on resume, and the fact that turn-end compaction keeps its own fixed summarization system message.

**ADR amendment.** ADR-0023 D4's option field list is updated from eight to ten fields. No new ADR is created: the change is additive, easy to reverse, and the existing D4 is where a reader expects the field contract.

**Glossary.** **Exact system prompt** was added to `GLOSSARY.md` during the design rounds and is reused in the header and ADR wording; no second term is introduced.

**Persistence unchanged.** The system message remains derived per turn and is never stored in a **Session** or its JSONL log. A resumed session uses the prompt supplied in the new create call.

**Public surfaces unchanged.** No SDK option, builder, event or method changes. No CLI flag or command changes. No GUI wire change. No Engine or turn-end module change.

## Testing Decisions

**Two existing seams, no new ones.**

1. **Session-create options JSON seam.** Call `slimcode_session_create` with JSON carrying each new field. Assert create succeeds for valid values, fails for an unknown key, and fails for a wrong type. Assert that omitting both fields still creates a session with unchanged behavior. This seam pins the contract without adding an options accessor to any module.
2. **Provider wire seam.** Use the existing local HTTP/SSE mock server to capture the request produced by a turn. Assert that, with exact mode, the first message is the supplied text verbatim and contains none of `## Environment`, `## Project context` or `## Skills`, and that the user prompt remains the last message. Add cases for exact mode with no supplied prompt, a custom base prompt without exact mode, and empty / long / CJK values.

**What makes a good test here.** Assert only what a host or the provider can observe: create success or failure, and the message list on the wire. Do not assert private fields, internal builder calls, source text or the existence of a module.

**Prior art.** The ABI contract suite already tests unknown-field rejection at session create. FFI integration tests already capture provider requests through the mock server and assert message contents. Both patterns are reused; no new harness is built.

**Regression guard.** The existing byte-for-byte default-system assertion and the ABI symbol-set check continue to run unchanged.

## Out of Scope

- Any new ABI symbol, including a per-turn system override symbol.
- Any ABI version bump or header guard change.
- Any SDK interface change: options fields, builders, methods, events or turn-end components.
- CLI flags, commands or `frozen_session_options` semantics.
- GUI host options and the Card generator's separate system prompt.
- Passing the host system message into turn-end compaction, or changing `SUMMARIZATION_SYSTEM_PROMPT`.
- FFI-specific validation, truncation, normalization or new error codes.
- Deepening the SDK's `SystemPrompt` interface; that is a separate architecture candidate.
- A new ADR or a rewrite of unrelated ADR decisions.
- Runtime changes to steering, follow-up, session logging or resume beyond documenting the resend requirement.

## Further Notes

**Landing order.** Add the two options fields and their translation first, then header docs, then tests, then the ADR-0023 D4 amendment. Each intermediate state should compile and keep the existing ABI contract test green.

**Gate.** Run formatting, lint and the full workspace test suite on a toolchain that supports the workspace edition. The reviewing session's default toolchain had no applicable `rustc` and its fallback was too old for `edition2024`; do not treat that as a code failure.

**Why two adapters matter.** The two-adapter condition is now satisfied in principle: a Rust host and a C host cross the same SDK interface. The seam is not being deepened in this slice; it is being proven usable from a second host.
