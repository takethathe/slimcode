# 02: 内核逐请求 provider 覆盖 + Engine 公开面与 SDK 重导出

**What to build:** 内核获得逐请求 provider 设置覆盖能力并暴露给 Engine 宿主。公开部分覆盖类型 `ProviderSettingsPatch`（`thinking: Option<bool>`、`temperature: Option<f32>`，字段 `None` 表示继承下层）定义在 core 并由 app / sdk 重导出；`RunState` 提供 sticky 的 set/reset 方法（`set_temperature` 拒绝非有限值）。内核每次 `provider.chat` 前用 base `ProviderConfig` 叠加当前覆盖构造生效配置，`RunSpec.provider_config` 仍是 base；重置回退到 base，无覆盖时与今天逐字节等价；非有限 temperature 在请求前兜底报错。Engine 宿主可经 `PhaseHooks` + `Preset::Custom` 使用这些能力，同时 `slimcode-sdk` 重导出精选的 Engine 构造/接缝类型，使外部宿主只依赖 `slimcode-sdk` 就能使用 Engine 与这些接缝。

**Blocked by:** 01

**Status:** resolved

- [x] 公开类型 `ProviderSettingsPatch` 存在（`thinking: Option<bool>`、`temperature: Option<f32>`，`None` = 继承下层），从 core 定义并被 app 与 sdk 重导出。
- [x] `RunState` 提供 `set_thinking` / `reset_thinking`、`set_temperature -> Result<(), String>`（拒绝 NaN、±inf）/ `reset_temperature`；设值在该 run 内 sticky 到下次改动或重置，重置回退到 base；每次 run 初始为空，不跨回合持久化。
- [x] 每次 provider 请求前内核从 base 配置叠加当前覆盖生成生效 `ProviderConfig` 传给 provider；`RunSpec.provider_config` 仍为 base 配置；无覆盖时请求与既有基线逐字节一致。
- [x] 即使绕过 setter 直接写入非有限 temperature，内核也在发起 provider 请求前返回 `Err`（兜底），不发出非法请求。
- [x] Engine 公共面测试（`Engine` + `Preset::Custom(PhaseHooks)` + 脚本化 provider）验证：`post_iteration` / `pre_chat` hook 可设置与重置 thinking、temperature；设值跨迭代 sticky；reset 后 provider 看到 base 配置；无设置时 provider 看到的配置与既有基线一致。
- [x] `slimcode-sdk` 重导出精选 Engine 接缝类型（`Engine`、`Preset`、`PhaseHooks`、`RunSpec`、`RunState`、`HookAction`、`ToolHookAction`、`RunConfig`、`Tracer`、`ProviderSettingsPatch` 等），且有测试验证仅依赖 `slimcode-sdk` 的宿主代码可构造 Engine、注册 hook 并设置覆盖。
- [x] `cargo fmt --all` / `cargo clippy --all-targets --all-features -- -D warnings` 零告警；既有 SDK / app 等价基线保持全绿。

## Comments

- 2026-12-19: 由 `/to-tickets` 从 `spec.md` 拆分；对应 spec 的 §2、§4 与 user stories 13–17、35–36、43。
- 2026-12-19: 实现提交 `3b5e4d8e7ec5b5bbcd38b70cdbd213e9534d11b0`（feat(agent): add layered provider settings patches and engine seam）；验收清单已逐项确认。
