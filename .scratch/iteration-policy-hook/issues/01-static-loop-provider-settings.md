# 01: 静态 thinking / temperature 默认贯穿 wire 到 SDK

**What to build:** SDK 宿主可以为本会话的循环迭代请求设置静态 thinking 与 temperature 默认。temperature 作为 provider-owned 设置进入 `ProviderConfig` 与请求 wire；未设置时请求字节与今天完全一致（`temperature` 字段省略、`enable_thinking` 仍省略）。`with_thinking(bool)` 与 `with_temperature(f32)` 只作用于循环迭代请求，不改 turn-end compaction 的配置；非有限静态 temperature 在创建会话时返回 `Err`。选项为创建时配置、不持久化，续会由宿主重新提供。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] `ProviderConfig` 有 `temperature: Option<f32>`（默认 `None`）与 builder setter；derive 退为 `PartialEq`（去掉 `Eq`），现有调用与测试编译通过。
- [x] 请求 wire 仅在 temperature 为 `Some` 时序列化 `temperature` 数字字段，`None` 时完全省略；默认请求字节与既有锁定字面量一致，`enable_thinking` 省略行为不变。
- [x] endpoint provider 把 `config.temperature` 原样透传到请求；SDK 不硬编码 provider 允许的范围。
- [x] `AgentSessionOptions` 提供 `with_thinking(bool)` 与 `with_temperature(f32)`；未设 thinking 保持今天行为（thinking on、wire 省略 `enable_thinking`），未设 temperature 保持字段省略。
- [x] 两项静态默认作用于每次循环迭代的 provider 请求（脚本化 provider 每轮捕获到的 `ProviderConfig` 可见）；turn-end compaction 的请求配置与行为不受静态 temperature/thinking 影响。
- [x] 非有限静态 temperature（NaN、±inf）使 `create_agent_session` 返回 `Err`，不产生会话。
- [x] SDK 公共面测试覆盖上述行为；未设任何新选项时观察到的请求消息、配置、事件与日志与既有等价基线一致。
- [x] 公开文档注释说明选项为创建时会话配置、不持久化，续会时由宿主再次提供。
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` 零告警。

## Comments

- 2026-12-19: 由 `/to-tickets` 从 `spec.md` 拆分；对应 spec 的 §1、§5 静态选项部分与 user stories 1–4、37–38、40、44。
- 2026-12-19: 实现提交 `b9d150f65a987e22c13e7930c783d21f8923c420`（feat(sdk): add static thinking and temperature loop options）；验收清单已逐项确认。
