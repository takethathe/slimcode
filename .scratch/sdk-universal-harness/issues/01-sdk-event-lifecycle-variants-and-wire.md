# 01: SdkEvent 生命周期变体与 FFI/GUI wire 增量扩容

**What to build:** `SdkEvent` 在保留 `Display(DisplayItem)` 与旧变体语义的前提下，新增 slimbot 的语义生命周期事件（task started/completed/failed、pre/post iteration、assistant message、tool call、tool result、approval redeemed），统一携带 `run_id`、`turn_kind`（attended/unattended）与宿主扩展 map；FFI 与 GUI 的 wire 枚举为每个新变体追加 kind，既有 kind 的 payload 与相对顺序不变，ABI 版本仍为 1，code preset 等价基线仅因有意事件扩展更新。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [ ] `SdkEvent` 暴露上述生命周期变体，并带 `run_id`、`turn_kind` 与宿主扩展 map；`Display`、`Message`、`TurnFinished`、`Compacted` 的语义与相对顺序不变
- [ ] 一条 code preset turn 按正确顺序流出新生命周期事件；订阅者在事件里能读到宿主扩展数据
- [ ] 渠道侧状态通知保持宿主自有，不进 `SdkEvent`
- [ ] FFI wire 与 GUI wire 为每个新变体各追加一个 kind；旧 kind 的 payload 与顺序不变；两边映射保持穷尽匹配（新增变体在编译期报错直至映射完成）；未知 kind 可由宿主忽略；`abi_version` 仍为 1
- [ ] C 头文件文档与前端 TS wire 类型同步更新
- [ ] code preset 等价基线仅因新增事件更新；旧事件仍逐项断言顺序与内容
