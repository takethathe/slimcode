# 05: GUI 宿主切换到只依赖 SDK（含 Card generator 改走 SDK 重导出）

**What to build:** Tauri 宿主去掉 `slimcode-app` 依赖，只依赖 `slimcode-sdk`：侧栏会话列表与删除走会话目录、技能与补全走 SDK、设置走 SDK 配置与覆盖、Todo 面板与用量估算走 SDK；Card generator 的 provider 构造改用 SDK 重导出的类型，仍是 GUI 自有功能，SDK 不新增一次性 LLM API，也不引入共享 wire DTO。

**Blocked by:** 01, 02, 03

**Status:** resolved

- [ ] `gui/src-tauri` 的 slimcode 依赖中只剩 `slimcode-sdk`
- [ ] 宿主对会话列表/删除、技能、设置、Todo、上下文估算、显示映射的调用全部改走 SDK，宿主测试覆盖这些接线
- [ ] Card generator 使用 SDK 重导出的 provider / 配置 / 取消令牌类型，行为不变
- [ ] 新的生命周期事件在 GUI wire 与宿主映射中穷尽处理（沿用 01 的 kind），前端类型同步
- [ ] GUI 宿主与前端测试全绿，已有交互行为不变
