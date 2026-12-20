# 14: slimbot 产品 pass 适配 + 删除旧 harness（contract）

**What to build:** slimbot 的后台 pass 与产品动作（Dream、reflection、trigger 的 agent action、executor）通过 SDK 组件（ephemeral 会话、provider 构造、子代理闸）运行；随后删除 slimbot 旧的 runner / harness 与重复实现；以 slimbot 全量 fmt / clippy / test + 网关集成测试 + 旧数据加载作为最终门禁。

**Blocked by:** 13

**Status:** ready-for-agent

- [ ] Dream、reflection、trigger agent action、executor 通过 SDK 组件运行，产品语义不变
- [ ] slimbot 旧 runner / harness 模块与重复实现被删除，代码中不再有第二套循环或第二套 harness
- [ ] 最终门禁通过：slimbot 全量 `fmt` / `clippy` / `test`、网关集成测试、旧会话/记忆数据加载
- [ ] 文档与 ADR 一致：slimbot 的 agent loop 核心与主要 harness 来自 `slimcode-sdk`
