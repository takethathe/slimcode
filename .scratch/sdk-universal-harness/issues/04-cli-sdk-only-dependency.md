# 04: CLI 切换到只依赖 SDK（TUI adapter 留在二进制）+ 架构测试收紧

**What to build:** `crates/cli` 成为真正只依赖 `slimcode-sdk` 与 `slimcode-tui` widget crate 的薄壳：TUI adapter（`SdkEvent` / `DisplayItem` → `RenderItem` 翻译、斜杠命令分发、会话与技能接线、thread-local emit 桥）留在二进制内且只用 SDK 类型；`crates/tui` 保持零 `slimcode-*` 依赖；架构测试断言新矩阵并禁止旧依赖边。

**Blocked by:** 01, 02, 03

**Status:** resolved

- [ ] `crates/cli` 的依赖中，引擎相关仅剩 `slimcode-sdk`（另加 `slimcode-tui`）；`ai` / `core` / `app` / `commands` 全部移除
- [ ] CLI 内 TUI adapter 与命令分发只用 SDK 重导出类型；`crates/tui` 仍无任何 `slimcode-*` 依赖
- [ ] 架构测试断言 `cli → {sdk, tui}`、`tui` 零依赖，并禁止旧边
- [ ] 一次性模式、TUI、会话 picker、`/` 命令、输入历史、续会、compaction 等行为不变（既有测试绿）
- [ ] 新增生命周期事件在 TUI adapter 中有明确的忽略/呈现处理，旧事件呈现不变
