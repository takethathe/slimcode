# 02: FFI per-turn exact system override symbol

**What to build:** A C/Node/Python host can run one prompt with a per-turn exact system prompt override through a new additive C ABI symbol, `slimcode_session_prompt_with_system(session, text, system)`, mirroring the SDK's `AgentSession::prompt_with_system` in name, semantics and return codes. The ABI version stays 1, existing symbols are untouched, and the C header and symbol-set contract include the new symbol.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] The new symbol is exported, declared in the C header, and included in the ABI symbol-set contract; `slimcode_abi_version()` remains 1 and no existing symbol signature changes.
- [x] On an exact-mode session, the override reaches the provider's system message for that turn's requests, the override is never stored in session history or the JSONL log, and the next `prompt` returns to the session's base system prompt.
- [x] A session not in exact mode is rejected with `-1` and the SDK's own error message in `last_error` (no FFI-side reimplementation or softening of the rule).
- [x] A `NULL` `system` argument is rejected with `-1` and a clear `last_error`; an empty string is accepted as a valid exact system prompt; empty, long and CJK text pass through verbatim.
- [x] Return codes match the prompt family (`0` completed, `1` cancelled, `-1` error); `NULL`/disposed handles, `NULL`/invalid-UTF-8 text and error-message clearing on entry follow the existing conventions.
- [x] Events, history and usage for the turn follow the same contract as the plain text prompt.
- [x] Tests cover the exact one-turn scope, the non-exact rejection, the NULL and empty-string cases, and the symbol-set contract; formatting, clippy with warnings denied, and the FFI integration tests pass.
