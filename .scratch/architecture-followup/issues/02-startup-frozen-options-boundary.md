# 是否把启动期 frozen options 装配归一

Label: wayfinder:grilling
Type: grilling
Status: resolved
See also: [是否消除 slimcode-core 对 todo tool 的具名特判](01-tool-result-assembly-boundary.md)

## Question

`crates/cli/src/main.rs::one_shot_options` and `crates/cli/src/tui.rs::open_session` each rebuild `AgentSessionOptions` from the resolved startup config. Five builder lines (home / base_url / model / api_key / cache) are byte-identical; the sixth (`with_skills`) differs only as `to_vec()` versus `clone()`. The real differences are one-shot's `with_persist(false)` and interactive's conditional `with_session_id` / `with_provider` + `with_tools`. ADR-0022 D5 requires config to be frozen at its startup-resolved values, yet only `main.rs:787-802` asserts this for one-shot: the interactive path has no equivalent test and no test asserts the two paths are equivalent. ADR-0021 D1 / ADR-0022 D1 sanction the SDK↔CLI composition mirror, so there is no ADR conflict here.

Decision to resolve: is it worth introducing one CLI-internal frozen-options adapter that owns the freezing rule and those five lines, leaving the two startup paths to pass only their differences?

Lock these boundaries with the answer:

- If yes: the helper's interface shape (differences as parameters or as two entry points), whether it stays in `crates/cli` or moves down to the SDK, and whether a single "both paths freeze the same config" test surface is added. State how the SDK↔CLI composition mirror stays intact.
- If no: say whether two explicit builders with genuinely differing fields are the desired locality, and whether the missing interactive freeze assertion should be added separately or closed together with this decision.
- Deletion test: deleting one builder — does the complexity actually concentrate, or is it seven lines moved elsewhere? If it is only moved, do not consolidate.

Produce one locked decision suitable for `/to-spec`. No code, no spec, no commit.

## Answer

**Decision: consolidate.** One CLI-internal frozen-options base owns ADR-0022 D5's freezing rule; the two startup paths pass only the differences that are genuinely theirs. The base stays inside `crates/cli` and the SDK is not touched.

Deletion test outcome: deleting the base does not concentrate anything — the six builder lines reappear in both assembly points, and the interactive path's freeze assertion loses its only home. Keeping it concentrates one rule in one place with one assertion site.

### Interface

- One `pub(crate)` function in a new CLI module, `frozen_session_options(cwd, home, config, skills)` returning an `AgentSessionOptions` that already carries the pinned cwd, home, base URL, model, API key, cache flag and skills snapshot.
- `skills` belongs in the base: ADR-0022 D5 freezes skills at session creation for the same reason it freezes config. The base takes a slice so the interactive path keeps its owned `Vec` for the TUI adapter.
- Call sites add only their own extras: the one-shot `with_persist(false)` (ADR-0009 D5); the interactive path the conditional `with_session_id` and `with_provider` / `with_tools`.
- `one_shot_options` is deleted, not kept as a forwarding wrapper: after the base exists it would be a two-line Middle Man whose name no longer adds meaning.
- The module is new rather than reusing the argv-parsing file, so "how a session's frozen options are built" is one named place instead of living inside `main.rs` alongside argv and mode selection.

### Testing

- The base is the test surface: one test asserts the six frozen values from a known config, and the one-shot's own test keeps asserting `persist == false` where that flag is set.
- No "both paths are equivalent" test is added: equivalence is structural (a single construction site), so a second assertion would only restate the call graph.
- No source-scanning guard against call sites hand-writing the builder chain.
- No SDK accessor is added to observe the interactive session's frozen options. That accessor was the only way to assert the freeze on the interactive path before this decision, and it would have widened the SDK face for a CLI-internal concern.

### Boundaries kept

- ADR-0021 D1 / ADR-0022 D1 stay intact: the CLI still composes the overrides and hands them to the SDK, which keeps resolving its own defaults independently — the composition mirror is untouched, because the base only consolidates within the CLI.
- GUI host option assembly stays out: another crate, conditional construction, and it would drag the CLI's `ProviderConfig` concept across a crate boundary.
- ADR-0022 D5 needs no rewrite: the rule itself is unchanged, only its home becomes literal.

## Comments

- 2026-11-10: 用户确认按推荐裁剪、本图只出决策清单。核查事实：重复为 `main.rs:148-152` 与 `tui.rs:271-275` 五行逐字相同；`main.rs:153` 是 `skills.to_vec()`，`tui.rs:276` 是 `skills.clone()`。差异：`main.rs:147` `with_persist(false)`、`tui.rs:277-283` 条件 `with_session_id` / `with_provider` / `with_tools`。冻结规则见 ADR-0022 D5（`:87-90`）。已有断言只有 `main.rs:787-802`；`crates/cli/tests/architecture.rs` 的 10 条测试全是依赖矩阵文本断言，与此无关。GUI host 的 `build_options`（`controller.rs:635-659`）是条件式构造，不属于这次收敛。
- 2026-11-12: 用户「下一个 grill」，本张 claim 并 resolve。新增核查：交互侧本来已单点，`open_session`（`tui.rs:262`）是唯一装配函数，调用点只有 `TuiSession::new`（`tui.rs:388`）与 `TuiSession::open`（`tui.rs:433`，`/new` 与 load 共用），所以重复恰好是两处装配而非两个 builder。逐字相同实为 6 行（含 `new(Some(cwd))` 与 `with_skills`）。测试面不对称是关键：`tui.rs:1177` 的 `Fixture::handler()` 已能用 `SessionDeps` 注入 fake provider + tools 无终端跑 `open_session`，但 `AgentSession` 不暴露 options，交互路径要断言冻结只能给 SDK 加访问器——与 ADR-0021 D1「SDK 只为 CLI 需要长出能力」相冲，故决策取「收敛成基座」而非「不收敛 + 另补断言」。用户四项全按推荐（收敛 / 返回基座 / cli 新模块 / skills 进基座），追加三项亦全按推荐（删 `one_shot_options` / 只测基座 / 排除 GUI host）。
- 2026-11-12: `/to-spec` 落盘 `.scratch/frozen-options/spec.md`（`Status: ready-for-agent`），并登记到 `docs/index.md`。spec 只写决策，不含文件路径；测试面定为两条既有 seam——基座函数（值级，断言六个冻结值 + skills 快照是副本）与 one-shot 路径（路径级，复用既有会话创建注入点捕获 options，断言 `persist == false` 且冻结值到达会话创建）；交互路径不写等价断言、不加 SDK 访问器、不加源码扫描断言。
- 2026-11-12: `/implement` 落地。新增 `crates/cli/src/session_options.rs`，`pub(crate) fn frozen_session_options(cwd, home, &ProviderConfig, &[Skill]) -> AgentSessionOptions` 收六个冻结值与 skills 快照（收切片、内部 clone，交互路径保住自己的 `Vec` 给显示适配器）。两条启动路径改调基座：one-shot 追加 `with_persist(false)`（`one_shot_options` 已删，未留转发包装）；交互式在基座上条件追加 `with_session_id` 与注入的 `with_provider` / `with_tools`。测试按 spec 的两条 seam：基座函数断言六个冻结值与 skills 是副本（`cache` 用 `with_cache(false)` 构造，与两处默认值都相反，删掉该字段会红），one-shot 路径复用既有 create 注入点断言 `persist == false` 且冻结值到达会话创建。另做的两处判断，记为偏差：基座测试额外锁住「路径差异项保持未设」（`persist` 为默认、`session_id` / provider / tools 为空），把 User Story 9「基座里没有路径开关」变成断言；原 `one_shot_never_persists_a_session` 因断言面扩大改名为 `one_shot_creates_a_frozen_non_persisting_session`。`docs/development.md` 的 CLI 模块清单新增 `session_options` 条目，两条启动路径描述改指向基座；ADR-0022 D5 未动。
- 2026-11-12: 门禁：`cargo fmt --all --check` 通过；clippy JSON 流 0 warning / 0 error；`cargo test --workspace` 37 个目标 901 passed，唯一失败是 `tui_smoke` 的 4 个 tmux 用例（30.04s，全部停在 "header not shown"，发生在任何断言之前）。复核过这是本机环境问题、与本次改动无关：同一 pane 里 `bash --noprofile --norc -i` 能把命令行回显出来，但 bash exec 刚链接出来的 `target/debug/slimcode` 会卡在 `_dyld_start`（`sample` 可复现），直接执行同一二进制则 `--help` 正常退出 0；本轮还试过预热二进制、重启 tmux 服务端，均无效。
