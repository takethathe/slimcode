# 是否消除 slimcode-core 对 todo tool 的具名特判

Label: wayfinder:grilling
Type: grilling
Status: resolved
See also: [是否把启动期 frozen options 装配归一](02-startup-frozen-options-boundary.md)

## Question

ADR-0032 D3 deliberately gives `Tool::run` only the call arguments, not Message history. As a result the `todo` tool's result text and success flag are replayed from history by `crates/core/src/todo.rs::tool_result`, and `crates/core/src/agent.rs::build_result` overwrites the generic result when `tc.name == crate::todo::TOOL_NAME`. `crates/app/src/tools.rs` discards the `"recorded"` string its `run` returns. `slimcode-core` therefore names one concrete tool, assembly of `text` + `ok` is spread over three modules, and the tests are split between `todo.rs`, `agent.rs` and `tools.rs`. The review's motivating bug ("unknown id still reported success") was already fixed in `f53344c`.

Decision to resolve: under the hard constraint "no in-memory Todo mirror", is this named special case worth removing at all?

Lock these boundaries with the answer:

- If kept: where the reason is recorded so a future reader does not reopen it (an ADR-0032 D3 note versus an in-place comment), and whether the success/failure assertions now have one test surface.
- If removed: who owns result assembly. Evaluate at least "change `Tool::run` to receive history" and "let a seam-side adapter supply the result", and enumerate what each touches — `dispatch`, the eight tool factories, `Send + Sync` (ADR-0010 D2) and the existing tests. Say explicitly which ADR would have to be revised.
- Deletion test: removing the `if` in `build_result` — does the complexity disappear or merely move? Name the gain as locality, leverage, or an interface that stops lying.

Produce one locked decision suitable for `/to-spec`. No code, no spec, no commit.

## Answer

**Decision: replace the named special case with a declared, history-aware tool run that returns a `ToolOutcome`.**

Locked shape:

1. **Tool outcome is a first-class value.** `todo::ToolReply { text, ok }` is lifted to `slimcode-core::agent::ToolOutcome { text: String, ok: bool }` and `ToolReply` is deleted with no alias. One type, not two. `ok` is decided by the tool, never inferred from a `Result` variant.
2. **`Tool::run` has one signature.** `run: Box<dyn Fn(&[AgentMessage], &ToolCall, Value) -> ToolOutcome + Send + Sync>`.
   - `Tool::new(name, description, parameters, f)` keeps its old `Fn(Value) -> Result<String, String>` parameter and adapts it: `Ok(body)` becomes `{ text: body, ok: true }`, `Err(err)` becomes `{ text: format!("Error: {err}"), ok: false }`. The 29 test construction sites do not change.
   - `Tool::with_history(name, description, parameters, f)` takes `Fn(&[AgentMessage], &ToolCall, Value) -> ToolOutcome + Send + Sync`; `todo` is its only user.
   - No `ToolRun` enum: one field, one dispatch path.
3. **`dispatch` returns `ToolOutcome`.** Unknown tool and invalid arguments also become `{ ok: false, text: "Error: …" }`, so `build_result` has no tool-specific branch at all — `ok = outcome.ok; content = outcome.text`. The tracer records `outcome.ok`.
4. **`todo` owns its result.** The factory uses `Tool::with_history`; the closure parses the action, then calls the todo fold (`tool_result`, now returning `ToolOutcome`) on success, or produces `Error: <reason>` **plus the full current list** on failure. `tool_result`'s `error` parameter disappears; `stop_at` stays the call id.
5. **Failure text contract.** Every failure reaches the model as `Error: <reason>` (capital E), and `todo` failures append the full current list on following lines. This is a deliberate, user-approved change from `error: …`; `ToolResult.ok` stays `false` in both cases.
6. **Semantics preserved.** Parallel and serial dispatch pass the history as it stands at batch time — the assistant message carrying all calls is in it, this batch's results are not — so the `stop_at` fold keeps each result honest and sibling calls in one batch still cannot see each other. `Send + Sync` stays (ADR-0010 D2); `AgentMessage` is plain data and already `Sync`.
7. **Tests.** The 8 direct `(t.run)(args)` call sites get a test-side helper that builds a `ToolCall` and calls `(t.run)(&[], &call, args)`; no `Tool::execute` production API is added. `app/tools.rs`'s `"recorded"` assertion becomes an `outcome.text` / `outcome.ok` assertion; `agent.rs:1449` and the `todo.rs` failure-text assertions move to the `Error:` prefix.
8. **Docs.** ADR-0032 D3 is revised in place (D1/D2/D4–D9 untouched): the runner no longer recognises a tool name; a tool declares it needs history and returns its own outcome, and the fold still lives in `slimcode-core` so the panels and the tool share one derivation. `docs/development.md`'s `error: …` line and its `Tool { spec, run }` description are updated. No new `GLOSSARY.md` term is needed; `ToolOutcome` is a type, not a domain concept.

Acceptance for `/to-spec`:

- `crate::todo::TOOL_NAME` appears nowhere in `crates/core/src/agent.rs`.
- `build_result` contains no branch on a tool name.
- `Tool::new`'s 29 construction sites are unchanged; only the 8 direct-call sites change.
- `todo` failure text is `Error:` plus the full list and `ToolResult.ok == false`.
- Parallel and serial produce the same result text for the same history.
- `cargo fmt --all --check`, clippy `-D warnings`, `cargo test --workspace` green.

Deletion test: removing the `if` in `build_result` genuinely removes complexity — the kernel no longer knows any tool, and `text`/`ok` are produced together by the tool. The gain is locality (one owner for the outcome) and an interface that stops lying, not a relocation.

## Comments

- 2026-11-10: 用户确认按推荐裁剪、本图只出决策清单。核查事实：`crates/core/src/agent.rs:801-814` 按 `TOOL_NAME` 硬判并用 `reply.ok` 覆盖；`crates/app/src/tools.rs:43` 的 `run` 返回 `"recorded"` 后丢弃；`crates/core/src/todo.rs:423-449` `tool_result` 返回 `ToolReply { text, ok }`。`Tool` 是 struct 不是 trait（`agent.rs:48-55`），`run: Box<dyn Fn(Value) -> Result<String, String> + Send + Sync>`，`dispatch` 在 `agent.rs:204-213`。测试分裂于 `core/todo.rs:730-851`、`core/agent.rs:1449-1482`、`app/tools.rs:98-118`。ADR-0032 D3（`:61-75`）明确「run 只见参数不见 history」为有意取舍。
- 2026-11-12: 两轮 grilling 收口。根因不是「core 按名字认 tool」，而是 `Result<String, String>` 把 `ok` 与 `text` 压成一体：`Err` 必然渲染成 `Error: …`，而 todo 的失败要输出小写 `error: …` 加完整清单，所以只能由 runner 事后覆盖、才必须按名字认它。用户选择换 outcome，并允许失败文本统一成 `Error:`。四个实现层选择全按推荐：单一签名 + `Tool::new` 适配（不引入 `ToolRun` enum）、失败保留完整清单、`ToolReply` 提升为 `ToolOutcome`、ADR-0032 D3 原地修订。`dispatch` 统一返回 `ToolOutcome`（unknown tool / invalid args 也是失败 outcome），8 处直调 `run` 的测试改走测试侧 helper，不新增 `Tool::execute`。并行语义经核实不变：`tool_result` 的 fold 只看 assistant message 的 `tool_calls`，本批 assistant message 已在 history，本批结果未入，`stop_at` 到 call id 即可，与现状一致。
- 2026-11-12: `/to-spec` 落盘 `.scratch/tool-outcome/spec.md`（`Status: ready-for-agent`），并登记到 `docs/index.md`。spec 只写决策，不含文件路径；新增两处本次才明确的实现取舍：调度失败（未知工具 / 参数 JSON 非法）也走失败 outcome，其中畸形 JSON 时 todo 不再附完整清单（本次唯一信息量收窄）；`ToolDecision::Skip` 仍携 `Result<String, String>`，在唯一消费点转 outcome，hook 作者面不变。
- 2026-11-12: `/implement` 完成 `.scratch/tool-outcome/spec.md`。core 新增 `ToolOutcome { text, ok }`（`success` / `failure` / `from_result` 三个私有构造）、`ToolRunFn` 类型别名（clippy `type_complexity` 促使成形；刻意不叫 `ToolRun`，避免与锁定形状第 2 条禁止的 enum 混淆）、`Tool::with_history`；`Tool::new` 改为委托并适配旧 `Fn(args) -> Result<String, String>`（38 处构造点一行未动）。`dispatch(tools, history, tc)` 返回 outcome，未知工具与畸形 JSON 直接合成失败 outcome；`build_result` 只剩 `ok = outcome.ok` 一行语义，core 运行时不再出现 `TOOL_NAME`；两条派发路径的 trace 都改读 `outcome.ok`。`todo` 改用 `with_history`，`tool_result` 返回 `ToolOutcome`，`ToolReply` 与只取文本的 `tool_result_text` 一并删除（无别名）。失败前缀统一 `Error: `。测试：core 新增构造器级两条 + 未知工具/畸形 JSON 两条 + todo 成功一条，`files.rs` / `app/tools.rs` 的直调点改走测试侧 helper（`run` / `ok` / `err`，8 处 `error:` 断言改大写）；devshot 无关。改后 `cargo fmt --all --check` 通过、clippy JSON 流 0 warning / 0 error、core lib 138 passed / 0 failed；`cargo test --workspace` 曾完整跑过一次 37 个目标 905 passed / 0 failed（含 4 个 tmux 用例）。收尾时同机另一个项目共用 `/Users/takethat/.cargo/build` 重编译，把 `target/debug/slimcode` 重建成本机 tmux pane 内不可 exec 的新二进制（停在 `_dyld_start`；同一 pane 里 `/bin/echo` 正常、把该二进制直接作为 pane 命令也能正常画出 TUI），此后 4 个 tmux 用例反复超时在「header not shown」。这是环境限制，与本次代码路径无关：手工复现了「pane 内交互式 bash 无法 exec 刚编译的二进制」，重签名亦不解决。期间试过给 harness 加 shell 提示符握手与稳定等待（一度 4/4 通过），确认不是根因后已全部撤回，`crates/cli/tests/tui_smoke.rs` 保持与 HEAD 一致。除这 4 个 tmux 用例外，workspace 其余目标每轮均全绿；后续若需稳定门禁，可考虑让 `launch()` 用 `respawn-pane` 把二进制直接交给 tmux 服务端启动。

**对照锁定形状的偏差（spec 与 ticket 的验收基准保持原样，不改写；偏差记在这里）：**
1. 第 8 条写「D1/D2/D4–D9 untouched」，实现仍改了 ADR-0032 D2 两句：`error: …` → `Error: …`（第 5 条锁定「Every failure reaches the model as `Error: …`」，不改会让 ADR 与代码矛盾）；「the tool itself only validated the arguments」→「the tool's own outcome carries both halves」（旧句在新设计下已不成立）。另外 `## Consequences` 里「The core runner special-cases exactly one tool name」同步改为「no tool name is special-cased」——该句不在 D1–D9 内，属 AGENTS.md 改动流程第 5 步的文档同步。
2. spec 写 `Skip` 在「唯一消费点」转 outcome，实际两条派发路径各有消费点（并行预填 `agent.rs:1019`、串行 match `agent.rs:1113`）；转换逻辑本身只有 `ToolOutcome::from_result` 一处，hook 作者面未变。
3. spec 说「对外可见行为只有一个变化：失败前缀」。另有一处：被 `pre_tool` hook `Skip` 的 `todo` 调用，旧代码仍会在 `build_result` 里按名字 replay（忽略 hook 的结果文本），新代码直接采用 hook 的文本。这是「runtime 不认工具名」的必然结果，也让 hook 的决定真正生效；spec 未记录，属第二处可见变化。
4. 第 2 条锁定 `run: Box<dyn Fn(...) -> ToolOutcome + Send + Sync>`，实现抽成 `ToolRunFn` 类型别名（clippy 要求），字段仍是一个闭包形状、一条派发路径。
