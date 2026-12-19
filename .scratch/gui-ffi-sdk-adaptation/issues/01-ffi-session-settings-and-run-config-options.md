# 01: FFI session settings and guardrail options

**What to build:** A C/Node/Python host can configure session-level static provider settings and loop guardrails through the session-create options JSON: top-level `thinking` and `temperature`, plus a nested `run_config` object carrying `parallel_tools`, `max_iterations` and `timeout_ms`. Omitted fields keep SDK defaults, unknown keys are rejected at both levels, and the values reach the provider and the guardrails exactly as the SDK options do. The C header and options contract tests describe the extended contract.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] The options JSON accepts optional top-level `thinking` (boolean), `temperature` (number), and optional nested `run_config` with `parallel_tools` (boolean), `max_iterations` (non-negative integer) and `timeout_ms` (non-negative integer milliseconds).
- [x] An unknown or misspelled key inside `run_config` is rejected at create time with `NULL` plus `last_error`, just like an unknown top-level key; wrong types are rejected the same way.
- [x] Omitting the new fields creates a session whose default behavior and provider requests are byte-for-byte unchanged from before (existing options contract tests and goldens stay green).
- [x] The new options are translated at the single options-to-`AgentSessionOptions` point; `timeout_ms` becomes a `Duration` in milliseconds; the options remain creation-time only and are never persisted.
- [x] `thinking` and `temperature` reach the loop iteration provider requests; `max_iterations` stops the run under control with the SDK's guardrail stop reason; `timeout_ms` maps to the run timeout; `parallel_tools` toggles concurrent tool dispatch observably.
- [x] Boundary values such as `max_iterations: 0` and `timeout_ms: 0` pass through unchanged with no FFI-side validation.
- [x] The C header documents the new fields and nested shape; FFI contract tests cover rejection, defaults, boundary values and on-the-wire provider behavior.
- [x] Formatting, clippy with warnings denied, and the FFI integration tests pass.
