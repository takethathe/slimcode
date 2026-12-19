# 07: Docs alignment and final gate

**What to build:** After the implementation tickets land, the documentation matches the shipped behavior and every workspace and GUI gate passes end to end. ADR-0037 matches the implementation; ADR-0023's options field list and symbol count and ADR-0024's D5 settings list are amended in place; the C header, development docs, index and stale glossary entries are consistent; the intentional exclusions are documented; and the full verification gate is green.

**Blocked by:** 01: FFI session settings and guardrail options, 02: FFI per-turn exact system override symbol, 03: FFI multimodal chat symbol, 04: GUI session settings full alignment, 05: GUI chat entry and Image part transcript rendering, 06: GUI composer image attachments

**Status:** resolved

- [x] ADR-0037 reflects the landed behavior; ADR-0023 is amended in place for the new options fields and the updated symbol count; ADR-0024 D5 is amended for the new GUI settings.
- [x] The C header contract is consistent with the exported symbols, options JSON, parts JSON, return codes and threading rules; `docs/development.md` documents the new FFI symbols/options, the GUI settings and multimodal input/rendering, and the SDK-only hooks/async facade exclusions.
- [x] `docs/index.md` lists the spec and ADR entries; glossary entries that became stale (FFI module symbol list, gui.toml / Tauri host settings, Image part rendering notes) are updated; no new domain term is introduced.
- [x] The exclusions are stated explicitly: no callback ABI, no combined parts-plus-system FFI call, GUI has no per-turn system override, Markdown remote images still do not load.
- [x] Workspace gates pass: `cargo fmt --all`, clippy with warnings denied (zero error/warning entries), full workspace tests; architecture and ABI symbol contract tests updated and green; existing default-path goldens unchanged.
- [x] GUI gates pass: Rust fmt/clippy/tests; frontend typecheck, production build and Vitest; devshot visual confirmation of the settings modal and attachment/thumbnail rendering.
- [x] No changes to SDK, CLI, TUI, Card generator, GUI wire event variants, StopReason values, ABI version or session log format appear outside the planned adaptation.
