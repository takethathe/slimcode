# 03: ADR, glossary and final gate

**What to build:** 写 ADR-0036 记录 SDK 会话级 `after_turn` hook 与可配置 `RunConfig` 的决策，
含为何保留内核重导出、为何 SDK 自有 callback 类型、为何 session 级配置不持久化。更新
`GLOSSARY.md` 的 **After-turn hook** / **Guardrail** / **AgentSession** 相关表述，并在
`docs/index.md` 与 `docs/development.md` 同步入口与用法。确认 FFI / CLI / GUI 面零改动。
最后过门禁：`cargo fmt --all`、clippy JSON 零 error/warning、`cargo test` 全绿；逐条对照
`AGENTS.md` review diff；本地提交，英文 message。

**Status:** resolved

- [x] `docs/adr/0036-*.md` 写成，编号接续 0035
- [x] `GLOSSARY.md` 新增/更新术语；`docs/index.md`、`docs/development.md` 同步
- [x] 确认 FFI options/symbols/ABI、CLI、GUI wire 与 Card generator 无改动
- [x] `cargo fmt --all` / clippy 零告警 / `cargo test` 全绿
- [x] review diff 对照 AGENTS.md 每条纪律
- [x] 本地 `git commit`，英文 message `<type>(module): <subject>`

## Comments

- 2026-12-19: 由 `/grill-with-docs` 共识拆分；对应 spec D2 与「unchanged surfaces」。
- 2026-12-19: ADR-0036、术语与开发文档已落；门禁全绿，FFI/CLI/GUI diff 为空。
