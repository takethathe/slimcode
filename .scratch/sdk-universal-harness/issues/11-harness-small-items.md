# 11: 通用 harness 小项 — Provider 失败分类与路由、工具结果后处理管线、路径沙箱/protected seam、TurnContext

**What to build:** 把 slimbot 剩余的通用 harness 小项迁入 SDK 并由 bot preset 挂载：Provider 失败分类（AuthQuota / ContextLength / Transient / ContentFilter / Other）与路由（告警 / 降压 / 原地失败）、工具结果后处理管线（非空保证、错误格式、长结果落盘与头尾截断）、workspace 路径沙箱与 protected 文档拒绝 seam、每轮 `TurnContext` task-local（工具可取 channel / chat / origin）；code preset 等价基线不破。

**Blocked by:** 08

**Status:** resolved

- [ ] Provider 错误被归类并能按路由分流：AuthQuota 触发告警回调、ContextLength 触发降压、其余原地失败；各分支有测试
- [ ] 工具结果后处理管线生效：空结果被兜底、错误格式统一、超长结果落盘并只保留头尾预览
- [ ] 路径解析收进 workspace 沙箱，protected 文档写入被拒绝且判定发生在路径解析之后
- [ ] 工具执行期间可读取本轮 `TurnContext`（channel / chat / origin），run 结束即清理
- [ ] 以上均由 bot preset 挂载/启用；code preset 的等价基线与既有测试保持绿
