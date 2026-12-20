# 03: SDK 前端服务面 II — Todo 投影、上下文估算、显示映射、命令与输入历史

**What to build:** 把前端共享但此前散落在内部 crate 的其余服务经 SDK 暴露：Todo list 投影、上下文窗口占用与 token 估算、显示映射与 usage summary、命令注册表与预测（含 `gui_applicable`）、输入历史持久化；每项只做 curated re-export 或补一个前端中立的 SDK 函数/快照结构，不造第二套 DTO。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [ ] Todo 投影经 SDK 可用，行为与现有两前端使用的投影一致
- [ ] 上下文窗口占用与 token 估算经 SDK 可用（footer、HUD 与压缩阈值共用）
- [ ] 显示映射与 usage summary 经 SDK 可用
- [ ] 命令注册表、别名、usage、预测与 `gui_applicable` 经 SDK 可用
- [ ] 输入历史存储经 SDK 可用
- [ ] 各能力都有外部行为测试；既有前端行为不受影响
