# 05: 文档、ADR-0034 与收尾验证

**What to build:** 把新领域词汇与设计决定落到文档：`GLOSSARY.md` 新增并定义 `Iteration`、`After-iteration hook`、`Provider policy`、`Provider settings patch`，并更新 provider 配置词汇以包含 temperature；新增 ADR-0034 记录窄 hook 只允许追加用户消息而非任意改写、复用 `Abort` 而不新增 `StopReason`、统一 provider policy 与三层优先级、temperature 只校验有限性的边界、Engine 类型经 SDK 重导出的理由；同步架构/用法文档与索引。最后跑全量验证，确认等价基线快照未变且 FFI / CLI / GUI 无改动。

**Blocked by:** 01, 02, 03, 04

**Status:** resolved

- [x] `GLOSSARY.md` 新增/更新上述术语，保持领域语言、不混入实现细节；`Iteration` 与 turn、Tool batch 的区分清晰，并明确 “after tool call” 指向 `post_iteration` 而非 `after_tool`。
- [x] 新增 ADR-0034，记录全部设计取舍及其与 ADR-0016、ADR-0031、ADR-0033、ADR-0021、ADR-0023 的关系。
- [x] `docs/development.md` 与 `docs/index.md` 同步 Engine 接缝、SDK 新选项、逐迭代 provider 覆盖与 After-iteration hook 语义及 ADR 索引。
- [x] `cargo fmt --all` 与 `cargo clippy --all-targets --all-features -- -D warnings`（JSON 流 0 warning / 0 error）通过。
- [x] 全量测试通过；SDK / app 等价基线快照未被修改且全绿。
- [x] 确认 FFI options / 符号 / ABI、CLI、GUI wire 与 Card generator、`StopReason` / `SdkEvent` 变体均无改动。

## Comments

- 2026-12-19: 由 `/to-tickets` 从 `spec.md` 拆分；对应 spec 的 §7、文档与回归护栏部分。
- 2026-12-19: 文档提交 `83031f849ecfde1afff939fc839ef2e04348406b`（docs(sdk): add iteration policy hook glossary and ADR）；工单收尾提交 `672897f88f71dbe52c7f03330ec8f0f98f57d3d9`（docs(scratch): resolve iteration policy hook tickets）；收尾门禁与回归护栏已逐项确认。
