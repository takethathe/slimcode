# 01: FFI host-owned Exact system prompt

**What to build:** extend the FFI session-create options JSON with `system_prompt` and `system_prompt_exact`, mirror the SDK semantics exactly, document the fields in the C header, amend ADR-0023 D4, and test at the two existing seams. No new ABI symbol, no version bump, no SDK / CLI / GUI change.

**Blocked by:** None

**Status:** resolved

- [ ] The options object accepts optional `system_prompt` (string) and `system_prompt_exact` (bool); `deny_unknown_fields` still rejects unknown keys and wrong types.
- [ ] Session create translates both fields into `AgentSessionOptions` at one translation point; missing fields keep SDK defaults.
- [ ] No FFI-specific validation: empty, long and CJK prompt strings pass through verbatim.
- [ ] Exact mode suppresses Environment, project context and Skills sections; exact mode without a supplied prompt sends the default base prompt alone.
- [ ] The system message applies to every provider request in the turn and is never stored in the Session or its log; the header states that resume requires resending the options.
- [ ] The header states that turn-end compaction keeps its own fixed summarization system message.
- [ ] The C header options section documents both fields and the semantics above; ADR-0023 D4's field list is amended in place; no new ADR.
- [ ] Contract tests at session create cover valid fields, unknown field rejection and wrong-type rejection.
- [ ] Provider-boundary tests through the local HTTP/SSE mock server assert the verbatim system message, absence of the three injected sections, the user prompt at the end, and empty / long / CJK cases.
- [ ] The default-system byte-for-byte assertion and the ABI symbol-set check remain green and unchanged.
- [ ] Formatting, lint and full workspace tests pass on a toolchain that supports the workspace edition.

## Comments

- 2026-12-05: spec written from `/grill-with-docs` rounds; all design decisions were settled with the user and the two test seams were explicitly confirmed. `GLOSSARY.md` already carries **Exact system prompt**; no implementation work was done before this ticket.

## Answer

Implemented on the integration branch `ffi-exact-system-prompt` (9 commits on top of `93adf82`, none pushed):

- `a6ceb7b feat(ffi): accept host system prompt options` — ticket 02.
- `ce4a086 test(ffi): pin the system prompt options contract` — ticket 03.
- `56f47f0 docs(ffi): document the host system prompt options` — ticket 04.
- `fa1f3fe` / `d2c5cc0` / `e22550a` / `5a43487` / `1d56fb3` — code-review fixes (glossary naming, shared test scaffolding, the steered-turn case, observable-only assertions, `docs/development.md` + `docs/index.md` sync).

Where it landed: the two fields and their single translation point in `crates/ffi/src/options.rs`; the wire proofs and contract tests in `crates/ffi/tests/exact_system_prompt.rs` and `system_prompt_contract.rs` (registered in `tests/integration.rs`); the contract prose in `crates/ffi/include/slimcode.h` and ADR-0023 D4 (amended in place, no new ADR). No SDK option, builder, method or event changed, no CLI flag, no GUI wire change; the ABI symbol set stays at 16, `ABI_VERSION` stays 1, the header guard is untouched. Gate: `cargo fmt --all` clean, clippy `--all-targets --all-features -D warnings` with 0 error / 0 warning entries, `cargo test --workspace` 993 passed / 0 failed / 2 pre-existing ignored, `cargo test -p slimcode-ffi` 63 passed.

Three recorded deviations, all deliberate:

1. **A wrong field type cannot name the offending key.** `serde_json`'s invalid-type error carries only the value and position; only the unknown-field error names a key. The spec forbids new FFI error messages, so the test pins the observable pairing instead: NULL + `last_error`, plus a control object with that key removed that creates successfully.
2. **"Exact mode without a supplied prompt sends the default base prompt alone" needed an indirect proof.** `ffi → only sdk` (asserted by the architecture test) forbids dev-depending on `slimcode-app`, so the expected default string cannot be recomputed at this seam. The test asserts that the exact-mode message is a byte-exact prefix of the default-path message and that the remainder begins at `\n\n## Environment` — verified to bite by mutating the translation.
3. **One file outside the FFI crate changed:** the test name in `crates/sdk/tests/exact_system_prompt.rs` carried a glossary `_Avoid_:` synonym, so the review's naming fix renamed the `fn` in place (pure rename, no assertion or behaviour change). The spec's "leave the SDK untouched" was read as interface-level; drop that one hunk if the stricter reading is wanted.
