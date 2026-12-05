# 03: FFI options contract and unchanged default path

**What to build:** invalid options stay hard errors, hosts that omit the new fields keep today's byte-for-byte behavior, and edge-case prompt text passes through untouched. A resumed session still requires the host to resend its options.

**Parent:** 01: FFI host-owned Exact system prompt

**Blocked by:** 02: FFI host-owned Exact system prompt on the wire

**Status:** resolved

- [ ] An unknown key or a wrong field type in the options JSON is rejected at session create with the existing error contract.
- [ ] Omitting both fields leaves the default system message byte-for-byte unchanged, including Environment, project context and Skills sections.
- [ ] A custom base prompt without exact mode keeps those sections appended in the usual order.
- [ ] Exact mode with no supplied prompt sends the SDK default base prompt alone.
- [ ] Empty, long and CJK prompt strings are observed verbatim at the provider boundary in exact mode.
- [ ] The system message is not stored in the Session or its log; after resume, the host must resend the prompt options to get the same message again.
- [ ] The existing default-system byte-for-byte assertion continues to pass unchanged.

## Answer

Landed as `ce4a086 test(ffi): pin the system prompt options contract`, with the observable-only and shared-scaffolding review fixes (`d2c5cc0`, `5a43487`). Tests only — no production code.

- **Options seam** (`abi_contract.rs`): a misspelled `system_promt` is rejected with the key named; a wrong type for either field returns NULL + `last_error`, paired with a control object that creates successfully; omitting both fields still creates and runs a session.
- **Default path** (`system_prompt_contract.rs`): a session with both fields omitted and one with `system_prompt_exact: false` explicit produce byte-identical system messages, containing `## Environment`, `## Project context` (with the project marker) and `## Skills` (with the fixture skill) in that order, user prompt last.
- **Custom base prompt without exact mode** keeps the three sections after the host text.
- **Exact mode without a prompt** is proven the only way this seam allows: the exact-mode message is a byte-exact prefix of the default-path message and the remainder starts at `\n\n## Environment` (`ffi → only sdk` forbids recomputing the expected string with `ContextBuilder`; the SDK's own byte-for-byte test continues to run unchanged).
- **Empty / ~80 KB / CJK** prompts cross verbatim in exact mode.
- **Not persisted, resend on resume**: no log record has a system role or leaks the host text; a resumed session created without the options gets the default message again, and re-sending the options brings the exact message back.

Two honest limits, recorded rather than papered over: `serde_json` does not name the key for a type error, so that test asserts the field-attribution pair instead (the production error mapping is unchanged, as the spec requires); and the log assertion is a positive whitelist of record kinds plus the absence of any system message, not an exact record sequence.
