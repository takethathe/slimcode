# 02: SDK 前端服务面 I — 会话目录、技能、配置与泄漏修复

**What to build:** 前端可从 `slimcode-sdk` 直接获得会话目录（list / resume / delete / snapshot / title，基于 Session store）、技能能力（技能存储、`/skill:name` 的 prompt 预处理、含技能候选的补全）与配置能力（四层解析与宿主覆盖），同时把 `TurnEndComponent` 及 `compaction_turn_end` / `noop_turn_end`、`SpanRecorder` 从 SDK 导出，消除「只依赖 SDK」的泄漏。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [ ] 会话目录 API 经 SDK 可用：list / resume / delete / snapshot / title，测试覆盖续跑与会话删除
- [ ] 技能面经 SDK 可用：技能列表与安装、`/skill:name` prompt 预处理、技能 + 命令补全候选
- [ ] 配置面经 SDK 可用：四层解析与宿主 `Overrides`
- [ ] `TurnEndComponent` 及其 compaction / noop 助手、`SpanRecorder` 从 SDK 导出；一个宿主仅依赖 `slimcode-sdk` 即可编译
- [ ] 既有前端行为不受影响（现有测试保持绿）
