# 09: Approval module（opt-in，bot preset 挂载）

**What to build:** SDK 提供可选的审批模块：风险级与控制档、待审批存储（pending）、网关决策、Ask 在回合末兑现、pending 回合的历史合并与提示注入、pin 保护防止被 consolidation 驱逐、以及无人值守运行的 Deny（不写 pending）；工具名 → 风险级映射表由宿主提供，SDK 的 `Tool` trait 不被修改；模块通过 pre-tool / after-turn 默认 hook 挂载在 bot preset 中，触发 `ApprovalRedeemed` 事件；code preset 不挂载。

**Blocked by:** 01, 08

**Status:** resolved

- [ ] Allow / Ask / Deny 三档决策生效：Allow 执行、Deny 拒绝并返回模型可读说明、Ask 结束当前回合并写入 pending
- [ ] 下一轮按 `(tool, args)` 哈希兑现 pending：匹配兑现、不匹配拒绝；兑现时发出 `ApprovalRedeemed` 事件
- [ ] 待审批回合在历史中合并为可读轮次并在提示中注入，且被 pin 保护不被 consolidation 驱逐
- [ ] 无人值守（unattended）运行的 Ask 当场拒绝、不写 pending
- [ ] 风险映射表由宿主提供；`Tool` trait 未变；code preset 不挂载审批且等价基线保持绿
- [ ] 宿主测试覆盖 pending 生命周期（提议、兑现、过期/不匹配清理）
