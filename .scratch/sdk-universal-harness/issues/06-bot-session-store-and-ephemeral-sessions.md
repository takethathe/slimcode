# 06: Bot session store 与 Ephemeral session

**What to build:** SDK 提供 slimbot 模型的 bot 会话存储：追加式 JSONL + session meta（consolidation 游标、`last_summary`、token ratio）、`{channel}:{chat_id}` 会话 id、以及仅内存、跑完即弃的 Ephemeral session；它与 slimcode 的 project-partitioned Session store 并存，由宿主或 preset 选择；磁盘布局与 record 形状与 slimbot 现有文件兼容，旧会话可直接加载；同会话串行队列与跨会话调度不进存储。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [ ] bot 会话存储经 SDK 可用：消息追加、meta 读写（游标、last summary、token ratio）、会话加载
- [ ] Ephemeral session 仅存内存：不落盘、不参与 consolidation、run 结束即丢弃
- [ ] 两种存储并存并可由宿主/preset 选择，互不干扰
- [ ] 旧 slimbot 会话文件可原样加载并回放消息与 meta（测试使用真实格式样本）
- [ ] 写入为追加式且磁盘格式与既有 slimbot 文件一致；同步队列/调度不进入存储层
