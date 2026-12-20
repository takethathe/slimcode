# 07: Memory service 与 memory_search 工具

**What to build:** SDK 提供 category 划分的长期记忆服务（可插拔 backend、关键词索引检索、写前快照、历史游标；文档与模板由宿主提供），并把 `memory_search` 工具随模块内置，使 bot 宿主可直接复用记忆读写与检索。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [ ] Memory service 经 SDK 可用：按 category 读写文档、缺失/模板判定的有效读取、关键词检索、写前快照与历史追加/游标
- [ ] backend 可替换，默认实现与 slimbot 的 Markdown 目录布局兼容（测试覆盖读写与快照恢复）
- [ ] `memory_search` 工具内置并注册为可用工具，返回结果满足 Tool outcome 契约
- [ ] 宿主提供文档与模板的入口明确，服务不硬编码产品文档名
- [ ] 行为测试覆盖检索命中/未命中、空文档、快照与历史游标
