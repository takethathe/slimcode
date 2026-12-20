# 10: Subagent runtime + ToolCatalog + subagent 工具

**What to build:** SDK 提供可选的子代理模块：从 `agents/*.md` 加载并校验 agent 定义、生成可用代理清单、ToolCatalog（工具名 → factory，分离「存在哪些工具」与「本次 run 挂哪些」，支持单 run 覆盖）、SubagentRuntime（全局并发闸、Ephemeral session、内核线程上的同步嵌套 run、结果回投宿主回调 seam）、`subagent` 工具；bot preset 默认挂载，code preset 不挂载。

**Blocked by:** 06, 08

**Status:** resolved

- [ ] agent 定义从 `agents/*.md`（frontmatter 校验）加载，拒绝未知或保留工具名；代理清单可注入上下文
- [ ] ToolCatalog 支持注册、按名称构建工具集与单 run 覆盖，并有行为测试
- [ ] SubagentRuntime 落实并发闸、Ephemeral session（不落盘、不进 consolidation）与同步嵌套 run；结果通过宿主回调 seam 回投
- [ ] `subagent` 工具在 bot preset 中可用并驱动一次完整子代理运行；code preset 不挂载且等价基线保持绿
- [ ] 并发上限、拒绝模式与等待模式有测试覆盖
