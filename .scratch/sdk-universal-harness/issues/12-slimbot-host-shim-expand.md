# 12: Host shim（expand）— slimbot 经 SDK 跑通一轮 bot-preset turn

**What to build:** slimbot 通过 path 依赖引入 `slimcode-sdk`，新增薄适配层（Host shim）：在专用非 tokio 内核线程上用 `Handle::block_on` 把 slimbot 的 async provider 与 async tools 包成同步 Operand，把事件流桥接回 slimbot 的 TaskHook / broadcast；用 slimbot 的真实 provider 与真实工具经 SDK bot preset 跑通一轮（新路径与旧 loop 并存，旧 loop 仍是默认路径），验证 tokio 上下文工具在 shim 下可用。

**Blocked by:** 01, 06, 07, 08, 09, 10, 11

**Status:** ready-for-agent

- [ ] slimbot 以 path 依赖引入 `slimcode-sdk`，项目可构建
- [ ] Host shim 能把 slimbot 的 async provider（含流式 delta 与取消）与持有 tokio 服务的工具适配为同步 Operand，并在内核线程上运行
- [ ] 事件流桥接为 slimbot 的 TaskHook / broadcast 事件，旧事件语义不丢
- [ ] 用 slimbot 真实 provider 与真实工具经 SDK bot preset 跑通至少一轮带工具调用的 turn；新路径由测试或显式入口驱动
- [ ] 旧 loop 仍为默认路径，slimbot 既有测试全部保持绿；shim 的结构性风险在此工单中给出结论（可行或触发退路）
