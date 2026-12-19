# 02: SDK session-level RunConfig option

**What to build:** `AgentSessionOptions` 新增 `run_config: RunConfig` 与 `with_run_config(RunConfig)`，
一次性暴露 `parallel_tools` / `max_iterations` / `timeout`。`create_agent_session` 把值存入
`AgentSession`，`prompt_inner` 用该值替换 `let cfg = RunConfig::default();`（`sdk/src/lib.rs:1062`）。
不持久化；resume 时宿主重供。默认值保持 `parallel_tools: true`、`max_iterations: None`、
`timeout: None`，不设选项时逐字节等价。边界值原样透传：`max_iterations = Some(0)` 在首个
provider 请求前以 `MaxIterations` 停下，`timeout = Some(Duration::ZERO)` 在首个边界以 `Timeout`
停下。不向 `RunConfig` 引入 provider 设置（ADR-0016）。代码注释英文。

**Status:** resolved

- [x] `AgentSessionOptions` 新增 `run_config` 字段（默认 `RunConfig::default()`）与 `with_run_config`
- [x] `AgentSession` 存储 `RunConfig`，创建时透传；`prompt_inner` 不再调用 `RunConfig::default()`
- [x] 测试：`with_run_config` 设置 `max_iterations` 后在正确迭代数触发 `StopReason::MaxIterations`，hook 可见该 reason
- [x] 测试：`max_iterations = Some(0)` 在首个 provider 请求前停止，provider 调用次数为 0
- [x] 测试：`timeout = Some(Duration::ZERO)` 触发 `StopReason::Timeout`
- [x] 测试：`parallel_tools = false` 的既有行为不被破坏；未设选项时等价基线不变
- [x] `cargo fmt --all` 与 clippy 零告警

## Comments

- 2026-12-19: 由 `/grill-with-docs` 共识拆分；对应 spec D3/D4。
- 2026-12-19: 实现于 `crates/sdk/src/lib.rs`；测试 `crates/sdk/tests/run_config_option.rs`；`parallel_tools` 行为由 core 既有实现覆盖、未改动。
