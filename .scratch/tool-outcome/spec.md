# Tool outcome：让工具自己产出结果与成败

Status: resolved

来源：`.scratch/architecture-followup/issues/01-tool-result-assembly-boundary.md`（`/wayfinder` 的 01 号 grilling ticket）于 2026-11-12 全部 settled，由 `/to-spec` 落盘。术语按 `GLOSSARY.md`；决策取舍由 ADR-0032 D3 的就地修订承载（待实施）。

## Problem Statement

模型读到的工具结果、UI 画出的成功/失败块，今天由两个地方共同决定：工具的 `run` 返回 `Result<String, String>`，runner 在构建结果消息时**按工具名字特判** `todo`，再用一次 Message history replay 覆盖文本与成败标志。

这带来三个具体问题。

**其一，core 里出现具体工具名。** `slimcode-core` 的运行时循环不该认识 `todo`；它认识，只因为 `todo` 的结果必须从 history 派生，而 `run` 拿不到 history。于是 `todo` 的 `run` 只做参数校验、返回一个占位字符串，真正结果由 runner 事后覆盖——`run` 的返回值成了没人读的死数据。

**其二，`Result<String, String>` 把文本与成败压成一体。** `Err` 必然渲染成 `Error: …`，而 `todo` 的失败要小写 `error:` 加**完整清单**（模型失败后仍要看到当前状态），所以只能事后覆盖；覆盖就必须认出这个工具，于是名字特判成了唯一出路。上一轮 review 里「未知 id 仍被标为成功」的缺陷，正是这条缝的产物：事件层的 `ok` 来自 `run`，文本来自 replay，两者可以不一致。

**其三，读代码要跨三个地方才能回答「这个工具的结果从哪来」。** 工具工厂、runner 的 if、以及 `todo` 的结果构造函数，各自持有答案的一部分；测试也随之分裂。

用户视角：模型偶尔看到「失败文本 + 成功标记」这种自相矛盾的结果；维护者改一个工具的结果组装要同时动三处。

## Solution

让 `Tool` **声明**自己的结果需要什么，并**自己产出**成败与文本。

`Tool::run` 统一为接收 `(Message history, ToolCall, 已解析参数)` 并返回 **Tool outcome**（文本 + 成败）。工具结果因此只有一个来源：工具自己。

- 其余工具不关心 history，继续用现有构造器写 `Fn(参数) -> Result<文本, 错误>`，由构造器适配成新签名；它们的调用点一行不改。
- `todo` 用新构造器声明自己需要 history，在闭包里调现有的 replay 产出完整清单与成败。
- runner 的 `build_result` 不再有名字分支，成败直接取 outcome；调度失败（未知工具、参数非法 JSON）也变成失败 outcome，与工具业务失败在模型看来同形。
- 失败文本统一大写 `Error:` 前缀；`todo` 的失败仍在其后附完整清单。

**对外可见行为只有一个变化**：失败行的前缀从小写 `error:` 变成 `Error:`。工具结果的内容（`todo` 的完整清单、一行 `next:`、成功 `list` 的 `match:`）、三态 marker、`done/total`、事件字段、wire 形状全部不变。

## User Stories

1. 作为模型，我想任何工具的结果都来自该工具自己的执行，以便不必猜测「这条结果是不是被 runner 改写过」。
2. 作为模型，我想工具失败时看到的文本与成败标记一致，以便不会把失败当成成功继续往下走。
3. 作为模型，我想 `todo` 失败时仍看到完整清单，以便不用额外调一次 `list` 就能修正 id。
4. 作为模型，我想所有工具的失败行都有同一个前缀，以便一眼识别失败。
5. 作为维护者，我想在工具工厂里就能看到「这个工具的结果从哪来」，以便不用去 runner 里找特判。
6. 作为维护者，我想 `slimcode-core` 的运行时循环不再出现任何具体工具名，以便新增工具时不必修改循环。
7. 作为维护者，我想工具的结果与成败由一个类型同时承载，以便不可能出现「文本失败、标志成功」。
8. 作为维护者，我想调度失败与业务失败走同一条路径，以便结果消息的构建没有分支。
9. 作为维护者，我想新增工具时默认零成本（写参数闭包即可），以便只有真正需要 history 的工具才付出额外签名。
10. 作为维护者，我想「需要 history 的工具」在构造时就声明，以便读构造点即可知道它的依赖。
11. 作为评审者，我想 interface 的形状能自证依赖，以便不用读实现就能判断某个工具是否越过 History。
12. 作为评审者，我想原先「按名字特判」的代码路径被删除而不是加注释保留，以便下一轮 review 不必再次确认它没被重新引入。
13. 作为测试作者，我想在公开的 runner 接口上断言结果文本与事件成败，以便测试不绑定私有函数。
14. 作为测试作者，我想继续用现有的脚本化 provider 驱动工具批次，以便新测试与既有测试同构。
15. 作为测试作者，我想「同一批次内兄弟调用互不串味」的既有断言继续成立，以便并行语义不因这次改动退化。
16. 作为测试作者，我想构造普通工具时不必关心 history 参数，以便既有 38 处构造点与 7 处直调点只需换一个测试侧 helper。
17. 作为 hook 作者，我想 `pre_tool` 的 skip 契约不变，以便已有扩展继续编译。
18. 作为 hook 作者，我想 `after_tool` 仍收到成标志，以便它继续按成功/失败分支。
19. 作为宿主开发者，我想 Tool 的公开形状改动不触及 SDK / FFI / GUI 的 wire，以便前端与外部集成零改动。
20. 作为宿主开发者，我想 trace 里的工具 span 仍记录成败，以便可观测性不退化。
21. 作为用户，我想失败提示从 `error:` 变成 `Error:` 后仍然可读，以便不因大小写变化困惑。
22. 作为用户，我想这次改动不改变任何工具的实际行为、参数校验与返回内容，以便升级后没有意外。
23. 作为用户，我想 `todo` 的三态 marker 与完整清单与之前逐字一致，以便面板与历史记录可比。
24. 作为维护者，我想 ADR-0032 的 D3 被就地改写为「工具声明依赖并自产 outcome」，以便决策与代码同步而不用翻两份文档。
25. 作为维护者，我想开发文档里「runner 渲染结果」的描述改成「工具自产结果」，以便新人读到的是现状。
26. 作为维护者，我想术语表里有 Tool outcome 这个词条，以便后续讨论不再出现 `ToolReply` 这类临时名。
27. 作为维护者，我想这次改动先做加法（新增类型与构造器）再删旧形式，以便每个中间态都能编译通过、门禁可跑。
28. 作为评审者，我想最终 diff 里 `ToolReply` 与名字特判都不存在（无别名、无兼容分支），以便 interface 是诚实的。

## Implementation Decisions

**Tool outcome 类型。** 在 core 的运行时模块中新增公开类型 `ToolOutcome { text: String, ok: bool }`，作为一次工具调用的唯一结果值。它承载「模型读到的文本」与「这次调用是否成功」——两件事从此不可分离。`todo` 现有的 `ToolReply` 被提升并删除，不留别名、不留转换函数。

**`Tool::run` 统一签名。** 字段类型变为接收 `(&[AgentMessage], &ToolCall, Value) -> ToolOutcome` 的 `Send + Sync` 闭包。传 `&ToolCall` 而不是只传 id，是因为结果构造需要 call id 把 replay 停在本调用（同批次兄弟调用不得串味），而 call id 属于调用、不属于参数。

**两个构造器，一个 interface。**
- `Tool::new` 保持现有签名（参数闭包返回 `Result<String, String>`），内部适配：`Ok` → 成功 outcome，`Err` → 失败 outcome，文本加上统一前缀。适配把「旧形状」收敛在构造器里，**既有 38 处构造点与全部测试一行不改**。
- 新增 `Tool::with_history`，接收 `(&[AgentMessage], &ToolCall, Value) -> ToolOutcome` 的闭包。只有 `todo` 用它。不引入 `ToolRun` 枚举，不让构造点二选一写分支。

**`dispatch` 返回 outcome，不再返回 `Result`。** 未知工具名、参数 JSON 非法这两种调度失败，直接合成失败 outcome（`ok: false`，文本为 `Error: …`）。因此 `build_result` 里没有 `Result` 需要解释，也没有工具名需要识别。

**接受的收窄：** 参数 JSON 非法时，`todo` 的失败 outcome 不再附完整清单（调度层先于工具失败，工具闭包根本没被调用）。合法 JSON 内的校验失败（未知 action、缺字段、未知 id）仍走 `tool_result`，仍附完整清单。这是本次唯一一处信息量减少，且只影响模型发出畸形 JSON 的情形。

**`build_result` 只剩一件事。** `ok` 与 `text` 都取自 outcome；`ToolStart` / `ToolResult` 事件的字段与顺序不变；`after_tool` 阶段仍收到同一个 `ok`。runner 中移除对 `todo` 的具名分支，`slimcode-core` 的运行时不再出现任何具体工具名。

**`pre_tool` 的 skip 契约不变。** `ToolDecision::Skip` 仍携带 `Result<String, String>`；它在唯一消费点被转成 outcome。hook 的作者面不变（ADR-0031 的决策不被这次改动牵动）。

**`todo` 的闭包自产结果。** `run` 不再返回 `"recorded"`；它解析参数，成功则用 replay 生成 outcome，校验失败则把错误交给同一个 replay 入口，从而同时得到失败标志与完整清单。

**trace 的成败来源。** 工具 span 上的 `ok` 属性改读 outcome，语义不变：失败即 `false`。

**失败前缀统一。** 全部工具失败文本改为 `Error: <原因>`；`todo` 的失败文本为 `Error: <原因>` 换行接完整清单。`tool_result` 内部不再写小写前缀。

**文档与术语。** ADR-0032 D3 就地改写：从「runner 按名字认工具并渲染结果」改为「工具声明依赖 history 并自产 outcome」，并说明 `ToolOutcome` 取代 `ToolReply`；D1/D2/D4–D9 不动。`docs/development.md` 的 Todo 小节里「由 runner 生成结果文本与 `ok`」与 `error:` 的措辞同步改。术语表新增 **Tool outcome**，`_Avoid_` 列出 `ToolReply`、tool result tuple 一类旧称。不改 GLOSSARY 中 **ToolDecision** / **Tool batch** 的定义。

**零 wire 改动。** 不新增事件、不改 `AgentEvent` / `SdkEvent` / FFI / GUI wire / 前端联合类型；SDK 与 FFI 的 golden 快照预期不变（若某个 golden 里恰好存了失败行文本，只允许前缀大小写这一处改动）。

## Testing Decisions

**测试的 seam 取 runner，而不是私有函数。** 全部新断言都从公开的 `AgentRunner::run` 出发，用脚本化 provider 产出一条带工具调用的 assistant 消息：断言模型侧收到的工具结果消息文本、以及 `AgentEvent::ToolResult` 的 `ok`。这是现有工具结果测试已经在用的最高 seam，不新增缝。

**构造器单独一条低 seam 断言。** 适配器（`Tool::new` 把 `Result` 折成 outcome）与声明式构造器（`Tool::with_history` 确实拿到 history 与 call）各有一条直接调用闭包的单元测试——它们测的是 `Tool` 这个值的 interface，而非 runner 的内部步骤。测试里用一个小 helper 把 `(tool, args)` 组装成「空 history + 合成 call」，生产 API 不为此开后门（不新增 `Tool::execute`）。

**要断言的行为清单：**
1. 普通工具成功：结果文本原样，`ok == true`。
2. 普通工具失败：文本以 `Error: ` 开头，`ok == false`（原来是 `Error: `，保持不变但改由 outcome 承载）。
3. 未知工具名：失败 outcome，文本带名字，`ok == false`。
4. 参数 JSON 非法：失败 outcome，文本指出该工具参数非法，`ok == false`。
5. `todo` 成功：完整清单 + 一行 `next:`，`ok == true`。
6. `todo` 未知 id：`Error: unknown Todo id N` 换行接**未变的完整清单**，`ok == false`（这条同时锁住「成败与文本同源」）。
7. `todo` 校验失败：`Error: bad arguments` 换行接完整清单，`ok == false`，且不带上一笔 `list` 的 `match:` 注解。
8. 同批次兄弟调用互不串味：既有断言保持通过（并行语义未变）。

**既有测试的迁移方式。** 现成断言里所有小写 `error:` 前缀改为 `Error:`（共 8 处），`todo` 的直接 `run` 调用改走测试侧 helper。断言结构不变——测的是同一个可见行为，只有前缀和调用形状变。

**prior art。** `core` 的脚本化 provider 工具结果测试、`todo` 的结果文本 case table、`app` 的工具工厂测试都是同类写法，新测试照此排列即可。

## Out of Scope

- 不改 `todo` 的 replay / 窗口 / projection / 三态 marker / Todo snapshot 语义。
- 不改 `pre_tool` / `after_tool` / 其余七阶段管线的契约（ADR-0031）。
- 不给 `Tool` 增加其他扩展点：不加 `kind` 枚举、不加元数据字段、不加「是否并行安全」标记。
- 不改 `dispatch` 之外的调度语义：并行线程模型、完成顺序、模型顺序入历史全部保持。
- 不碰 GUI 宿主、`SessionSnapshot`、前端 `TodoPanel`、SDK 公开面与 FFI 导出。
- 不为工具结果新增跨语言或跨进程契约；不为这次改动新增 golden 快照。
- 不改 `slimcode-app` 的 `todo` 重导出面（`ToolReply` 从未在其中）。

## Further Notes

**迁移顺序（expand → migrate → contract）**，每个中间态都必须能编译并跑测试：

1. **expand**：新增 `ToolOutcome` 与 `Tool::with_history`，`Tool::run` 换签名、`Tool::new` 加适配；此时 `todo` 仍走旧特判，行为不变，测试全绿。
2. **migrate**：`todo` 换用新构造器自产 outcome；`dispatch` / `build_result` / trace 改读 outcome，删除具名分支；测试入口换成测试侧 helper，8 处前缀断言改大写。
3. **contract**：删除 `ToolReply`；ADR-0032 D3、`docs/development.md`、`GLOSSARY.md` 同步；跑全量门禁。

**两个实现风险点。** 并行路径里 `dispatch` 需要 `&state.messages`：scoped 线程只借用不修改，`build_result` 在其后调用，借用检查可通过，但要确认没有跨 scope 持有。`ToolOutcome` 需可跨线程传递（`String` + `bool`，天然满足）。
