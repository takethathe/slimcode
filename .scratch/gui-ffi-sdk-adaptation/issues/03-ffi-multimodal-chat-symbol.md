# 03: FFI multimodal chat symbol

**What to build:** A C/Node/Python host can send text, image and mixed-part user messages through a new additive C ABI symbol, `slimcode_session_chat(session, parts_json)`, mirroring the SDK's `AgentSession::chat`. `parts_json` is a JSON array in the SDK **Part** serde shape (text and image parts), so a host shares one decoder with message events and the JSONL log. No combined parts-plus-system call is added. The ABI version stays 1 and the header and symbol-set contract include the new symbol.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] The new symbol is exported, declared in the C header, and included in the ABI symbol-set contract; `slimcode_abi_version()` remains 1 and existing symbols are untouched.
- [x] `parts_json` accepts an array of Part objects in the SDK serde shape (`{"type":"text","text":"…"}` and `{"type":"image","data_url":"…"}`); text-only, image-only and mixed arrays are forwarded in order and reach the provider request in the same order.
- [x] Image `data_url` values pass through verbatim with no FFI-side mime/base64 validation or rewriting; an image-only array is accepted when the SDK accepts it.
- [x] Malformed JSON, a `NULL` or invalid-UTF-8 `parts_json`, an empty array and an all-empty-text array fail with `-1` plus a clear `last_error`; `NULL`/disposed handles and error clearing follow the existing conventions.
- [x] Return codes match the prompt family (`0` completed, `1` cancelled, `-1` error); a cancelled turn returns `1` with `last_error` empty; events, history and usage follow the plain text prompt contract.
- [x] No combined parts-plus-system entry point is introduced; the FFI stays a faithful mirror of the SDK.
- [x] The C header documents the symbol, the parts JSON shape and the error contract; tests cover the above and the symbol-set contract; formatting, clippy with warnings denied, and the FFI integration tests pass.
