# 04: SDK provider policy 逐迭代回调与三层优先级

**What to build:** SDK 宿主可以通过 `with_provider_policy` 提供一个逐迭代回调，在每次 provider 请求前求值（首轮、工具迭代后续轮，以及 `before_stop` follow-up 追加的迭代），入参为即将发出的请求的 1-based 迭代号，返回部分 `ProviderSettingsPatch`。patch 的 `Some` 字段对该请求权威；`None` 字段回落到 After-iteration hook 的 sticky 覆盖，再回落到静态默认选项；上一轮 policy 给出的字段值不会泄漏到下一轮 policy 未表态的字段。运行期返回非有限 temperature 使本轮以 `Err` 失败。该票钉死完整优先级 policy > hook > static 及 hook `reset_*` 回落静态/base 的行为。

**Blocked by:** 02, 03

**Status:** resolved

- [x] `AgentSessionOptions` 提供 `with_provider_policy` 回调选项；求值覆盖每次 provider 请求（首轮、工具迭代后续轮、`before_stop` follow-up 追加的迭代），入参为即将请求的 1-based 迭代号。
- [x] policy 返回 patch 的 `Some` 字段覆盖该请求的设置；`None` 字段回落到 hook sticky 覆盖，再回落到静态选项（`with_thinking` / `with_temperature`）。
- [x] 上一轮 policy 设置的字段在下一轮 policy 返回 `None` 时不再生效（不泄漏），正确呈现 hook / 静态层的值。
- [x] 完整优先级验证：policy > After-iteration hook 覆盖 > 静态选项；hook `reset_*` 后在没有 policy 覆盖时回到静态/base。
- [x] policy 运行期返回非有限 temperature（NaN、±inf）令本轮以 `Err` 失败（与 provider 错误同路径），不发出非法 provider 请求。
- [x] SDK 公共面集成测试用脚本化 provider 逐请求捕获生效配置与迭代号，覆盖 thinking 与 temperature 各自的 policy / hook / static 组合，以及 follow-up 追加出来的迭代；`prompt_async` 行为一致。
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` 零告警；未提供 policy 时既有行为与等价基线不变。

## Comments

- 2026-12-19: 由 `/to-tickets` 从 `spec.md` 拆分；对应 spec 的 §5 policy 部分与 user stories 5–12、39。
- 2026-12-19: 实现提交 `5499330122e0ab452fb5db6718da68c4916e195b`（feat(sdk): add per-iteration provider policy with layered precedence）；验收清单已逐项确认。
