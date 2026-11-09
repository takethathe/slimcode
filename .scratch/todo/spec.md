# slimcode Todo：会话内 agent 任务清单与双前端 Todo panel

Status: ready-for-agent

来源：grill-with-docs 五轮访谈定型（2026-11-08 共识确认），由 to-spec 落盘。术语按 `GLOSSARY.md`；取舍与被否决的备选待 ADR-0032 记录。

## Problem Statement

让 agent 做一件多步的事时，用户看不到它的计划与进度。当前只有 Transcript 里一条不断变长的消息水瀑和工具卡片，读者要往回滚动、重读，自己在脑子里重建"还剩什么没做、现在做到哪一条"。TUI 的输入框上方、GUI 右侧栏都没有一个固定位置承载这种持续状态。

GUI 右栏其实已经有一个 `task-board` Card，但它按 ADR-0030 是宿主侧 Card generator 在每轮完成后产出的**派生视图**：主 agent 既不写也看不到它，最多三张、按 LRU 淘汰、每轮重生成、不进 Message history、重启即丢。它不能充当权威进度，也无法跨 resume 存活。把 Todo 塞进 Card 体系会直接违反这些决策。

另一头，长会话会触发 Compaction：如果清单只放在内存里，`/session` 恢复后就丢了；如果只做一个展示组件而没有权威数据来源，两个前端会各显示一份漂移的状态。而如果为它新增一套事件，就要贯穿 `AgentEvent` → `DisplayItem` → `SdkEvent` → FFI wire → GUI wire → 前端联合类型六层穷尽映射，代价远大于功能本身。

用户要的是：TUI 输入框上方一个类似输入框、title 为 `todo` 的固定 widget，条目按 markdown checklist 显示 checkbox、id 和 title；GUI 在右侧栏卡片区的上侧以一张卡片显示同样的内容。

## Solution

引入 **Todo list** 作为 Session 级领域概念：agent 通过**单个 `todo` 工具**（带 `action`）逐个增改条目，条目带自增 id、title 与三态状态。清单**不设独立权威副本**——它是从 Message history replay 出来的派生结果，一个 app 层纯函数同时服务运行时、resume、TUI 与 GUI。

Compaction 时把当时的完整清单作为 **Todo snapshot** 存进 `CompactSummary` 的独立可选字段；resume 时以快照为起点，跳过 Kept tail、只重放压缩之后追加的消息，于是 `add` 不会被重复应用，多次压缩也能自动继承。旧日志缺字段按空清单处理，零迁移，session log 依旧 append-only、不新增记录类型。

前端只做只读渲染、**零 wire 事件改动**：GUI 由 Tauri 宿主在组装 `SessionSnapshot` 时调用同一个纯函数把清单带下去；TUI 由 CLI 侧的显示适配器把清单作为一个 `RenderItem` 送进 App。TUI 面板空态高度 0、非空默认折叠成一行进度、`Ctrl+T` 展开；GUI 卡片点击折叠。两端共用一套最多 5 行的自动窗口算法，优先让 `in_progress` 项可见。

Todo panel 与 Card view 完全分离：不注册 Card kind、不进 cards 数组、不经 Card generator、不受 LRU 与三张上限约束。

## User Stories

1. 作为用户，我想 agent 把多步任务拆成一份看得见的 Todo list，以便不用从 Transcript 里猜它还打算做什么。
2. 作为模型，我想用 `todo` 工具的 `add` action 追加一个条目，以便不必每次重发整份清单。
3. 作为模型，我想用 `delete` 与 `update` 按 id 删除或修改条目，以便状态变更是显式的、可预测的。
4. 作为模型，我想用 `list`（可带 query）列举或搜索当前清单，以便在长会话里找回某个条目的 id。
5. 作为模型，我想每次操作后都拿回当前完整清单和一行 `next:` 提示，以便不多调一次工具就知道下一步该改哪个 id。
6. 作为模型，我想工具描述只有一句话、细节放在参数 schema 的说明里，以便工具列表不挤占上下文。
7. 作为模型，我想 id 由工具自增分配、删除后不复用，以便引用稳定、不会误改到复用的编号。
8. 作为模型，我想引用不存在的 id 时得到明确错误且清单保持不变，以便知道要重查，而不是以为改成功了。
9. 作为模型，我想允许同时存在多条 `in_progress`，以便交错进行的工作不被工具悄悄降级。
10. 作为用户，我想 Todo 状态完全由 Message history 派生，以便内存、日志与前端不会出现三份漂移的状态。
11. 作为用户，我想恢复历史会话后 Todo list 还在，以便接着把没做完的事做下去。
12. 作为用户，我想长会话触发 Compaction 后 Todo 状态不丢，以便压缩不会把计划抹掉。
13. 作为用户，我想压缩时把当时的完整清单写进 CompactSummary，以便被压缩掉的那段历史有一个折叠结果。
14. 作为用户，我想 resume 时以该快照为起点、只重放压缩之后的新消息，以便 Kept tail 里的 `add` 不会被重复应用。
15. 作为用户，我想多次压缩后状态仍然正确，以便反复压缩不会累积出重复条目。
16. 作为用户，我想旧会话（没有快照字段）按空清单打开，以便无需数据迁移、也不报错。
17. 作为用户，我想新建会话时清单为空，以便不把上一个会话的任务带过来。
18. 作为维护者，我想 Todo snapshot 是 CompactSummary 上的独立可选字段，以便它不会进模型上下文、也不会被 LLM 改写的摘要文本吞掉。
19. 作为维护者，我想不新增 session-log 记录类型，以便 ADR-0009 的 append-only 与"未知 type 跳过"兼容策略原样保留。
20. 作为维护者，我想 replay 只有一个纯函数，以便 live、resume、assembled 与三个前端看到同一份状态。
21. 作为 TUI 用户，我想输入框上方有一个带 `todo` 标题的固定面板，以便任务清单始终在视线内。
22. 作为 TUI 用户，我想没有 Todo 时面板高度为 0 完全不占位，以便宝贵的垂直空间留给 Transcript。
23. 作为 TUI 用户，我想有 Todo 时默认折叠成一行并显示完成进度，以便不展开也知道还剩多少。
24. 作为 TUI 用户，我想用 `Ctrl+T` 切换折叠，以便随时展开看细节。
25. 作为 TUI 用户，我想展开后最多 5 行、且窗口自动把 `in_progress` 项带进可见区，以便长清单也能看到正在做的事。
26. 作为 TUI 用户，我想条目按 `- [ ]` / `- [*]` / `- [x]` 显示 checkbox、id 与 title，以便一眼分辨三种状态。
27. 作为 TUI 用户，我想补全弹框仍在 Todo panel 之上、Transcript 之下，以便输入体验不因新面板而位移。
28. 作为 TUI 用户，我想折叠状态只是本地 UI 状态，以便恢复会话时不被上次的展开状态干扰。
29. 作为 GUI 用户，我想右侧栏卡片区上方有一张 Todo 卡片，以便和 Transcript 并排看到进度。
30. 作为 GUI 用户，我想点击卡片头折叠/展开、且同样最多 5 行动态窗口，以便两个前端行为一致。
31. 作为 GUI 用户，我想 Todo 卡片不受 Card view 的 LRU、每轮重生成与三张上限影响，以便它是一份稳定状态而非派生快照。
32. 作为 GUI 用户，我想切换或恢复会话时卡片随 `SessionSnapshot` 刷新，以便不会显示上一个会话的清单。
33. 作为维护者，我想 Todo 卡片不注册 Card kind、不进 cards 数组、不经 Card generator，以便不违反 ADR-0030 的 observer 决策。
34. 作为维护者，我想 `- [*]` 由 Todo panel 自己渲染、不复用 GUI 的 Markdown 渲染器，以便 ADR-0028 的 task-list 降级规则不被破坏。
35. 作为维护者，我想不新增任何 wire 事件，以便 FFI 与 GUI 两侧穷尽 match 的六层映射不必全线改动。
36. 作为维护者，我想"七工具"的所有文档与基线断言同步改成"八工具"，以便回归测试与说明不撒谎。
37. 作为维护者，我想 one-shot CLI 不打印清单、SDK 与 FFI 本期不暴露只读访问器，以便本期范围可控。
38. 作为测试作者，我想只用一个新增的纯函数 seam 覆盖 replay 与压缩边界，以便正确性集中在一处验证。
39. 作为测试作者，我想 GUI 改动用 devshot 对真实 webview 截图确认，以便不是只靠单测推断渲染结果。
40. 作为维护者，我想 GLOSSARY 与 ADR-0032 写清 Todo 与 `task-board` 的边界，以便后来人不会把两者混成一个东西。

## Implementation Decisions

**领域模型与术语**

- 新增 `Todo list`（一个 Session 至多一份、有序、初始为空）、`Todo`（`id` / `title` / `status`）、`Todo panel`（前端显示单元）、`Todo snapshot`（压缩时随 CompactSummary 保存的状态）四个词条；`GLOSSARY.md` 已有前三个词条，本次补 `Todo snapshot` 并改写 `CompactSummary`。
- `status` 取 `pending` / `in_progress` / `completed` 三态；checkbox 只读，不是输入控件。
- Todo list 与 `task-board` Card **并存、互不替代**：Todo list 属于 Message history、跨 resume 存活、由主 agent 写入；Card 是宿主生成、每轮重生成、不持久化、至多三张的派生视图。Todo panel 独立于 Card view 与 Card generator，对清单不持权威。
- 一个 Session 只有一份 Todo list；不做跨项目、跨会话共享，不做多清单。

**工具契约**

- 只新增**一个**工具 `todo`，用 `action` 区分 `add` / `delete` / `update` / `list`；`list` 带可选 `query` 一并承担"搜索（列举）"。七工具变八工具。
- 参数用**扁平 schema**：`action` 必填，`id` / `title` / `status` / `query` 可选并按 action 校验必填，不用 `oneOf` 分支（OpenAI 兼容端点上对分支 schema 支持不稳）。
- description 一句话；各 action 的用途与参数含义放在 schema 字段的 description 里。
- `add` 时 id 由工具自增分配（整数、删除后不复用）；`delete` / `update` 按 id 定位，找不到时返回明确错误且清单不变，不做静默 no-op。
- 不自动降级其它条目：允许同时存在多条 `in_progress`，避免模型没要求的隐式状态变化。
- **所有 action（含 `list`）返回同一格式**：当前完整 Todo list（每行含三态符号、id、title）加一行 `next:` 提示；错误时返回 `error: …` 加未变的清单。`list` 带 `query` 时只在清单上方多一行 `match: N of M Todo(s) match "…"`，仍然返回完整清单——模型只需一种解析路径，搜索不会让它先看到一份被裁剪的状态。同一 assistant 批次里的多个 `todo` 调用，每个调用的结果只重放到它自己为止，兄弟调用的错误与副作用不会串进这条结果。
- 清空到 0 条时 Todo panel 回到隐藏状态。
- 八工具口径需同步到工具装配、工具数量断言、SDK 等价基线、Engine preset、README 与开发文档。

**状态派生与 replay**

- 在 `slimcode-app` 增加**一个公开纯函数**，输入 `&[AgentMessage]`（即 Message history），输出当前 Todo list；运行时与 resume 共用它，不设内存权威副本，也不在 load 时另算一份。
- replay 判据：assistant 消息上 `tool_calls` 里名为 `todo` 的调用，其 `arguments` 是完整保存在历史里的原始 JSON 字符串；按消息顺序应用 `add` / `delete` / `update`（`list` 不改状态）。
- 输入形状按 **load 后的逻辑形状**处理：最新 CompactSummary 在首位，其后是 `kept_count` 条 Kept tail 消息，再后面才是压缩后追加的消息。replay 从 CompactSummary 的 Todo snapshot 起步，**跳过 CompactSummary 自身与其后 `kept_count` 条 Kept tail 消息，只对剩下的新消息重放**。直接取 checkpoint 之后的所有消息会把 Kept tail 的 `add` 重复应用。
- 没有 CompactSummary 的会话：从空清单起步，重放全部 Message history。
- 旧日志缺 Todo snapshot 字段：按空清单起步（`serde(default)`，零迁移）。
- 多次压缩：新快照由"旧快照 + 跳过旧 `kept_count` 后的消息"重放得到，因此自动继承；load 只保留最新 CompactSummary 不影响这一点。

**压缩与持久化**

- `CompactSummary` 增加一个独立的可选 Todo snapshot 字段，`serde(default)`；**不**塞进 `summary` 文本或 `previous_summary`，前者会被 `ContextBuilder` 注入给模型、后者是 LLM 改写过的文本，都不能承载结构化状态。checkpoint 的 `to_llm` 仍返回 `None`，快照不会进模型上下文。
- 压缩时快照取**压缩时刻的完整 Todo 状态**：重放压缩前的 live Message history（含 Kept tail）。这与用户方案一致，压缩时不需要按 keep boundary 切出子集。
- **不新增 session-log 记录类型**：沿用 message 记录承载 checkpoint，append-only 不回写、未知 type 跳过等既有约定全部保留；不重写日志、不做数据迁移、不改 load 的重建顺序。
- `kept_count` 的语义保持 ADR-0025 原样：从 checkpoint 往回收集多少条非 checkpoint 消息，用于定位 first kept message 并重建 resume 历史；本次只是复用它作为 replay 的跳过偏移，不改变它的含义。

**前端数据通路（零 wire 事件）**

- 不改 `AgentEvent` / `DisplayItem` / `SdkEvent` / FFI wire / GUI wire / 前端事件联合类型的任何一个变体。
- GUI：Tauri 宿主在组装 `SessionSnapshot` 时调用 app 层纯函数，把 Todo list 作为快照的一个字段带下去；该快照刷新已由 message / turn_finished / compacted 事件自动触发，无需新增 Channel 事件或 command。
- TUI：CLI 侧显示适配器把 Todo list 作为一个新的 `RenderItem` 送进 App；App 只持有渲染所需的数据与折叠 bool，不自行推导状态。
- one-shot CLI 不打印清单；SDK / FFI 本期不暴露只读访问器。

**TUI 行为**

- 布局顺序固定为 `Transcript | 补全弹框 | Todo panel | 输入框 | Footer`（补全弹框在 Todo panel 之上、Transcript 之下，与上轮推荐相反，以用户确认为准）。Todo panel 吃 Transcript 的空间，输入框与 Footer 末尾锚定不位移。
- 高度三态：无 Todo 为 0；有 Todo 折叠为 1 行；展开为最多 5 行并 clamp，避免小终端把 Transcript / Footer 挤没。
- 折叠行渲染为一条带 `todo` 标题的横线，附完成进度 `todo (done/total)`；展开行按三态 checklist 渲染。
- `Ctrl+T` 切换折叠，照 `Ctrl+O` 的"纯视图手势"范式实现：只在 App 的全局 CONTROL 按键分支里翻转一个 bool，不新增 Effect、不改 handler seam、不经过 CLI。
- 折叠状态是本地 UI 状态，不进 Session、不跨 resume、切换会话重置。
- 展开后的 5 行窗口**随每次 Todo 变更自动重算、不提供手动滚动**：有 `in_progress` 时优先让**所有** `in_progress` 可见——它们的跨度能放进 5 行时，窗口刚好覆盖它们并在第一条前留一行；跨度超过 5 行时以第一条为锚、往前留一行；`in_progress` 多于 5 条时取最靠前的 5 条并在折叠行显示总数；无 `in_progress` 时显示末尾 5 条。窗口算法做成共享纯函数，避免两端漂移。
- checkbox 符号：`pending: - [ ]`、`in_progress: - [*]`、`completed: - [x]`；行格式统一为符号 + id + `. ` + title。

**GUI 行为**

- Todo 卡片放在 Card view 列的卡片列表**上方**（header 之后、滚动卡片列表之前），是视觉像卡、数据流独立的常驻面板；不改 App 的整体布局。
- 折叠用点击（与既有卡片折叠一致的鼠标交互）；**不做 `Ctrl+T`**——webview 会把 Ctrl/Cmd+T 当作"新建标签页"保留键吞掉，前端也没有全局键盘监听。
- 卡片内使用与 TUI 相同的 5 行窗口算法；空清单时整卡隐藏。
- Todo 卡片**不**注册 Card kind、**不**进 cards 状态、**不**经 Card generator、**不**参与 LRU / 每轮重生成 / 三张上限，因此不与 ADR-0030 的 D1/D2/D4 冲突；切换会话时随 `SessionSnapshot` 一起刷新。
- `- [*]` 不是 GFM 标准，Todo panel 自行渲染三态符号，**不复用** GUI 的 Markdown 渲染器（后者按 ADR-0028 D5 有意把 task-list 降级成纯文本）。

**文档与流程**

- `GLOSSARY.md`：补 `Todo snapshot` 词条，改写 `CompactSummary` 词条以包含 Todo snapshot 字段（其 `kept_count` 描述已在访谈中补齐）。
- 新增 `docs/adr/0032-*.md`，一个 ADR 覆盖领域模型、压缩 snapshot 边界、两个前端与零 wire 事件的取舍；被否决的备选（整份替换、四工具、四工具之外的 action 组织、snapshot 取 Kept tail 之前、Todo 作为第 4 张 Card、新增 JSONL 记录类型）一并记录理由。
- 同步 README / 开发文档的"八工具"表述；`docs/index.md` 登记本 spec 与 ADR-0032。
- ADR 里顺带记下三处既有文档出入（不改动既有行为）：ADR-0025 D1 的 "immediately before" 比代码宽松（代码会跳过中间旧 checkpoint）；一处 load 测试注释称旧 checkpoint "drops out" 而断言把它收进 Kept tail；`GLOSSARY.md` 的 `CompactSummary` 词条此前漏写 `kept_count`（已补）。
- 实施按 `AGENTS.md` 的 gate 推进：需求分析 → 计划 → TDD（red → green → refactor）→ `cargo test` 全绿 → 文档 → review → 本地提交；clippy 零 warning，commit message 用 `<type>(module): <subject>`。GUI 改动按开发文档的 devshot 协议，在开发模式下对真实 webview 截图确认。
- 建议实现顺序：app 层 replay 纯函数 → `todo` 工具 → 压缩 snapshot → TUI panel → GUI 卡片 → 文档与基线口径。

## Testing Decisions

**好测试的标准**

- 只断言外部行为：给定一段 Message history，断言派生出的 Todo list 是什么；给定一串工具调用，断言返回的清单与 `next:` 文本是什么；给定一份清单与折叠状态，断言屏幕上出现哪些行。不断言内部字段、私有方法或 replay 的实现步骤。
- 压缩与 resume 的正确性用**构造好的 Message history 形状**表达（CompactSummary + Kept tail + 新消息），而不是 mock 掉 load 或 provider。
- 两端窗口算法如拆成共享纯函数，用同一份表驱动用例在 Rust 侧与 TS 侧各自断言，不互相调用。

**测试 seam（优先复用既有 seam，只新增一个）**

- **唯一新增 seam，且是最高的一层：`slimcode-app` 的 Todo replay 纯函数**。它是所有前端状态的唯一来源，因此 replay 语义、CompactSummary 的 Todo snapshot、`kept_count` 跳过、多次压缩继承、旧日志缺字段、CRUD 逐个应用、自增 id、找不到 id 的容错、清空行为，全部可以在这一处用表驱动单测覆盖，不需要 IO、不需要 provider、不需要任何前端。
- 其余全部**复用既有 seam，不新增**：
  - 工具契约（action 校验、返回字符串、工具数量）沿用既有工具 factory 单测与工具集断言所在层。
  - 压缩写入快照、load 重建顺序沿用 `slimcode-app` 既有的 compaction 与 session-load 内联单测。
  - TUI 布局三态高度、折叠行、窗口裁剪沿用 `slimcode-tui` 既有的 `TestBackend` 缓冲区断言（render buffer / row containing 一类 helper）；注意 Todo panel 高度为 0 时既有硬编码布局断言不受影响，展开时才需要扣除面板高度。
  - GUI 卡片渲染、空态、折叠沿用既有的 jsdom + testing-library 组件测试。
  - SDK 等价基线沿用既有的 equivalence 测试（同步八工具口径）。
  - 运行时 GUI 沿用既有 devshot 协议截图确认。

**模块与先例**

- Rust 侧：app 层既有"从 Message history 派生状态"的纯函数（title 推断、compaction 边界计算）是 replay 单测的直接先例；session-load 的多次压缩与 kept tail 重建测试是边界用例的先例。
- TUI 侧：补全弹框"在输入框上方、高度为 0 时消失"的布局断言，以及 skill block 的 `Ctrl+O` 折叠范式，是本次布局与快捷键测试的先例。
- GUI 侧：卡片面板组件的空态 / 折叠测试与 Usage HUD 的快照刷新测试是先例。
- 全部测试只走公开接口；不引入新的测试框架、快照文件或 fixture 目录。

## Out of Scope

- 用户在 TUI / GUI 手动新增、编辑、勾选或删除 Todo（checkbox 只读，清单只由 agent 写入）。
- Todo 卡片的点击动作回宿主、把 Todo 内容发成新 Prompt、卡片内表单或输入控件。
- Todo 集成进 Card view：不新增 Card kind、不进 cards 数组、不由 Card generator 生成、不受 LRU 约束。
- 新增任何 wire 事件或贯穿六层事件映射；FFI、SDK 的 Todo 只读访问器；one-shot CLI 打印清单。
- 新增 session-log 记录类型、独立状态文件、日志重写或旧日志迁移。
- Todo 的持久化到 Message history 之外（例如独立 JSON 文件）、跨项目 / 跨会话共享、一个 Session 多份清单。
- 折叠状态的持久化、`Ctrl+T` 在 GUI 的实现、Tauri 全局快捷键。
- 手动滚动、窗口可拖拽、虚拟列表；超过 5 行之外的展示策略。
- 子任务、优先级、截止时间、负责人、撤销 / 重做、批量操作、并发冲突处理。
- GUI Markdown 渲染器的改动；让 `- [*]` 变成 GFM 兼容语法。
- Todo 相关 token 用量计量、缓存统计或与 Usage HUD 的联动。
- 改动 Compaction 的重建顺序、`kept_count` 语义或 ADR-0025 的既有行为。
- 本期不实现 ADR 之外的重构，不改动 Engine / preset 的产品行为（仅同步工具数量口径）。

## Further Notes

- 术语严格按 `GLOSSARY.md`：**Todo list** / **Todo** / **Todo panel** / **Todo snapshot** / **CompactSummary** / **Kept tail** / **Message history** / **Session** / **Prompt** / **Command** / **Card view** / **Card** / **Card generator**。口语里的 "kept message" 对应 **Kept tail**（词条 `_Avoid_` 明确排除 kept messages）；"genui card" 对应 **Card view / Card**。
- **两处顺序必须分清**，这是最容易写错的地方：磁盘 append-only 日志的物理序是 `[Kept tail] [CompactSummary] [压缩后新消息]`，CompactSummary 确实夹在 Kept tail 与新消息之间；但 `SessionStore::load` 与 live 压缩后的 `session.messages` 都是 `[CompactSummary] [Kept tail] [压缩后新消息]`（ADR-0025 D2 把 checkpoint 拉到最前，使 live / resume / assembled 一致）。replay 跑在后者上，所以必须用 `kept_count` 跳过 Kept tail。两种说法在不同层面各自成立。
- 本 spec 是五轮 grill-with-docs 共识的可执行展开；ADR-0032 负责记录取舍理由。spec 不含具体源码路径与代码片段，实施时以代码现状为准。
- 已确认的既有约定：`AGENTS.md` gate 与 devshot 要求、文档索引 `docs/index.md`、issue tracker 一 feature 一目录、提交只落本地。
- **待确认项（to-spec 要求与用户核对测试 seam）**：本次只新增一个测试 seam（app 层 replay 纯函数），其余全部复用既有 seam；若这与预期不符，请在实施前指出，改动只影响 spec 的 Testing Decisions 一节。
