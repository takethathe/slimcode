# GUI and FFI catch up to the SDK session surface

> **Revised by [ADR-0039](./0039-unified-sdk-events-and-single-frontend-dependency.md):** the FFI
> and GUI wire event vocabularies grow additively with the lifecycle variants merged into
> `SdkEvent`; the callback-hook and async-facade exclusions stay unchanged.

After the FFI exact-system-prompt slice, the SDK gained a per-turn exact system override
(`prompt_with_system`), static `thinking` / `temperature` options, per-iteration hooks and
`provider_policy`, multimodal `Part` values with the `chat` entry, an `after_turn` hook and
`run_config`. GUI and FFI remained on the older surface: the FFI options JSON had only the two
system-prompt fields and text-only `prompt`, while the GUI settings had only model / base URL /
cache / API key and its transcript, composer and wire were text-only. This ADR records how both
host faces are brought up to date without changing the SDK or any wire event. Source spec:
`.scratch/` grilling round (2026-12-19). Terms: **Exact system prompt**, **Part**, **Image part**,
**Guardrail**, **FFI 模块**, **Tauri 宿主**, **gui.toml** (`GLOSSARY.md`). Respects ADR-0023,
ADR-0024, ADR-0034, ADR-0035 and ADR-0036.

## Decisions

### D1 — FFI mirrors the SDK input surface with two additive symbols

`slimcode_session_prompt_with_system(session, text, system)` and
`slimcode_session_chat(session, parts_json)` mirror `AgentSession::prompt_with_system` and
`AgentSession::chat` in name, semantics and return codes (`0` completed / `1` cancelled / `-1`
error plus `last_error`). `parts_json` is a JSON array in `slimcode-ai`'s `Part` serde shape
(`{"type":"text","text":"…"}` / `{"type":"image","data_url":"…"}`), so a host shares one decoder
with the message events and the JSONL log. The `system` argument follows the existing C-string
conventions: `NULL` is an error, an empty string is a valid exact prompt, and non-exact sessions
get the SDK's own rejection. No combined parts-plus-system call is added: the FFI stays a faithful
mirror of the SDK, which has no such entry. Both symbols are additive; ABI version stays 1 and the
existing `prompt` symbol is untouched.

### D2 — FFI options JSON gains static settings and a nested `run_config`

Top-level `thinking` (bool) and `temperature` (number) mirror `with_thinking` /
`with_temperature`; a nested `run_config` object carries optional `parallel_tools`,
`max_iterations` and `timeout_ms` (milliseconds, converted to `Duration::from_millis`). Unknown
keys are rejected at both levels, absent fields keep SDK defaults, creation-time only and never
persisted, exactly like the SDK options. Boundary values (for example `max_iterations: 0`,
`timeout_ms: 0`) pass through unchanged; the SDK validates non-finite temperature and the provider
owns the valid range. Timeout is milliseconds because the C ABI has no duration type and integer
milliseconds are the least surprising cross-language encoding.

### D3 — Callback hooks and the async facade stay SDK-only

FFI does not gain a callback ABI: `after_iteration`, `provider_policy` and `after_turn` remain
unreachable from C, consistent with ADR-0023 D2's queue-delivery decision. The GUI neither
installs these hooks internally nor switches from its worker thread plus `subscribe` to
`prompt_async` / `event_stream`: no GUI feature needs them, and the current path already carries
single-flight and ordered event semantics. Both exclusions are documented as intentional in
the C header, `docs/development.md` and the glossary entries, so a future reader does not read
the gap as an omission.

### D4 — GUI settings mirror the FFI field names

`gui.toml` and the settings modal add `system_prompt`, `system_prompt_exact`, `thinking`
(tri-state in the UI: default / on / off, where default leaves the field absent), `temperature`,
and a nested `[run_config]` table with `parallel_tools`, `max_iterations` and `timeout_ms`. Every
field is optional: absent stays absent and the SDK default applies. A settings change still takes
effect through the existing "rebuild the current session, resuming by id when a log exists" path.
Card generation is unaffected: it keeps its own provider configuration and fixed thinking-off
setting, and never reads the new session settings.

### D5 — GUI image input and rendering

The composer accepts images by clipboard paste, file picker and drag-and-drop, with removable
previews. The frontend encodes each image to a `data:` URL, filters non-`image/*` sources, and
imposes no artificial count or size cap (the provider owns limits). Parts are sent text-first,
then images in attachment order; the existing `/skill:name` preprocessing applies to the text
part only, and an image-only message skips preprocessing. The Tauri command layer gains
`chat(parts, channel)` mirroring the SDK `chat`; the existing `prompt` command is kept and
delegates. The transcript renders a user message's Image parts as thumbnails only when the
`data_url` starts with `data:image/`, showing a placeholder otherwise — the webview CSP is null
and session logs may come from other frontends, so no remote fetch is ever triggered. Markdown
remote images keep their existing non-loading behaviour.

### D6 — GUI keeps session-level system prompts only

The GUI exposes `system_prompt` / `system_prompt_exact` as session settings; per-turn system
overrides (`prompt_with_system`) are FFI-only. The GUI has no product scenario needing a
different system message for one turn, and keeping one entry point avoids conflicting system
prompt surfaces in `gui.toml`.

### D7 — Documentation delivery

A new ADR (this file) records the cross-host decisions. ADR-0023's options field list and symbol
count and ADR-0024's D5 settings list are amended in place to stay accurate;
`crates/ffi/include/slimcode.h`, `docs/development.md`, `docs/index.md` and the glossary entries
whose descriptions become stale (FFI module symbol list, gui.toml / Tauri host settings, Image
part rendering) are updated when the implementation lands. No new domain term is introduced by
this slice.
