# Todo projection：把双前端 Todo 派生收进一个 seam

Status: ready-for-agent

来源：`/improve-codebase-architecture` 报告的 C1（Top recommendation）与 C2，经 `/grill-with-docs` 两轮访谈共 13 项决策于 2026-11-10 全部 settled 后，由 `/to-spec` 落盘。术语严格按 `GLOSSARY.md`；决策取舍由 ADR-0032 D6 的就地修订承载（待实施）。本 spec 不改动上一份已锁定的 Todo spec。

## Problem Statement

同一个 Todo 概念今天有三份派生实现：Rust fold 里的五行窗口与 case table、GUI 侧 `todo.ts` 的 TypeScript 镜像（源码注释直说 mirrors the Rust case for case）、TUI 侧 `TodoState` 三态枚举与渲染时的 marker match。改一次窗口行为要同时改三处、同步三套测试，而三套测试之间没有等价断言：任何一处漏改，用户看到的就是两个前端对同一份 Session 给出不同的可见行。维护者在读代码时要在宿主、wire 类型、TS 模块、CLI adapter 与 TUI 之间来回跳，才能拼出「面板到底该显示什么」。

数据形状也不统一：GUI 宿主把**全量** Todo list 放进 `SessionSnapshot.todos`，前端自己裁剪；TUI 则由 CLI adapter 裁剪后才送 `RenderItem::TodoList`。同一个问题的答案被拆到两个 adapter 各写一次，纯函数被抽出去单独测，真正的缺陷却藏在调用点。上一轮 review 里「未知 id 仍报成功」正是这类缝的产物。

还有两处已核实的运行时缺陷：GUI 的快照刷新只看**批次最后一个事件**的 kind，末尾是 `usage` / `tool_result` 的批次会漏刷 Todo panel；并发重取没有独立请求序号，旧快照晚到会覆盖新值。

用户视角就是三句话：Todo panel 偶尔不刷新；两个前端可能不一致；改一处显示规则要小心翼翼地改三处。

## Solution

引入 **Todo projection**：从当前 Message history 一次性派生、已按五行窗口裁剪、带全量 `total` / `done` 计数的只读值。它不持权威、不可缓存、不可持久化、不可跨 Session 复用；Session 的 Todo list 清空后必须重算为空投影，不能留着上一轮的计数。

投影值的类型与产出函数放进 core 的 Todo 派生 module（fold / window / marker 本就在此），`slimcode-app::todo` 只作重导出。`SessionSnapshot.todos` 字段名保留但**直接换成投影值**——替换而非叠加，不新增 wire 事件（ADR-0032 D5）。CLI adapter 与 GUI 宿主都消费同一个投影值；TUI 仍保留 CLI-owned 的 `RenderItem::TodoList`（ADR-0014 零依赖），但只装成品行、不再内含派生逻辑。三态 marker 全局只剩 `TodoStatus::mark()` 一份，窗口函数降为私有 implementation，interface 缩小到投影值这一个。

同一改动顺带修掉 C2：刷新条件从「批次末尾事件的 kind」改为「批次中是否含 `message` / `compacted` / `turn_finished` 任一」，并给并发重取加**独立**请求序号，只让最新一次结果写入面板状态。

**对外行为零变化**：五行窗口规则、`done/total` 折叠线、点击 / `Ctrl+T` 折叠、Compaction 与 resume、Todo snapshot、以及 `todo` 工具结果的全量清单 + 一行 `next:` 提示，全部保持现状。这是一次 deepening，不是功能变更。

## User Stories

1. 作为用户，我想 TUI 与 GUI 的 Todo panel 始终显示同一份可见行，以便不怀疑哪个前端是准的。
2. 作为用户，我想 Todo 状态变化后面板立刻更新，即便那一批事件的末尾是 `usage` 或 `tool_result`。
3. 作为用户，我想 Compaction 之后 Todo panel 仍显示正确清单，以便压缩不会让计划突然消失。
4. 作为用户，我想 resume 历史会话后看到的是那个会话的投影值，而不是上一个会话的残留。
5. 作为用户，我想新建会话时 Todo panel 立刻清空，即便新快照稍晚才到。
6. 作为用户，我想 Todo list 为空时面板高度为 0 / 完全不占位，以便垂直空间留给 Transcript。
7. 作为用户，我想折叠态只显示 `done/total`，以便不展开也知道还剩多少。
8. 作为用户，我想折叠行不出现未经约定的 `rows X–Y/total` 之类文字，以便两个前端的折叠线一致。
9. 作为用户，我想展开后最多五行、且窗口自动把所有 `in_progress` 带进可见区，以便长清单也能看到正在做的事。
10. 作为用户，我想条目仍是 `- [ ]` / `- [*]` / `- [x]` 加 id 与 title，以便一眼分辨三种状态。
11. 作为用户，我想 `Ctrl+T` 在运行中也生效，以便清单变化时随时展开查看。
12. 作为用户，我想 checkbox 保持只读，以便不误以为能手动勾选。
13. 作为 GUI 用户，我想点击 header 折叠面板，以便沿用既有鼠标交互。
14. 作为用户，我想 Todo panel 不受 Card generator、LRU 与三张上限影响，以便它不会每轮被重生成或淘汰。
15. 作为用户，我想真实 webview 里能看到这次改动后的面板，以便端到端通路不只是单测里的断言。
16. 作为模型，我想每次 `todo` 调用仍拿回**全量**清单与一行 `next:`，以便不因为前端改成投影值而丢失 id 视图。
17. 作为模型，我想 `list` 带 `query` 时仍只多一行 `match: N of M`，以便解析路径不变。
18. 作为模型，我想未知 id / 非法参数仍返回 `error:` 加未变清单、且工具结果事件标记为失败，以便不误判成功。
19. 作为模型，我想工具描述、扁平 schema 与四个 action 一字不变，以便既有 prompt 行为不受影响。
20. 作为模型，我想工具集仍是八个，以便工具数量断言不因架构调整而漂移。
21. 作为维护者，我想改窗口行为只改一处，以便不漏改第二、第三份镜像。
22. 作为维护者，我想五行窗口与 marker 只有一张表驱动 case table，以便规则有唯一权威。
23. 作为维护者，我想删掉 TypeScript 的窗口镜像及其表驱动测试，以便没有第二实现需要同步。
24. 作为维护者，我想删掉 TUI 的 `TodoState` 三态枚举与渲染时的 marker match，以便三态字面量只由 `TodoStatus::mark()` 产出。
25. 作为维护者，我想投影值是对外唯一的派生 interface，以便 implementation 吸收窗口算法、module 变深。
26. 作为维护者，我想窗口起点函数与窗口常量降为 core 私有，不再重导出，以便 interface 不再暴露实现步骤。
27. 作为维护者，我想废弃 `replay_todos` 这个转发函数名（不留兼容别名），让需要全量清单的既有测试直接走 `replay`，以便少一个 Middle Man。
28. 作为维护者，我想 `RenderItem::TodoList` 的 variant 名与 `SessionSnapshot.todos` 的字段名都保留、只换形状，以便改动面收敛。
29. 作为维护者，我想不新增任何 `AgentEvent` / `DisplayItem` / `SdkEvent` / FFI wire / GUI wire / 前端联合类型变体，以便 ADR-0032 D5 的零 wire 事件不变。
30. 作为维护者，我想 host 与 webview 同版本一起构建发布，不做兼容层、不加 wire 版本号，以便不为一次自包含改动背长期包袱。
31. 作为维护者，我想开发模式热重载时提示整页刷新，以便旧 JS 不会拿新字段当旧数组读。
32. 作为维护者，我想 `CompactSummary.todo_snapshot`、session log 格式与 `kept_count` 语义一字不变，以便投影值绝不落盘、旧日志零迁移。
33. 作为维护者，我想折叠状态继续是前端本地 UI state，以便 ADR-0032 D7 不被投影值破坏。
34. 作为维护者，我想修订 ADR-0032 D6 并在 Consequences 记一笔镜像方案被取代，以便不新增 ADR-0033、同一决策不拆两份记录。
35. 作为维护者，我想 `GLOSSARY.md` 有 `Todo projection` 词条且 `Todo panel` 指向它，以便领域语言与代码一致。
36. 作为维护者，我想文档索引登记本 spec，以便下一次架构扫描能找到它。
37. 作为维护者，我想上一份已锁定的 Todo spec 保持原样，以便访谈原文的措辞不被追溯改写。
38. 作为维护者，我想并发重取时只让最新一次结果写入面板，以便旧快照晚到不会把新值覆盖回去。
39. 作为维护者，我想前端只测「渲染收到的行 / 折叠 / Session 切换」，不再自己断言裁剪结果，以便测试描述外部行为而非 implementation。
40. 作为维护者，我想因为只剩一份实现而不再新增跨语言 golden 等价测试，以便不为一个已消失的镜像建护栏。
41. 作为维护者，我想整个改动走 TDD、全量门禁与本地提交，以便 `AGENTS.md` 的流程不被跳过。

## Implementation Decisions

**领域模型与术语**

- 新增 **`Todo projection`** 词条：只读、由当前 Message history 一次性派生、已按五行窗口裁剪、带全量计数；明确它无权威、不可缓存 / 持久化 / 跨 Session，并与 `Todo list`（全量有序条目）、`Todo snapshot`（Compaction 时持久化的状态）、`Todo panel`（显示单元）区分；`_Avoid_` 含 `Todo view` 与 `view model`。该词条已在访谈中 inline 落盘，`Todo panel` 词条已改为 renders the Todo projection。
- 投影值**不拥有**折叠状态（仍是 ADR-0032 D7 的前端本地 UI state），也**不拥有**全量 Todo list。
- Todo list 清空即重算为空投影；任何情况下不得缓存上一轮投影值或跨 Session 复用。

**seam 与 interface**

- 投影值的类型与产出函数与 fold / window / marker 同处 core 的 Todo 派生 module，locality 最大；`slimcode-app::todo` 只重导出，CLI adapter 与 GUI 宿主一律经 app 调用。
- `replay_todos` **整体删除，不留兼容别名**：两个生产调用点（CLI adapter 与 GUI 宿主）改吃投影值；两个测试调用点（session-load 与 compaction）需要的是全量 `TodoList`，改为直接走 `replay`。`slimcode-app::todo` 继续重导出 `replay` 供它们使用。
- 窗口起点函数与窗口常量从公开重导出降为 core 私有 implementation；对外只留投影值这一个 interface。
- `TodoStatus::mark()` 与 `Todo::line()` 保持为三态字面量的唯一来源；删除 TUI 的 `TodoState` 与 TS 侧 marker 表。
- `render()` / `tool_result` 不改用投影值：`todo` 工具结果仍是**全量清单 + `next:`**（任何 action 都返回完整清单，spec 明令），与投影值是并列的两条派生出口。

**投影值形状与 wire**

- 投影值携带裁剪后的行（每行含 marker 字面量、id、title，另带 `status` 供前端做删除线 / 加粗）、`total` 与 `done`；不带折叠状态、不带全量条目。
- `SessionSnapshot.todos` **替换**为投影值：字段名不变，不叠加新字段、不新增 GUI wire 事件或 command。host 的 `TodoItem` / `TodoStatus` 与 TS 的 `Todo` 中窗口相关部分随之退役。ADR-0032 D5 的零 wire 事件不变，只是既有字段的形状改变。
- 这是 host → webview 的破坏性形状变更：不做兼容层、不保留旧数组字段、不加版本号。host 与 webview 同属自包含 GUI 项目、一起构建发布（ADR-0024 D3），要求同版本一起更新；ticket 里写明 dev 热重载需整页刷新。
- **ADR 冲突（唯一一处，friction 真实）**：ADR-0032 D6 现写「CLI applies it for the TUI and `todo.ts` mirrors it in TypeScript for the GUI, with the same table-driven cases on both sides」，会被本改动直接推翻。按 Q7 **就地修订 D6**（保留决策号、写清被取代原因与新 seam），并在 Consequences 记一笔镜像方案被取代，**不新增 ADR-0033**。D1/D3/D4/D5/D7/D8/D9 全部不变。

**TUI**

- `RenderItem::TodoList` variant 名保留、只换形状：CLI adapter 消费同一个投影值生成它，`App::apply` 只接收成品行，不再内含任何派生逻辑。ADR-0014 的 TUI 零 `slimcode-*` 依赖不变。
- `route_event` 的三处触发点、五行窗口的可见行为、`Ctrl+T` 折叠手势、折叠线 `todo (done/total)` 全部保持；header hint 保留。

**GUI 刷新（C2，纳入同一改动但不扩成独立重构）**

- 刷新条件从「批次**末尾**事件的 kind 是 `message` / `turn_finished`，或批次含 `compacted`」改为「批次中**含任一** `message` / `compacted` / `turn_finished` 事件」。这是对 Q8 推荐答案的技术修正：只写「含 `message` 或 `compacted`」会丢掉原有的 `turn_finished` 触发，造成回归；用 `some` 取代 `last` 才是真正修掉漏刷。
- 给并发重取加一个**独立**的请求序号，只让最新一次结果写入面板状态；**不复用** `usageEpoch`（它只覆盖 usage，且只在会话切换等三处递增）。
- 不引入 revision 字段、不新增事件、不改 pull path。这条缺陷同时作为新 seam 的第一个验收用例。

**行为与持久化边界**

- 五行窗口规则原样保留：无 `in_progress` 取末五条；有则尽量让全部 `in_progress` 可见，跨度过大以第一条为锚，多于五条取最前五条。
- `CompactSummary.todo_snapshot` 的形状与 `serde(default)`、session log 的 append-only 格式、`kept_count` 语义、load 后的逻辑消息顺序一律不变；投影值**不落盘**。
- GUI 折叠线回到 `done/total`，移除未经 spec 要求的 `· rows X–Y/total` 后缀及其 `hiddenBefore` / `hiddenAfter` 派生，与 TUI 一致。
- `todo` 工具的描述、schema、四个 action、错误语义与工具结果文本契约一字不改；八工具口径不变。

**测试面**

- 删除 TS 侧窗口 case table 与 `TodoPanel` 组件里自断言裁剪的三个用例，前端只测「渲染收到的行 / 折叠 / Session 切换」。
- Rust 侧用一张表驱动 case table 覆盖投影值（窗口、marker、计数、空态）。
- 因为只剩一份实现，**不再新增跨语言 golden 等价测试**：ADR-0030 D3 的等价测试前提（两个 applier 各自实现同一算法）已消失。

**文档与流程**

- `GLOSSARY.md` 已在访谈中 inline 落盘新词条；`docs/index.md` 登记本 spec；开发文档与 ADR-0032 同步投影值契约与 D6 修订。
- 上一份 Todo spec 与它的 tickets 属锁定的需求原文，不改；本 spec 独立成目录，tickets 由 `/to-tickets` 落成 4 张（01 core 投影值 expand / 02 TUI adapter / 03 GUI host + webview + C2 刷新 + devshot / 04 contract + 文档 + 门禁），依赖形状为 expand → migrate → contract；C2 不单独成 ticket，devshot 归 03 而非 04（03 改的是 wire 形状，必须当场眼见为实才算可独立验证）。
- 按 `AGENTS.md` 的 gate 推进：需求分析 → 计划 → TDD（red → green → refactor）→ `cargo test` 全绿 → 文档 → review → 本地提交；fmt 与 clippy `-D warnings` 零 warning，GUI 改动按开发文档协议取一次真实 webview devshot，commit message 用 `<type>(module): <subject>`，只落本地、remote 不动。

## Testing Decisions

**好测试的标准**

- 只断言外部行为：给定一段 Message history，断言投影值里的行、marker 与计数是什么；给定一批 wire 事件或一份手工构造的 snapshot，断言屏幕上出现哪些行、面板是否刷新、Session 切换后是否清空。不断言私有窗口函数、内部字段或派生步骤。
- 压缩与 resume 的正确性仍用构造好的 Message history 形状表达（CompactSummary + Kept tail + 新消息），不 mock load 或 provider。
- 前端测试不再自己重算窗口：喂一份已裁剪的投影值，断言渲染结果；裁剪的正确性由 Rust 侧唯一 case table 负责。

**测试 seam（优先复用既有 seam，只新增一个）**

- **唯一新增 seam，且是最高的一层：core 的 Todo 投影值产出纯函数**。输入当前 Message history，输出只读投影值；窗口规则、三态 marker、空态、`total` / `done`、清空后重算、以及「投影值不被缓存」全部可以在这一处用表驱动单测覆盖，不需要 IO、provider 或任何前端。
- 其余全部**复用既有 seam，不新增**：
  - `todo` 工具结果仍沿用 core runner 的工具结果单测；`replay` 与 `save` / `restore` 的快照恒等性沿用既有 core / app 单测。
  - Compaction 写入快照、session-load 重建顺序沿用既有 app 层内联端到端测试（两个调用点改走 `replay` 后语义不变）。
  - TUI 布局三态高度、折叠行与 `Ctrl+T` 沿用既有 `TestBackend` 缓冲区断言与 tmux 冒烟用例；渲染断言改为喂成品行。
  - GUI 的 mount snapshot、`compacted` 刷新、New session 清空、resume 替换沿用既有 App 级 jsdom 测试，并补「批次末尾非 message」「并发重取乱序」两条。
  - 运行时 GUI 沿用既有 devshot 协议，用真实 webview 截图确认投影值确实过线并被渲染。
- Devshot 是必需项而非可选项：这次改的是 host → webview 的 wire 形状，Vitest 里手工构造的 snapshot 证明不了宿主真的按新形状发了值。外观零变化，但端到端通路要眼见为实；该验收归 ticket 03，与 wire 形状改动同批完成。

**模块与先例**

- Rust 侧：既有「从 Message history 派生状态」的纯函数（title 推断、compaction 边界计算）与 Todo fold 的表驱动 case table 是投影值单测的直接先例。
- GUI 侧：Usage HUD 的快照刷新测试与 Todo panel 的 Session 切换测试是并发 / 批次刷新用例的先例；ADR-0030 D3 的等价测试是「镜像实现退役后测试随之失去对象」的先例。
- TUI 侧：补全弹框的高度三态断言与 `Ctrl+O` 折叠范式是面板测试的先例。
- 全部测试只走公开接口；不引入新的测试框架、快照文件或 fixture 目录。

## Out of Scope

- 架构报告里的其它候选：C3（`todo` 的 tool result 归入一个 module）、C4（启动期 frozen options 归一）、C5（CLI adapter 的第二份 Message history）。C5 与 ADR-0014 / ADR-0022 冲突，只有在拿到同步出错的真实证据后才值得重开。
- 改变任何可见行为：窗口规则、三态符号、折叠交互、折叠线内容（除移除 `rows` 后缀）、`Ctrl+T`、空态、Compaction 与 resume 语义。
- 新增 wire 事件或贯穿事件映射；wire 版本号、兼容层、host 与 webview 跨版本混跑支持。
- 投影值的落盘、缓存、跨 Session 复用，或把它塞进 `CompactSummary` / session log / `kept_count`。
- 把 `todo` 工具结果改成投影值、裁剪模型看到的清单，或改动 `todo` 工具契约与八工具口径。
- 折叠状态持久化、GUI 版 `Ctrl+T`、手动滚动、窗口可拖拽、虚拟列表、超过五行之外的展示策略。
- 用户在前端增删改 Todo、checkbox 交互、把 Todo 集成进 Card view 或 Card generator。
- 新增跨语言 golden 等价测试（镜像实现已删除，等价测试失去对象）。
- 改动上一份锁定的 Todo spec 与其 tickets，或追溯统一其中访谈原文的措辞。
- 本 spec 只描述需求与验收；实现代码、ADR 修订与提交按 tickets 各自的验收标准推进。

## Further Notes

- 两轮访谈共 13 项决策全部 settled：Q1 术语 `Todo projection`；Q2 seam 落在 core、`app::todo` 只重导出；Q3 投影值只拥有裁剪行 + 计数、不拥有折叠状态或全量清单、清空即重算；Q4 `SessionSnapshot.todos` 替换而非叠加；Q5 TUI 也只渲染投影值、删 `TodoState` 与第二份 marker；Q6 测试面收敛、不再新增跨语言 golden；Q7 ADR-0032 D6 就地修订；Q8 C2 纳入同一改动、pull path 与零 wire 事件不变、独立请求序号、不复用 `usageEpoch`；Q9 tool result 保持全量；Q10 窗口函数与常量降私有；Q11 不做 wire 兼容层；Q12 要求真实 devshot；Q13 独立 spec + tickets、实现另等指令。
- **Q8 落地修正**（访谈后核实得出，已并入实现决策）：推荐答案原写「批次含 `message` 或 `compacted`」，但现有条件还包含 `turn_finished`；只按字面改会引入漏刷回归。实际落地为「批次含 `message` / `compacted` / `turn_finished` 任一」，即把 `last` 判定整体换成 `some`。
- **Q2 尾巴处置**（访谈后核实得出）：`replay_todos` 共 4 个调用点，生产两处改吃投影值、测试两处需要全量 `TodoList`，因此整个删除而非保留兼容别名；`app::todo` 重导出 `replay` 给测试。
- **直接推出的约束**（不再当问题）：五行窗口算法与 marker 字面量行为零变化；`CompactSummary.todo_snapshot`、`RenderItem::TodoList` variant 名、`SessionSnapshot.todos` 字段名、TUI 三处触发点、session log 格式与 `kept_count` 语义全部不动，只换形状；投影值的具体字段名等实现细节在实现阶段按 TDD 定，不在本 spec 冻结。
- 删除测试在这里的方向是「删掉镜像实现连同它的测试」，不是补更多断言；C1 是唯一通过删除测试的候选（删掉 TS 窗口与 case table 后 GUI 仍正确，宿主已链接 `slimcode_app::todo`，无需新依赖），因此被选为 Top recommendation。
- 当前工作区状态：`GLOSSARY.md` 的新词条、`docs/index.md` 的登记、本 spec 与 `issues/01–04` 四张 tickets 均已落盘；ADR-0032 D6 修订、实现代码与 commit 均待后续明确指令。
- **待确认项（`to-spec` 要求与用户核对测试 seam）**：本次只新增一个测试 seam（core 的 Todo 投影值产出纯函数），其余全部复用既有 seam；若这与预期不符，请在实施前指出，改动只影响本 spec 的 Testing Decisions 一节。
