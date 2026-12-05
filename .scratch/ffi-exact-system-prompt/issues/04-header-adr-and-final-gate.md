# 04: Header, ADR record and final gate

**What to build:** the C contract and the ADR record match the behavior, and the whole workspace passes the gate on a toolchain that supports the workspace edition.

**Parent:** 01: FFI host-owned Exact system prompt

**Blocked by:** 03: FFI options contract and unchanged default path

**Status:** resolved

- [ ] The C header's options JSON section documents both fields, exact-mode behavior, pass-through of values, and the requirement to resend options on resume.
- [ ] The header states that exact mode governs agent-turn requests and that turn-end compaction keeps its own fixed summarization system message.
- [ ] ADR-0023 D4's field list is amended from eight to ten fields; no new ADR is created and unrelated decisions are untouched.
- [ ] The `Exact system prompt` glossary term is reused rather than duplicated or renamed.
- [ ] The diff changes no SDK interface, CLI behavior, GUI contract, ABI symbol, version or turn-end component.
- [ ] Formatting, lint with zero warnings and errors, and the full workspace test suite pass on an edition-capable toolchain.

## Answer

Landed as `56f47f0 docs(ffi): document the host system prompt options`, extended by the review fix `1d56fb3` (docs sync) — documentation only.

- `crates/ffi/include/slimcode.h`, Options JSON section: both fields in the example object and in prose — exact mode vs default mode, no normalization by the bridge, wrong type / unknown key as a create-time error, the message derived per turn and never stored (so a resumed session must resend the options), and turn-end compaction keeping its own fixed summarization system message. Two review corrections: the "four-layer resolution" claim now excludes the two prompt fields (they have no env / `config.toml` layer), and "no escaping" became "the bridge never trims, truncates or rewrites the value".
- `docs/adr/0023-ffi-c-abi-queue-and-json.md` D4, amended in place: the field list moves from eight to ten, the new paragraph records the decision and why it needs no separate ADR, and a clause states the v1 boundary is unchanged. D1–D3, the alternatives and the consequences are untouched; no new ADR file.
- `docs/development.md` `#### 选项 JSON` and the `docs/index.md` spec table were added by the review fix: AGENTS.md step 5 requires the reference doc to track an interface change, and it still described the eight-field object.
- `GLOSSARY.md`: **Exact system prompt** is reused verbatim in all three places; no synonym and no second term. The review's naming fix removed the `_Avoid_:` synonym "host system prompt" from two test names.

Final gate on the integration tip: `cargo fmt --all` clean, clippy `--all-targets --all-features --message-format=json -- -D warnings` with 0 `"level":"error"` and 0 `"level":"warning"`, `cargo test --workspace` 993 passed / 0 failed / 2 pre-existing ignored across 12 binaries, `cargo test -p slimcode-ffi` 63 passed in the single `integration` binary.
