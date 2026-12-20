# 13: slimbot 主链路切换（AgentLoop/AgentRunner、会话存储、子代理、审批）

**What to build:** slimbot 的 CLI 会话与 gateway 主 turn 改由 SDK bot preset 驱动；会话持久化切到 SDK 的 bot 会话存储；子代理与审批改走 SDK 的 subagent runtime 与 approval 模块；保留 slimbot 的产品层（通道、MessageBus / SessionRunner 队列、cron / heartbeat / trigger、Dream / notes / reflection、卡片、codemode、MCP、identity / delivery、配置），产品模块仍通过适配层接线；slimbot 全量测试与网关集成测试绿。

**Blocked by:** 12

**Status:** ready-for-agent

- [ ] slimbot 主 turn（CLI 与 gateway 入站）走 SDK bot preset；slimbot 的 `AgentRunner` / `AgentLoop` 核心调用不再自建循环
- [ ] 会话读写走 SDK bot 会话存储，旧会话文件可续用；ephemeral 会话语义保持
- [ ] 子代理与审批由 SDK 模块驱动，slimbot 只提供定义、风险表与结果回投接线
- [ ] 产品层保留且行为不变（渠道、队列、cron / heartbeat / trigger、卡片等）
- [ ] slimbot 的 `fmt` / `clippy` / `test` 与网关集成测试全绿
