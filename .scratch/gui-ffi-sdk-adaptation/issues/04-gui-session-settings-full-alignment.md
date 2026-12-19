# 04: GUI session settings full alignment

**What to build:** A GUI user can configure the full current session surface in `gui.toml` and the settings modal: `system_prompt`, `system_prompt_exact`, a tri-state `thinking` control (default / on / off), optional `temperature`, and a nested `[run_config]` table with `parallel_tools`, `max_iterations` and `timeout_ms`. Field names mirror the FFI options JSON. Settings still persist only to `gui.toml`, apply on the next prompt through the existing rebuild-and-resume path, and never affect Card generation.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] `gui.toml` and the settings modal gain `system_prompt` (multi-line), `system_prompt_exact`, `thinking` (tri-state; "default" serializes as an absent field, "on" as `true`, "off" as `false`), `temperature` (optional number), and nested `[run_config]` with optional `parallel_tools`, `max_iterations` and `timeout_ms`.
- [x] Every new field is optional: absent stays absent and falls through to SDK defaults; the existing fields and file-permission behavior are unchanged; `config.toml` is never touched.
- [x] Settings load/save round-trips all new fields, including the tri-state `thinking` and the nested `run_config` table.
- [x] A settings change rebuilds the current session on the next prompt/compaction/new session, resuming by id when a persisted log exists; the new options (system prompt/exact, thinking, temperature, guardrails) reach the session and provider; invalid values surface through the existing session-creation error path.
- [x] Card generation keeps its separate provider configuration and fixed thinking-off setting and ignores the new session settings.
- [x] GUI Rust tests cover the settings round-trip and controller rebuild/provider wiring; frontend DOM tests cover the settings modal edits; a devshot confirms the modal rendering; GUI gates pass.
