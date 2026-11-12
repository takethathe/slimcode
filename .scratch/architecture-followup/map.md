# 架构报告剩余候选路线图

Label: wayfinder:map
Status: complete

## Destination

Resolve the remaining candidates of the 2026-11-10 architecture review into a locked decision list that can be handed straight to `/to-spec`: record which frictions are already gone or deliberately not pursued (with evidence), and lock the ones still worth acting on so no re-investigation is needed. This map produces decisions only — no implementation, no spec, no commit.

## Notes

- Domain: module boundaries in slimcode (module / interface / implementation / depth / seam / adapter / locality / leverage / deletion test / interface is the test surface). Vocabulary: `GLOSSARY.md`; decisions: `docs/adr/`. This map introduces no new domain term, so `GLOSSARY.md` is not edited.
- Every session reads `AGENTS.md`, `docs/agents/issue-tracker.md` (Wayfinding operations) and `docs/agents/domain.md` before claiming a ticket. Frontier = open, unblocked, unclaimed files under `issues/`; `Status: open` means unclaimed. The map is an index, not a store: a decision lives only in its ticket.
- Fact baseline: HEAD `c3ddcd8` (`refactor(todo): derive both Todo panels from one projection seam`). The review HTML lives in a temp directory (`/var/folders/r9/.../architecture-review-20261110-113729.html`) and may vanish; the C1–C5 gist and the verification against current code are captured in this map and in the two tickets.
- Background (already walked, not part of this map): C1 landed in `c3ddcd8` — `slimcode-core::todo::project` is the single derivation seam, the TypeScript window mirror and its case table were deleted, ADR-0032 D6 was revised in place. That commit also fixed C2's functional defect.
- Local only: `AGENTS.md` makes `git commit` the end of the line and forbids touching the remote. On this local-markdown tracker, do not create or push `research/<name>` branches; any research findings belong in the ticket's `## Answer`.
- Language: conversation in Chinese; code, comments and commit messages in English. Ticket bodies are English, `## Comments` may be Chinese (as in `.scratch/todo-projection/`).
- File scope: this map writes only `.scratch/architecture-followup/` and one registration row in `docs/index.md`.

## Decisions so far

- [是否消除 slimcode-core 对 todo tool 的具名特判](issues/01-tool-result-assembly-boundary.md): 换掉名字特判——`Tool::run` 统一收 `(history, call, args)` 并返回 `ToolOutcome { text, ok }`；`Tool::new` 适配旧签名（29 处测试不动），`dispatch` 与 `build_result` 无分支；失败统一 `Error:` 前缀加完整清单；ADR-0032 D3 原地修订。
- [是否把启动期 frozen options 装配归一](issues/02-startup-frozen-options-boundary.md): 收敛。CLI 内新增 `frozen_session_options(cwd, home, config, skills)` 基座，owns ADR-0022 D5 的冻结规则；两处装配只留差异（one-shot 的 `with_persist(false)`、interactive 的条件 `with_session_id` / `with_provider` + `with_tools`）；删 `one_shot_options`，不保转发包装；只测基座，不写跨路径等价断言、不加源码扫描断言、不给 SDK 加 options 访问器；GUI host 的 options 构造排除在外。

## Not yet specified

No fog left: both tickets are resolved and both decisions are ready for `/to-spec`. The map's destination — a locked decision list, no implementation — is met.

## Out of scope

- C2 "Todo 刷新时机缺 locality", remaining structural part: the functional defect was fixed in `c3ddcd8` — GUI batch-level `pending.some(message | compacted | turn_finished)` plus an independent `todoRequestSeq`; CLI triggers `Message` / `TurnFinished` / `Compacted`; App-level tests cover arbitrary event batches and late older snapshots. Only "not extracted into one deep module" remains, with no functional gain. Ruled out by the user's "没必要可以不做".
- C5 "CLI adapter 的第二份 Message history": the review itself marks it Speculative and requires evidence of a sync defect. `crates/cli/src/tui.rs:843` reseeds from `session.messages()` at the start of each turn; no test or defect record shows divergence, and ADR-0014 D2 (amended) together with ADR-0022 D2 make CLI-owned state a deliberate design. Not reopened without evidence.
- Any implementation, spec write-up or commit. The destination is a decision list. The locked specs `.scratch/todo/spec.md` and `.scratch/todo-projection/spec.md` stay untouched.
