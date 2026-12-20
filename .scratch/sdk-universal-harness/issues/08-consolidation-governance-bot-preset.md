# 08: Consolidation + Governance + 默认 bot preset

**What to build:** SDK 提供一个开箱即用的默认 bot preset，端到端跑通一轮：上下文组装（bootstrap 模板、记忆注入、每轮 runtime context）、Governance（drop_orphan / backfill / microcompact / snip / tool-result 预算，全部限制从单一窗口锚派生）、持久化与取消回滚、Consolidation turn-end 组件（摘要写历史存储、旧消息物理驱逐、游标写 session meta）、用量与生命周期事件；组件全部公开可替换。code preset 的 Compaction 与 bot preset 的 Consolidation 作为独立 turn-end 组件并存、互不读取对方状态。

**Blocked by:** 01, 06, 07

**Status:** resolved

- [ ] bot preset 可用脚本化 provider 与假工具跑通完整 turn：上下文含 bootstrap 模板、记忆注入与每轮 runtime context
- [ ] Governance 在每次 provider 请求前生效：各类修复（orphan 丢弃、缺失回填、microcompact、snip、预算）与单一窗口锚派生的限制，均有行为测试
- [ ] Consolidation 在 turn 结束按预算触发：摘要写入历史存储、旧消息被物理驱逐、游标写入 session meta；失败时保留原历史与本轮结果
- [ ] 取消/中断回合按回滚游标回到回合起点（取消与 abort 路径；provider 错误路径交回宿主）
- [ ] bot preset 发出 01 定义的生命周期事件与用量；所有组件可被宿主替换或关闭
- [ ] code preset 的 Compaction 路径不受影响，两者并存互不共享状态；code preset 等价基线保持绿
