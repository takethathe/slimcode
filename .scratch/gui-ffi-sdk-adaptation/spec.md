# GUI and FFI adaptation to the current SDK surface

Status: resolved

Source conversation: `/grill-with-docs` design rounds (2026-12-19). Terms: **Exact system prompt**,
**Part**, **Image part**, **Guardrail**, **Provider settings**, **FFI 模块**, **FFI 事件队列**,
**Tauri 宿主**, **GUI 前端**, **GUI wire 事件**, **gui.toml**, **AgentSession**, **SDK**
(`GLOSSARY.md`). Decision record: [ADR-0037](../../docs/adr/0037-gui-and-ffi-sdk-adaptation.md).
Respects ADR-0023, ADR-0024, ADR-0034, ADR-0035 and ADR-0036.

## Problem Statement

The SDK's **AgentSession** surface has moved ahead of its two non-CLI host faces. After the FFI
exact-system-prompt slice, the SDK gained a per-turn **Exact system prompt** override
(`prompt_with_system`), static `thinking` / `temperature` **Provider settings**, per-iteration
hooks and `provider_policy`, multimodal **Part** values with the `chat` entry, an `after_turn`
hook and `run_config` guardrails.

The consequences for hosts:

- A C host through the **FFI 模块** can only create a session with the original options fields and
  can only send plain text through `prompt`. It cannot set `thinking` / `temperature` / guardrails,
  cannot use the per-turn exact system prompt override, and cannot send an **Image part** without
  forking the SDK. Any unknown option key is a hard error, so there is no workaround outside the
  ABI module.
- A GUI user through the **Tauri 宿主** and **GUI 前端** can only configure `model` / `base_url` /
  `cache` / `api_key` in **gui.toml** and the settings modal; there is no way to supply a host
  system prompt or exact mode, no sampling or guardrail controls, and the composer, **GUI wire
  事件** consumer and transcript are text-only. Pasting a screenshot or attaching an image is
  impossible even though the SDK accepts **Part** values and the **Session log** already persists
  them.

## Solution

Bring both host faces up to the SDK's current session surface without changing the SDK or any
event wire contract:

- **FFI**: add two additive C ABI symbols mirroring the SDK input entries —
  `slimcode_session_prompt_with_system` and `slimcode_session_chat` — with the same return codes
  and `last_error` conventions as `prompt`. Extend the session-create options JSON with top-level
  `thinking` / `temperature` and a nested `run_config` object (`parallel_tools`, `max_iterations`,
  `timeout_ms`). ABI version stays 1. Callback hooks and the async facade remain SDK-only.
- **GUI**: extend **gui.toml** and the settings modal with the full session configuration
  (`system_prompt`, `system_prompt_exact`, `thinking` tri-state, `temperature`, and `run_config`
  with `parallel_tools` / `max_iterations` / `timeout_ms`), using the existing "settings change
  rebuilds the current Session" path. Add image input to the composer (clipboard paste, file
  picker, drag-and-drop) that sends **Part** values to a new `chat` command; render user-message
  **Image part** thumbnails in the transcript, only for `data:image/` URLs. The GUI keeps
  session-level system prompts only and installs no internal hooks.

## User Stories

1. As a C/Node/Python host author, I want to set a static `thinking` default in the FFI options
   JSON, so that loop iteration requests can disable or enable thinking per session without
   editing config.
2. As a C/Node/Python host author, I want to set a static `temperature` in the FFI options JSON, so
   that sampling temperature can be configured per session.
3. As a C/Node/Python host author, I want a nested `run_config` object in the FFI options JSON, so
   that I can configure `parallel_tools`, `max_iterations` and `timeout_ms` in one place.
4. As a C/Node/Python host author, I want `timeout_ms` expressed as integer milliseconds, so that I
   do not have to discover a duration encoding.
5. As a C/Node/Python host author, I want unknown keys rejected inside `run_config` as well as at
   the top level, so that a typo fails loudly at create time instead of silently using defaults.
6. As a C/Node/Python host author, I want omitted new options to keep the SDK defaults, so that
   existing hosts remain byte-for-byte unchanged.
7. As a C/Node/Python host author, I want boundary values (for example `max_iterations: 0`,
   `timeout_ms: 0`) passed through unchanged, so that the FFI does not invent validation the SDK
   does not have.
8. As a C/Node/Python host author, I want `slimcode_session_prompt_with_system(session, text,
   system)` to mirror the SDK's one-turn exact override, so that a single **Prompt** can carry a
   different exact system message.
9. As a C/Node/Python host author, I want a non-exact session to receive the SDK's own rejection
   when calling `prompt_with_system`, so that the FFI does not duplicate or soften that rule.
10. As a C/Node/Python host author, I want a NULL `system` argument rejected with `last_error`
    while an empty string is treated as a valid exact system prompt, so that C string conventions
    stay consistent.
11. As a C/Node/Python host author, I want `slimcode_session_chat(session, parts_json)` to accept
    a JSON array in the SDK **Part** serde shape (text and image parts), so that I can send mixed
    content in one user message.
12. As a C/Node/Python host author, I want the chat return codes to match `prompt` (`0` completed,
    `1` cancelled, `-1` error), so that my worker-thread code stays uniform.
13. As a C/Node/Python host author, I want malformed parts JSON, an empty parts array and an
    all-empty-text parts array to fail with `-1` plus a clear `last_error`, so that validation
    errors are observable.
14. As a C/Node/Python host author, I want an image-only message accepted when the SDK accepts it,
    so that sending a screenshot without text works.
15. As a C/Node/Python host author, I want the `parts_json` shape to match message event parts, so
    that one decoder handles both directions.
16. As a C/Node/Python host author, I want no combined parts-plus-system call added, so that the
    FFI remains a faithful mirror of the SDK and cannot drift ahead of it.
17. As a maintainer, I want the C header, ABI symbol-set contract and options documentation updated
    together, so that bindings read one authoritative contract.
18. As a maintainer, I want the ABI version to stay 1 and existing symbol signatures untouched, so
    that existing hosts keep working without recompiling against a new version.
19. As a GUI user, I want to set `system_prompt` in the settings modal and **gui.toml**, so that
    the session can use host-owned base system prompt text.
20. As a GUI user, I want a `system_prompt_exact` toggle, so that I can suppress the Environment,
    project context and Skills sections and send the base prompt alone.
21. As a GUI user, I want a tri-state `thinking` control (default / on / off), so that "default"
    remains an absent field and I can explicitly force thinking on or off.
22. As a GUI user, I want an optional `temperature` field, so that I can set a sampling temperature
    without touching config.toml.
23. As a GUI user, I want a `[run_config]` section with `parallel_tools`, `max_iterations` and
    `timeout_ms`, so that loop guardrails are configurable from the same panel as other session
    settings.
24. As a GUI user, I want absent settings to stay absent and fall through to SDK defaults, so that
    an empty settings field does not overwrite defaults.
25. As a GUI user, I want settings changes to apply on the next prompt through the existing session
    rebuild-and-resume path, so that history survives configuration changes.
26. As a GUI user, I want the Card view to keep using its own provider configuration and fixed
    thinking-off setting, so that session thinking/temperature/guardrail settings never leak into
    Card generation.
27. As a GUI user, I want to paste an image from the clipboard into the composer, so that
    screenshots can be sent without saving files first.
28. As a GUI user, I want to pick image files with a file chooser, so that existing image files can
    be attached.
29. As a GUI user, I want to drag and drop images onto the composer, so that attaching is quick.
30. As a GUI user, I want to see removable attachment previews before sending, so that I can undo a
    mistaken attachment.
31. As a GUI user, I want non-image files excluded from attachment, so that invalid inputs do not
    reach the model.
32. As a GUI user, I want the message parts ordered text-first and images in attachment order, so
    that mixed messages have a predictable structure for the model.
33. As a GUI user, I want `/skill:name` expansion to keep working on the text part when images are
    attached, so that skills and images compose in one message.
34. As a GUI user, I want an image-only message to skip text preprocessing and be sent as images,
    so that sending just a screenshot works.
35. As a GUI user, I want my attached images to appear as thumbnails in the user message block in
    the transcript, both live and on replay, so that I can see what I sent.
36. As a GUI user, I want only `data:image/` image parts rendered, with other URL schemes shown as
    placeholders, so that a session log from another source cannot trigger remote requests in the
    webview.
37. As a GUI user, I want Markdown remote images in assistant text to keep showing alt text
    instead of loading, so that the existing CSP-safety behavior is unchanged.
38. As a GUI user, I want the new session settings to persist only in gui.toml and never touch
    config.toml, so that other frontends are unaffected.
39. As a GUI user, I want the GUI to offer no per-turn system override, so that there is a single
    system prompt entry point in the GUI.
40. As a GUI developer, I want the Tauri command layer to gain a `chat(parts, channel)` command
    mirroring the SDK chat entry while the existing `prompt` command stays and delegates, so that
    existing call sites and tests keep working.
41. As a host maintainer, I want callback hooks (`after_iteration`, `provider_policy`,
    `after_turn`) and the async facade (`prompt_async`, `event_stream`) documented as SDK-only, so
    that their absence from FFI and GUI is clearly intentional.
42. As a maintainer, I want ADR-0037 plus in-place amendments to ADR-0023 and ADR-0024, the C
    header, development docs, index and stale glossary entries to describe the landed behavior, so
    that future readers see one coherent contract.
43. As a maintainer, I want the workspace and GUI gates to pass (fmt, clippy, workspace tests, GUI
    Rust tests, frontend typecheck/build/Vitest, and a devshot visual check), so that the
    adaptation is verified at every seam.

## Implementation Decisions

### FFI

- **Two additive mirror symbols.**
  `slimcode_session_prompt_with_system(session, text, system)` mirrors
  `AgentSession::prompt_with_system`; `slimcode_session_chat(session, parts_json)` mirrors
  `AgentSession::chat`. Both use the same `0` / `1` / `-1` return codes as `prompt`, clear
  `last_error` on entry, run under panic isolation, and follow the existing handle/NULL/UTF-8
  conventions. No existing symbol changes; ABI version remains 1.
- **`system` and `parts_json` input contracts.** NULL `system` is an error; an empty string is a
  valid exact prompt; the SDK rejects the call when the session is not in exact mode with its own
  message. `parts_json` is an array of **Part** objects in the SDK serde shape
  (`{"type":"text","text":"…"}` / `{"type":"image","data_url":"…"}`), parsed through the SDK's
  public `Part` deserialization. Malformed JSON is a parse error (`-1` plus a clear message); empty
  arrays and all-empty-text arrays surface the SDK's validation error; an image-only array is
  forwarded as-is. No FFI-side mime/base64 validation or rewriting.
- **No combined call.** There is no parts-plus-system entry point: the SDK has none, and the FFI
  stays a strict mirror.
- **Options JSON additions.** Top-level `thinking` (bool) and `temperature` (number) mirror
  `with_thinking` / `with_temperature`. A nested `run_config` object carries optional
  `parallel_tools` (bool), `max_iterations` (non-negative integer) and `timeout_ms` (non-negative
  integer, converted to `Duration::from_millis`). `deny_unknown_fields` applies at both top level
  and inside `run_config`; absent fields remain absent so SDK defaults apply; boundary values pass
  through unchanged; the options-to-`AgentSessionOptions` translation stays the single point. The
  session-create options remain creation-time only and are never persisted.
- **Explicit exclusions.** Callback hooks (`after_iteration`, `provider_policy`, `after_turn`) stay
  unreachable from C; no callback ABI is introduced (ADR-0023 D2). The async facade is not exposed
  (the queue + worker-thread model already covers non-blocking hosts).
- **Contract surface.** Update the C header (symbol declarations, options JSON section with the new
  fields and nested shape, exclusions), the ABI symbol-set contract, and the options/parts behavior
  tests.

### GUI — settings

- **gui.toml and settings modal gain the full session configuration.** New top-level fields
  `system_prompt` (multi-line text; absent when empty in the UI), `system_prompt_exact` (bool),
  `thinking` (tri-state in the UI; "default" serializes as an absent field, "on" as `true`, "off"
  as `false`), `temperature` (optional number). A nested `[run_config]` table holds optional
  `parallel_tools`, `max_iterations` and `timeout_ms`. Field names mirror the FFI options JSON
  one-to-one. All fields are optional; absent stays absent and falls through to SDK defaults.
- **Application path unchanged.** Settings still persist only to gui.toml and are applied by
  rebuilding the current session on the next prompt/compaction/new session, resuming by id when a
  persisted log exists, so history survives configuration changes. Invalid values (for example a
  non-finite temperature from a hand-edited file) surface as session-creation errors through the
  existing error path rather than a new validation layer.
- **Cards unaffected.** Card generation keeps its separate provider configuration and fixed
  thinking-off behavior; the new session settings never feed Card generation.
- **No per-turn override in the GUI.** `prompt_with_system` remains FFI-only; the GUI exposes
  session-level `system_prompt` / `system_prompt_exact` only.

### GUI — multimodal input and rendering

- **Composer input channels.** Images can be added by clipboard paste, file picker and
  drag-and-drop. Attachments show removable previews before sending. The frontend accepts only
  `image/*` sources, encodes the blob to a `data:` URL, and imposes no artificial count or size cap
  (the provider owns limits). No mime/base64 validation is added in the host.
- **Message assembly.** A sent message is a list of **Part** values: the text part first (if any,
  after existing `/skill:name` preprocessing), then image parts in attachment order. The existing
  skill preprocessing applies only to the text part; an image-only message skips preprocessing and
  is sent as image parts.
- **Tauri command surface.** The host controller gains a chat entry accepting parts that mirrors
  the SDK `chat`; the existing text prompt path is kept and delegates to it after text
  preprocessing. The Tauri layer gains a `chat(parts, channel)` command; the frontend uses it for
  all sends. The chat path preserves the existing single-flight, event subscription, cancellation
  and worker state-machine behavior, and reports failures as the existing error wire event.
- **Transcript rendering.** User message blocks carry image parts and render them as thumbnails
  only when `data_url` starts with `data:image/`; any other scheme renders a placeholder. Rendering
  applies identically to live events and resumed history snapshots. Assistant Markdown remote
  images keep their existing non-loading placeholder behavior; the Markdown renderer is not
  otherwise changed.
- **Wire contract.** No new **GUI wire 事件** variants are required: existing `message` events and
  snapshot messages already carry **AgentMessage** with parts; the frontend type for `Part` gains
  the image variant, and the host wire mapping remains exhaustive.

### Documentation and exclusions

- Record the cross-host decisions in ADR-0037; amend ADR-0023 (options field list, symbol count)
  and ADR-0024 (D5 settings list) in place; update the C header, `docs/development.md`,
  `docs/index.md` and the glossary entries that become stale (FFI module symbol list, gui.toml /
  Tauri host settings, Image part rendering notes). No new domain term is introduced.
- Callback hooks and the async facade are explicitly documented as SDK-only in the header,
  development docs and glossary, so the gap is not read as an omission.

## Testing Decisions

A good test asserts only externally observable behavior at the highest seam: the exported C ABI
symbols, the controller's public session/settings surface, and rendered frontend DOM/reducer
output. Tests must not assert internal helper names, private field layouts, or implementation
order beyond the contracts the spec pins. Prefer adding cases to existing harnesses rather than
creating new ones.

### FFI — existing C ABI symbol seam

- **Seam**: call the exported symbols directly through the crate's integration tests against the
  existing stdlib mock SSE endpoint and scratch home; extend the existing ABI contract scan.
- **Coverage**:
  - Symbol-set contract includes the two new symbols, the header agrees, and `abi_version` stays 1.
  - Options contract: unknown key inside `run_config` rejected; wrong types rejected; omitted fields
    create successfully; `thinking` / `temperature` reach the provider request wire; `run_config`
    values reach guardrail behavior (e.g. `max_iterations` stops with the expected stop reason,
    `timeout_ms` maps to a duration, `parallel_tools` changes batch dispatch observably).
  - `prompt_with_system`: exact-mode one-turn override reaches the provider system message and
    the next prompt returns to the base; non-exact session is rejected with `last_error`; NULL
    `system` rejected; empty string accepted; NULL/disposed handle behavior matches the family.
  - `chat`: text, image and mixed parts reach the provider request in order; image-only accepted;
    malformed JSON, empty array and all-empty-text array fail with `-1` plus `last_error`;
    cancelled turn returns `1`; events/usage/history match the text prompt contract.
  - Existing default-path and exact-prompt contract tests remain unchanged, pinning
    byte-identical behavior for old hosts.
- **Prior art**: existing FFI integration suites for options contracts, exact system prompts,
  steering/turn streaming and the mock SSE helper.

### GUI Rust host — existing controller and settings seam

- **Seam**: `AppController` public methods with injected fake/gated providers and event recorders,
  plus `GuiSettings` load/save tests; reuse the existing scratch-home environment guard.
- **Coverage**:
  - New settings round-trip through gui.toml load/save (including tri-state thinking absent/true/
    false and optional temperature/run_config fields).
  - Settings changes rebuild the session on the next prompt with the new options reaching the
    provider (thinking, temperature, guardrails, system prompt/exact) while resuming history by id.
  - Chat entry with text and image parts reaches the provider with parts in expected order; skill
    preprocessing expands the text part only; image-only message skips preprocessing.
  - Existing single-flight, cancel, streaming and pending-queue tests still pass; card generation
    is unaffected by the new settings.
- **Prior art**: existing controller tests for settings rebuild, skill expansion, steering and
  card generation; existing gui.toml settings tests.

### GUI frontend — existing Vitest/jsdom seam

- **Seam**: App-level DOM tests with the mocked host API module (adding `chat`), pure transcript
  reducer tests, and component DOM tests for the composer/attachment UI and settings modal.
- **Coverage**:
  - Composer paste, file chooser and drag-and-drop add previews; non-image files ignored;
    removing an attachment removes it from the sent parts; send calls the host chat command with
    text first then images in attachment order.
  - Image-only send passes only image parts; text-only behavior remains equivalent to before.
  - Transcript reducer and rendering show user image thumbnails for `data:image/` parts and
    placeholders for other schemes, live and from resumed snapshots; Markdown remote images keep
    their current placeholder behavior.
  - Settings modal edits and saves the new fields, preserving default/absent semantics.
- **Prior art**: existing App wiring tests with mocked `api`, transcript reducer tests, Markdown
  and component DOM tests.

### Verification gates

- Workspace: `cargo fmt --all`, clippy with warnings denied (no error/warning entries), and the
  full workspace test suite; update the architecture/symbol contract tests as required.
- GUI Rust: formatting, clippy and tests inside the GUI project.
- GUI frontend: TypeScript check, production build and Vitest.
- Visual: run the GUI under `tauri dev` and capture a devshot to confirm the settings modal and
  transcript/attachment rendering as actually painted, per the project's GUI verification rule.

## Out of Scope

- A callback ABI for FFI (`subscribe`, hook callbacks, `provider_policy` callbacks).
- Exposing `after_iteration`, `provider_policy`, `after_turn`, `with_turn_end` or `prompt_async` /
  `event_stream` through the GUI or FFI.
- A combined FFI parts-plus-system entry point.
- Per-turn system prompt overrides in the GUI.
- Remote image loading in Markdown output, or any change to the Markdown renderer beyond keeping
  the existing non-loading behavior.
- Artificial image count/size limits or image transcoding in any layer.
- Provider / tools / skills injection over the FFI ABI.
- TUI or CLI image rendering or parts adaptation.
- Changes to the SDK, CLI, TUI, Card generator, GUI wire event variants, StopReason values, ABI
  version or session log format.
- New domain glossary terms.

## Further Notes

- ADR-0037 is the decision record; ADR-0023 and ADR-0024 get in-place amendments for the field and
  symbol lists so the existing contracts stay accurate.
- The FFI options JSON and gui.toml deliberately use the same field names and nested
  `run_config` layout, with `timeout_ms` in milliseconds, so documentation and tests can describe
  one field vocabulary across both hosts.
- The SDK's `chat` validates empty/whitespace-only all-text input; the FFI and GUI rely on that
  validation rather than duplicating it (the GUI still skips its own skill preprocessing for
  image-only input).
- Existing text-only behavior, default system prompt bytes, event order and the default FFI
  options path must remain unchanged; existing goldens and contract tests are the guard.
