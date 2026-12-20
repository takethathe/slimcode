# slimcode 开发文档

> 本文件记录架构、设计决策、构建与测试方法。随代码变更同步维护。

## 构建

```bash
cargo build
```

## 测试

```bash
cargo test
```

全量测试包含 `crates/cli/tests/tui_smoke.rs` 的真实终端冒烟（无 tmux 时自动跳过）。测试给每个 pane 显式指定干净的 bash，不依赖个人 `~/.tmux.conf`；本地 mock SSE 端点需要直连，若环境设了 HTTP 代理，跑测试时先 `env -u HTTP_PROXY -u HTTPS_PROXY -u ALL_PROXY`。

`cargo test` 不跑 doctest：7 个 crate 的 `[lib]` 都设了 `doctest = false`。这些 crate 没有可运行的文档示例（说明与示例在 `docs/` 里），而 rustdoc 每次运行都要为每个 lib 目标重新编译并执行一个新的 doctest 二进制；需要时仍可显式跑 `cargo test --doc`。

集成测试每个 crate 只有一个二进制：`tests/*.rs` 用 `#[path]` 挂成 `tests/integration.rs` 的模块（各 crate 的 `[package]` 里 `autotests = false` + 单个 `[[test]]`）。每链接一个测试二进制就要付一次首执行准入校验（见下节），文件一多这项开销就反压过测试本身；`common` 随之只有一个实例，它里面的 `ENV_LOCK` 才是真正的进程级锁。**新增测试文件必须登记进该 crate 的 `tests/integration.rs`**，不登记就不会跑。

**测试构建默认使用 `debug = "line-tables-only"`。** 保留文件、行号和堆栈定位，去掉完整变量调试信息；本机独立冷编译基准从 24.0–24.6s 降至 20.0s，12 个测试二进制从约 133.5MB 降至 128.5MB，收益随机器和缓存变化。需要检查局部变量时用 `CARGO_PROFILE_TEST_DEBUG=2 cargo test` 临时覆盖。

**排障：测试慢在新二进制的首执行。** 症状是 libtest 自报 `finished in 0.0x s`、进程墙上时间却是几十秒，而同一个二进制第二次运行只要 `0.02s`。原因是 macOS 会对**新链接出的**可执行文件做一次首执行准入校验（`syspolicyd` → `XprotectService` + 证书吊销查询）。若校验服务队列或网络异常，单次校验可能拖延几十秒。不要同时运行多个 Cargo 构建/测试，它们会争用 target 锁并放大扫描排队；先重跑确认是否仅为首次校验。若持续复现，再检查 `dig +short ocsp.apple.com` 是否解析到非 Apple 网段、网络是否让该域名快速失败，不要为此关闭 Gatekeeper 或 XProtect。

## 格式化与静态检查

```bash
cargo fmt --all
# 可选：验证格式化状态（不强制）
cargo fmt --all --check
cargo clippy --all-targets --all-features --message-format=json -- -D warnings
```

## 架构

### crate 分层（ADR-0011–0014）

cargo workspace，八个 crate，唯一二进制 `slimcode`：

| crate | 包名 | 职责（对外界面） | 依赖 |
| --- | --- | --- | --- |
| `crates/ai` | `slimcode-ai` | LLM 层：`Message`（wire 消息）/ `Provider` / `ToolSpec` / `Delta` / `FinishReason` / `CancelToken` / `TokenUsage` / wire 模型 | 无 slimcode 依赖 |
| `crates/core` | `slimcode-core` | agent 运行时：`AgentEvent` / `AgentRunner`（借用式 per-run 值：tools/cfg/`&ProviderConfig`/cancel/事件订阅，`run(provider, system, messages)`，ADR-0015 加可选 hook 字段）/ `AgentMessage`(+`to_llm`) / `convert` / `Tool{spec,run}` / `RunConfig` / `StopReason` | → ai |
| `crates/app` | `slimcode-app` | 前端无关应用层：`DisplayItem` / `map_event` / `Renderer` / `usage_summary` / `ContextBuilder`→`Context{system,messages}` / compaction（token 估算 + 阈值 + 摘要执行）/ 会话与输入历史持久化 / skills / context_files / 八工具 / `run_turn` / follow-up 策略（`FollowUpQueue` + `follow_up_when_stopped`） | → ai, core, commands |
| `crates/commands` | `slimcode-commands` | `/` 命令注册表 + fuzzy 预测（纯数据 + 纯函数，无 I/O） | 无 |
| `crates/tui` | `slimcode-tui` | 终端图形库：`RenderItem` / `Effect` / `App`(new/apply/draw/handle_key) / `run(terminal, app, handler)` / `UiHandler` / 组件（theme/markdown/toolcall/footer/text/git） | **无 slimcode 依赖** |
| `crates/cli` | `slimcode` | 唯一二进制 = 总入口，SDK 之上的薄壳（ADR-0022）：argv / 模式选择（one-shot 文本 vs 交互 TUI）/ 终端生命周期 / 配置解析（启动时冻结）/ `/` 命令语义 / 输入历史 / 会话 picker 列表 / 显示适配（`TextRenderer` / `TuiAdapter`）/ 会话对象管理（创建、切换、dispose `AgentSession`）/ 补全与文案 | → 全部（含 sdk） |
| `crates/sdk` | `slimcode-sdk` | 可嵌入 SDK：`create_agent_session(AgentSessionOptions)` → `AgentSession`（`prompt` 同步单飞回合 / `compact_now` 回合外强制压缩 / `subscribe`→Unsubscribe / `abort` 跨线程取消且不等会话锁 / `steer` 跨线程为在途回合并入一条用户消息（下一次 provider 请求或 would-stop 边界送达，进 history / JSONL / `SdkEvent::Message`；队列有界 64，满则显式 `Err`；回合结束时仍未被任何请求取走的 steer 降级进 follow-up 队列） / `follow_up` 跨线程排队一条 follow-up：只在 would-stop 边界被 app 的 `follow_up_when_stopped` 消费，同一回合多跑一次迭代（不进当前请求、不新开回合；同样有界 64、满则 `Err`） / `clear_pending() -> PendingMessages`（一次抽空两个队列并按 push 顺序交还 `steering` / `follow_up`；回合结束时降级的 steer 报在 `follow_up` 下；抽走的文本永不再送达；空对返回空 vec） / `dispose` 先清空两个队列再拒绝后续 `steer` / `follow_up` / `prompt`（一律 `session is disposed`）、取消在途回合并清空监听器 / `messages` / `session_id` / `title` / `usage`）+ `SdkEvent`（Display / Message / TurnFinished / Compacted，回合结束事件在会话状态回填后送达，监听器读到的是本回合结果）；选项可 pin home（`with_home`）、按 id 续会（`with_session_id`），默认八工具绑定会话自己的 `CancelToken`（可取消）；持久化单回合 prompt 复用共享 `run_turn_with_hooks`，会话落为现有 JSONL 日志；CLI 两端都消费它（ADR-0021 / ADR-0022） | → app |
| `crates/ffi` | `slimcode-ffi` | FFI 模块（ADR-0023）：把 SDK 暴露为纯 C ABI 的 `cdylib` + `rlib`（不透明句柄；选项走一个 JSON 对象、事件走扁平 JSON 串；失败 = `NULL`/`-1` + thread-local `last_error`，panic 一律转错误码；返回串由 `free_string` 释放；契约载体是手写头文件 `include/slimcode.h`）。全套 18 个符号已落地（会话 / 事件 / 状态 / 生命周期 / 压缩 / 排队用户输入 steer + follow_up + clear_pending / ADR-0037 新增 prompt_with_system + chat），验收证据是 `crates/ffi/demo/` 的零依赖 Node demo；详见下文「crates/ffi 纯 C ABI」 | → sdk |

重命名（ticket 01）：`crates/agent` → `crates/core`、`crates/common` → `crates/app`。关键依赖反转（ticket 02）：`Provider` trait 与 LLM `Message` 由 `ai` 拥有，`ai` 不再反向依赖运行时。

依赖方向由测试断言（ticket 06，`crates/cli/tests/architecture.rs`）：`ai` 无 slimcode 依赖；`core` → 仅 `ai`；`app` → `ai`/`core`/`commands`；`tui` 无 slimcode 依赖；`cli` → 全部（含 `sdk`：薄壳化后 CLI 消费 SDK 的 `AgentSession`，ADR-0022）；`sdk` → 仅 `app`（ADR-0021）；`ffi` → 仅 `sdk`（FFI 模块是 SDK 之上的薄 ABI 层）；`tui` 源码不得出现 `SessionStore`/`SkillStore`/`Config`。

**SDK 前端服务面（ADR-0039 D4，ticket 02）**：前端所需的会话与配置服务都从 `slimcode-sdk` 取，不再直连 `app` / `commands`：`slimcode_sdk::catalog::SessionCatalog`（`list` / `snapshot` / `title` / `resume` / `delete`，包在 project-scoped `SessionStore` 上的薄 façade，行类型仍是 app 的 `SessionSummary`，快照仍是 `Session`，不造第二套 DTO）；`slimcode_sdk::config`（`load_app_config` / `Overrides` / `ApiKeySource` 等四层解析词汇的原样重导出）；`slimcode_sdk::skills`（`SkillStore` / `SkillScope` / `install` / `prepare_user_prompt` / `complete` / `complete_in`，补全候选同时含命令与技能并保留 `CompletionScope::Gui` 的 `gui_applicable` 过滤）。`TurnEndComponent` / `TurnEndCtx` / `compaction_turn_end` / `noop_turn_end` 与 `SpanRecorder` 也从 SDK 导出，宿主只依赖 `slimcode-sdk` 即可自定义收尾组件或 trace。前端导入切换与架构断言收紧属后续 ticket。

### crates/ai Bailian provider 与 LLM seam

`ai` 拥有 LLM seam（ADR-0011 D1）：wire `Message`（`message` 模块）、`Provider` / `ToolSpec` /
`Delta` / `FinishReason` / `CancelToken`（`llm` 模块）与 `TokenUsage` / wire 模型（`wire` 模块）。
`BailianProvider`（`provider` 模块）实现 `Provider` seam，栈与 serde 容忍清单自 ticket 01/02/05：

- **消息内容 Part**（ADR-0035）：`Part` 有两个变体——`Text { text }` 与 `Image { data_url }`（base64
  data URL，原样存取、不校验 mime/base64、不引入编码依赖）。`Message.parts` 按调用顺序保序，一条
  user 消息可混排文本与图片；`text_content()` 只取文本 part，图片不计入文本 token，压缩估算 /
  title 推断 / context marker 扫描看到的文本与旧版一致。`Part` 由 SDK 与 `Message` / `Role` /
  `AgentMessage` 一同重导出，宿主只依赖 `slimcode-sdk` 即可构造 part 列表；


- **HTTP**：`reqwest 0.13` blocking（features `json` + `blocking` + `rustls`，`default-features=false`）。
  `Provider` trait 是同步 seam，真实阻塞边界收在 provider 内部，不引入 tokio；ticket 02 文档中 `stream` feature
  仅 async 路径需要。响应体按 chunk **增量**读取并**增量**解析（ADR-0019：`read_stream_interruptibly` 每块检查
  `CancelToken`，`wire::SseFramer` 把每个完整 SSE 事件一凑齐就交给 `on_delta`，因此前端在服务端仍在生成时就能
  渲染半截答案）；读取中途取消则直接丢弃残缺尾巴（已流出的 deltas 保留），`chat` 返回
  `Ok(None)` 且不记 `last_usage` / `total_usage`（取消的请求没赚到 token），不再有整段 body 的 salvage
  重解析。阻塞 reqwest 没有 per-read 超时——静默服务器仍由客户端 300s 整体超时兜底；
- **请求**：`stream: true` + `stream_options.include_usage: true`（ticket 05 实测 usage 只在带 `choices: []` 的最终 chunk 出现）；
  工具用 `role: tool` 消息回传结果；声明了 tools 时额外带 `parallel_tool_calls: true`
  （默认开启，见 ADR-0010），`tools` 为空时该字段省略、请求字节与旧版一致；
- **显式上下文缓存**（llm-cache + cache-last-message-mark）：开关位于 `ProviderConfig.cache`
  （默认 `true`，`with_cache(bool)` 建造式 setter，随 `chat` 跨 seam 传递，见 ADR-0016）。
  开启时 system 消息与自尾部扫描到的最后一条「非空文本的 user/assistant/tool」消息都把 `content`
  序列化为单元素块数组 `[{"type":"text","text":"…","cache_control":{"type":"ephemeral"}}]`，
  让「system 前缀」与「完整对话前缀」都交给端点缓存；尾部空文本（assistant 工具调用 / 空 tool 结果）
  跳过并向前找。百炼只在数组形态 content 上接受 `cache_control`，且按 content 块匹配前缀，因此开启缓存时
  **所有非空文本消息一律用数组形态**（唯一差异是是否带 mark），message 从「末尾带 mark」变成「历史不带
  mark」时字节除 mark 外不变、前缀匹配不破（ADR-0016 D6）。关闭缓存时所有消息回到旧的字符串形态，字节与未开启
  缓存的客户端完全一致。`message_to_wire(m, cache)` 处理单条，公开的 `messages_to_wire(msgs, cache)`
  负责尾部扫描并 mark 最后一条可缓存消息；assistant 工具调用空 content、tool 必带 content、空文本省略
  等既有语义不变；工具定义不加 mark（`cache_control` 只加在 content）；
  **多模态扩展**（ADR-0035）：wire mapper 遍历 `parts` 生成块——text part 出 `text` 块、image part 出
  `image_url` 块；只有 user 消息发图片块，其他 role 的 image part 在 wire 边界丢弃（领域模型不校验）。
  含图片的消息无论缓存开关一律数组形态（字符串无法承载图片），纯文本消息两种模式字节不变。缓存开启时
  mark 打在被标记消息的**最后一个 content 块**（text 或 image 均可，统一规则不分末块类型）；
  `is_cache_markable` 从「非空文本」放宽为「有文本 part，或 user 消息带 image part」，使纯图片消息
  也能作为缓存前缀终点。marker 只在 Bailian wire 映射内部生成，不出现在 `Part` / `Message` /
  `AgentMessage` / `AgentSessionOptions` 或任何 SDK 事件上；
- **usage 缓存统计**（llm-cache）：`TokenUsage` 新增可选嵌套 `prompt_tokens_details`
  （`cached_tokens` / `cache_creation_input_tokens`，缺省视为 0；整块缺省为 None），
  访问器 `cached_tokens()` / `cache_creation_tokens()` 缺省返回 0；`accumulate_usage` 把两个缓存字段
  随 prompt/completion/total 一起并入 `total_usage`；汇总行措辞由
  `app::render::usage_summary` 共享（cli 与 TUI 各渲染点都消费它，两端不漂移）。
  `chat` 返回 `Result<Option<TokenUsage>, String>`（ADR-0020 D6）：本次请求自己的用量（端点未带时为
  `None`，取消时也为 `None`），runner 把它挂在 assistant 的 `AgentEvent::Message` 上；provider 自计的
  `last_usage` / `total_usage` 仍保留（压缩费用归结与既有测试用），但 footer 不再读它；
- **serde 容忍清单**（全部不设 `deny_unknown_fields`，未知字段自动忽略）：
  - `reasoning_content`：思考模型每个 chunk 都带，`Option<String>`；
  - `usage`：key 每 chunk 都在但多为 `null`，`Option<TokenUsage>`（解析后进入 `last_usage` / `total_usage`）；
  - `content`/`function.name`/`function.id`：可为 `''`/`null`（思考模型空内容、tool_call 续传 `name: null`）；
  - `prompt_tokens_details`：可选嵌套，缺省视为 0（未命中/未开缓存时端点可能不带该块）；其它
    `*_tokens_details` 等未知字段：直接忽略；
- **tool_call 拼接**：首片段带 `id`/`name`（`arguments: ""`）→ `ToolCallStart`，续传只有 `index`+`arguments` → `ToolCallArgs`，按 index 拼接；
- **配置**：`ProviderConfig` 为纯 provider 数据（api key / base URL / model / cache / 可选
  `max_tokens` / `enable_thinking` / 可选 `temperature`，保留 `chat_completions_url()`）。
  `max_tokens` 默认 `None`（wire 上省略该字段，普通请求字节不变）；仅压缩摘要请求用
  `with_max_tokens(2048)` 设一个保守上限。thinking 默认开、wire 上省略 `enable_thinking`；
  `temperature` 默认 `None`、wire 上省略该字段，端点只在 `Some` 时收到一个 JSON 数字，范围的
  合法性归 provider（ADR-0016 / ADR-0034）。端点默认值（`DEFAULT_BASE_URL` / `DEFAULT_MODEL`）由本 crate 拥有，
  与 provider 放在一起；四层优先级解析与 env 变量名的唯一 owner 是 `slimcode-app::config`
  （frontend overrides > env > `config.toml` > 默认值），它 re-export 这两个默认值再产出
  `ProviderConfig`；ai 不提供 `from_env`、不读 env/文件，因此本 crate 无任何 slimcode 依赖
  （含 `[dev-dependencies]`：两个 live 冒烟测试自己读 env 名、用本 crate 的默认值）；
- **无状态 provider + config seam**（cache-last-message-mark）：`BailianProvider::new()` 只构建 HTTP client，
  不接收配置；`Provider::chat(messages, tools, config: &ProviderConfig, cancel, on_delta)` 每次调用从入参读取
  model / base URL / api key / cache（ADR-0016）。同一实例可配不同 config 复用（测试、未来配置切换）；
  两个 `#[ignore]` 冒烟测试（文本 + 工具调用）需真实 key + 网络，默认跳过，一次性手动验证已通过。

### crates/core 工具

- `tools::edit`：`edit` 工具引擎（纯函数，无文件 I/O）。语义锁定自 `.scratch/slimcode-v1` ticket 03：
  - 一次调用多个**不相交** edit，全部匹配**原始**内容（非增量），按 offset 逆序应用；
  - 每个 `oldText` 必须**恰好出现 1 次**（0 → not-found，>1 → not-unique，均报错）；
  - 空 `oldText`、匹配重叠、no-op（内容未变）均报错；
  - 行尾 CRLF/LF 检测与恢复、BOM 剥离/恢复；
  - **轻量 fuzzy（选项 C）**：exact 优先，找不到时仅做每行 `trim_end` 归一重试（不做 NFKC/智能引号折叠），命中后按行回映射、未触碰行保留原始字节；
  - 成功返回 `{ new_content, replaced_blocks, diff, first_changed_line }`（替换块数、带行号 diff、首个变更行）。

### crates/core 会话模型（`session`，ADR-0012）

两层消息模型（ADR-0012 D1/D2）：`slimcode-ai` 拥有 wire `Message`（role + parts + tool_calls +
tool_call_id，已不含日志专用字段），`core` 拥有会话单元 `AgentMessage` 与唯一转换。`parts` 的元素
是 `Part`（ADR-0035）：`Text { text }` 或 `Image { data_url }`，按调用顺序保序；`AgentMessage` 的
`text_content()` 只取文本 part，因此图片对压缩估算 / hook 可见文本 / context marker 扫描透明。
image part 只在 user 消息上过 wire，其他 role 的 image part 在 wire mapper 处丢弃：

- `AgentMessage` 是 serde-tagged enum（`llm` 与 `compact_summary` 两个变体）：
  `AgentMessage::to_llm(&self) -> Option<ai::Message>` 是唯一转换，LLM 变体返回其消息，
  `CompactSummary` 返回 `None`（从不直接进 provider wire）；`role()`/`text_content()`/
  `tool_calls()`/`tool_call_id()` 对两变体都成立，`llm_mut()` 对会话专有变体返回 `None`
  （ADR-0015 的 hook 无法改写它）；
- `convert(system: &ai::Message, history: &[AgentMessage]) -> Vec<ai::Message>` = system 前缀 +
  `filter_map(to_llm)`，在**每次** provider 请求前调用（ADR-0012 D2），因此 run 中途的 compact
  下一轮自然生效；
- system prompt 每轮现组、不进会话也不进日志（ADR-0012 D3）；`Session::messages: Vec<AgentMessage>`
  一回合只新增一条 prompt 消息；
- `MessageStopReason`（`stop`/`tool_calls`/`error`/`aborted`）是日志专用类型，住在记录信封里
  （ADR-0012 D4），不在消息载荷上；旧日志的 `role:"system"` 记录在 `load` 时跳过（不重写文件、不升版本），
  旧格式的裸消息载荷（无 `kind` tag、日志字段内联）也仍可加载。

### crates/core Todo 模型（`todo`，ADR-0032）

Todo list 不是独立权威状态，而是从 Message history replay 出来的派生结果，整个仓库只有一条
fold：`slimcode_core::todo` 的 `save` / `restore` / `replay`，经 `slimcode-app::todo` 重导出。

- 模型：`Todo { id, title, status }` + `TodoList { items, next_id }`；`status` 三态，
  `marker` 为 `- [ ]` / `- [*]` / `- [x]`（`- [*]` 非 GFM，面板自行渲染，不走 Markdown）；
  `next_id` 跟着快照走，删除的 id 不会被重新发放；
- `save(messages)` 折叠整段 live history，是压缩的写侧；`restore(snapshot, messages)` 以快照为起点
  折叠其后的 `todo` 调用；`replay(messages)` = 读 checkpoint + 跳过 `1 + kept_count` + `restore`；
- `tool_result(history, call_id, error)` 是 `todo` 工具自己产出的 Tool outcome：完整清单 + 一行
  `next:`（失败时先来一行 `Error: …`，`ToolResult` 事件同为失败——文本与成败出自同一次 fold），
  只有成功的 `list` 带 query 时才多一行 `match: N of M`；重放停在 `call_id`，同一批次的兄弟调用
  不会把错误、query 或副作用串进来；
- `project(messages)` 是双前端唯一的派生出口：replay 出完整 Todo list，裁出最多五行窗口，
  给每行盖好字面 marker，并随值带上全量的 `total` / `done`（`TodoProjection`）。CLI adapter 只把
  finished rows 映射成显示 tone，GUI 宿主把同一个值镜像进 `SessionSnapshot.todos`，TUI 与
  `TodoPanel.tsx` 都只画收到的行，不再各自裁剪窗口或生成 marker。窗口 helper 与窗口常量是 core
  的私有实现，唯一一组 Rust 表驱动 case 就落在 `project` 上；没有 TypeScript 镜像，也不需要跨语言
  golden。工具结果仍走 `replay` 生成**完整清单**，不是 projection；projection 从不落盘、
  不跨 Session 复用；
- `CompactSummary` 因此多了一个 `todo_snapshot` 可选字段（`serde(default)`），旧日志缺字段按空清单
  起步，`to_llm` 仍返回 `None`，快照不进模型上下文。

### crates/core 运行时循环（`core`）

循环是一个值：`AgentRunner`（借用式 per-run：tools / `RunConfig` / `&ProviderConfig` / `CancelToken` / 事件订阅，
`run(provider, system, messages)` 驱动，返回更新后的 history 与 stop reason；ADR-0011 D1，
provider config seam 见 ADR-0016，扩展 seam 见下文「可移植 Engine 与八阶段管线」（ADR-0031，已取代 ADR-0015 的三钩子；八阶段见 ADR-0033））。折入自 ticket 04 原型，决策：

- 循环：模型带 `tool_calls` 的响应 → 执行工具 → 追加 `role: tool` 结果 → 循环，直到模型不再调工具；
- 停止：无 tool_calls → `Completed`；取消（ticket 07）→ `StopReason::Cancelled`——`CancelToken`（`Arc<AtomicBool>`，`new`/`cancel`/
  `reset`/`is_cancelled`/`Clone`）由每个 run 入口携带，在每个 runner 边界检查：provider chat 之前、
  chat 返回 Err 时若 flag 置位视为静默 Cancelled 而非错误、已流出的 deltas 之后（半段文本不落 history）、
  每个工具派发前后（串行/并行）。已 push 的工具结果保留；
- 默认**无迭代上限**（coding agent 何时结束由模型决定）；`RunConfig` 的两个**可选**护栏（ticket 08）
  为 bot 型按需开启，未设即逐字节回到无上限旧行为——见下文「护栏与回滚游标」；
- 工具执行默认**并行**（ADR-0010）：一个 Tool batch 内的调用各在 scoped thread 上真并发，
  事件按完成顺序流出、结果按模型返回顺序（`tool_calls` 的 index）进 history；取消在批次应用前
  检查，已 push 的结果保留、未应用的不追加。`RunConfig.parallel_tools` 默认 `true`，
  串行路径保留给显式 `parallel_tools: false` 的场景（串行语义测试）；`Tool.run` 约束为 `Fn + Send + Sync`
  （工作线程共享同一组工具只读调用）；
- 工具对 provider 只是 schema：`Provider::chat(&[Message], &[ToolSpec], &ProviderConfig, &CancelToken,
  &mut dyn FnMut(Delta) -> Result<(), String>)`
  （ADR-0011 D1，config 入参见 ADR-0016，delta sink 见 ADR-0019）；
  `core::Tool { spec: ToolSpec, run }` 是带执行闭包的包装：`run` 收 `(history, call, args)` 并返回
  `ToolOutcome { text, ok }`——结果与成败由工具自己给出，runtime 不认识任何具体工具名；
  `Tool::new(name, description, parameters, run)` 照旧收 `Fn(args) -> Result<String, String>`，在构造点
  折成 outcome（`Err` 变 `Error: …`），需要 Message history 的工具改用 `Tool::with_history` 声明
  （`todo` 是唯一一个）；loop 在每次 run 开头构建一次 `Vec<ToolSpec>`（非每请求）并交给所有 `chat` 调用；
- 工具事件（`ToolStart`/`ToolResult`）携带 `tool_call_id`，渲染端据此配对同名工具的多次调用；
- 历史是 `Vec<AgentMessage>`；每条进历史的都是 LLM 变体（assistant 回复、tool 结果），
  每次 `chat` 前用 `convert(system, &messages)` 重组 wire 消息列表；
- 工具报错以 `Error: …` 前缀作 `role: tool` 内容进 history，模型自然恢复；
- `Provider` trait 归 `slimcode-ai` 拥有（同步、无 async 依赖，真实 provider 内部处理阻塞边界），
  `core` 只 re-export 它的 seam 类型；运行时只依赖 `ai`（ADR-0011 D1/D4）；
- 流式 delta（`Reasoning`/`Text`/`ToolCallStart`/`ToolCallArgs`/`Done`）镜像 ticket 05 实测 wire 形状，`assemble` 负责拼接；
  delta **不经过返回值**：provider 在收到时即时 push 进 `on_delta` sink（ADR-0019），runner 边转发
  `AgentEvent::Stream` 边累积同一份列表交给 `assemble`，因此只有一次投递、不会重复渲染。

### 可移植 Engine 与八阶段管线（ADR-0031 / ADR-0033）

把 slimcode 的同步循环内核升级为**可移植的通用 agent 引擎**：循环骨架是唯一不可换的内核，负责
一回合的默认维护（装配 context、调用 provider、追加结果、持久化）。产品行为按各自贴合的接缝
分布——跨切的否决/改写是**宿主可替换、可关闭的 phase hook**，provider 与工具执行是 operands，
压缩是 turn-end component，持久化是 message sink，trace 是内核 RAII span——不再有单一「特权内部」
把所有行为焊死在循环里；宿主可注册 hook 改写 `RunState::messages` 来覆盖默认维护。slimcode 自身
只挂少数 hook（`pre_tool` skill 拦截、bot 侧 `after_turn` 回滚），其余走上述默认接缝。整条迁移以
「逻辑等效」为铁律——code preset 的外部可观测面逐字节不变，由工单 01 的等效性集成基线（两条
`equivalence_baseline` 快照，sdk 与 app 各一）钉死。

- **八阶段管线**（core `agent::PhaseHooks`）：`pre_turn / pre_chat / after_chat / pre_tool /
  after_tool / post_iteration / before_stop / after_turn`，穿过一份不可变 `RunSpec`（tools /
  `RunConfig` / `ProviderConfig` / cancel / system）与一份可变 `RunState`（`messages` / `turn` /
  `iterations` / `initial_message_count` / 类型化 `Extensions` / provider 设置覆盖的两层 patch）。
  流程控制：`pre_turn` /
  `pre_chat` / `before_stop` / `post_iteration` 回 `HookAction`（Continue / Abort{reason}），
  `pre_tool` 每调用回 `ToolHookAction`（Execute / Skip{result} / Abort{reason}），`after_tool`、
  `after_turn` 回 `Result<()>`（只改写、不否决）。`before_stop` 只在模型返回 `Stop`、循环本将结束时
  跑一次——**按 would-stop 边界计**，所以一次 run 里 staged 续跑后还可再遇一个边界，而
  cancel / error / 迭代上限 / 超时一次都不跑，**只有该相位 staged 了消息才续跑**，裸 Continue
  视为 stop（防死循环的兜底）。`after_turn` 无论 Completed / Cancelled / Abort 恒运行（错误路径
  除外），承接回滚 / 收尾 / 终态事件。**每个相位只在自身列表非空时才迭代调用**——空 bundle 即逐字节
  回到管线前的循环（等效 gate 的真实机制：各相位对空 `Vec` 天然短路，无需额外开关）。
- **staged user message 过 message sink**（ADR-0033 D2）：hook 不直接 push `RunState::messages`，而是
  `stage_user_message` 暂存；内核在相位 hooks 跑完后按暂存顺序 flush——push 进 **Message history**，
  同时发 `AgentEvent::Message`（usage 为 `None`）——于是 staged 消息与自然产生的消息走同一条 sink 进
  `session.messages`、JSONL **Session log** 与 `SdkEvent::Message`，宿主、模型与日志三者一致。
- **逐迭代 provider 设置**（core `ProviderSettingsPatch`，ADR-0034）：公开的部分覆盖类型只有
  `thinking: Option<bool>` / `temperature: Option<f32>`，`None` 表示继承下层；`RunSpec.provider_config`
  仍是只读 base。`RunState` 暴露 sticky 的 `set_thinking` / `reset_thinking` /
  `set_temperature -> Result<(), String>`（拒绝 NaN、±inf）/ `reset_temperature`，以及瞬时的
  `set_request_patch` / `clear_request_patch`；前者跨迭代保留到下次改动或重置，后者由内核在每轮
  `pre_chat` 前清空，供逐请求 policy 使用而不泄露到下一轮。内核每次 `provider.chat` 前按
  **base < hook sticky < policy 瞬时**（逐字段）合成生效配置；两层皆空时直接透传 base 引用，
  等价基线逐字节不变。temperature 只校验有限性（setter、policy adapter、内核最后兜底），合法范围
  归 provider（ADR-0016）；非有限值在请求前返回 `Err`，不发非法 wire。
- **`post_iteration` 的新用途**（ADR-0034）：SDK 的 after-iteration hook 挂在这个既有边界上——
  Tool batch 已落库、下一轮 provider 请求未发出（包括整批被 `pre_tool` skip 的情形）；不在
  `before_stop` 的 would-stop 最终回答、取消、`pre_tool` abort 或 provider 报错时运行，也没新增
  相位。`Stop` 复用 `HookAction::Abort`，先 flush 追加消息再以 `Completed` 结束；`Err` 走 provider
  错误路径，本相位累积的追加与配置变更都丢弃。**没有**新 `StopReason` / `SdkEvent` 变体。
- **公开构造面**（app `engine::Engine`）：一次 build 选一个 `Preset`（`Code{skills,cwd,history}` = 默认
  code bundle；`Custom(PhaseHooks)` = 自带 bundle，如 bot preset 或 SDK 的合并 bundle），注入 operands、
  `Tracer`、`RunConfig`（`with_tracer` / `with_run_config` / `with_preset`）。Engine 单回合一次性：借用
  operands 跑一次 `run_turn`（宿主像 SDK 那样 take/put 自己的 provider）。SDK 的每个回合都经此公共面
  装配：code 默认 hooks + steering 的 `pre_chat` 适配器（下一次请求前 drain 队列）+ steering 的
  `before_stop` 适配器（would-stop 时拾起最后一刻的 steer）+ follow-up 的 `before_stop` 适配器，以
  `Preset::Custom` 跑——bundle 已不再等于 `Preset::Code`；`Preset::Code` 保留为对外宿主的「仅 code
  默认」构造面，使产品行为与任意外部宿主接线方式一致。`Tracer: None` + 空 bundle 即裸循环。
- **follow-up 策略归 app**（app `follow_up`，ADR-0033 D3/D4/D7）：`FollowUpQueue` 就是 core 的有界
  `UserMessageQueue` 换了个领域名；`follow_up_when_stopped(queue)` 是一个 `before_stop` 相位 hook，按 push
  顺序 stage 队列里的全部条目。它排在 steering 的 `before_stop` 适配器**之后**，所以同一停边界上两个队列
  都有货时**先 steering 后 follow-up**，只多一次 provider 请求；队列空则什么也不 stage，内核自己停（兜底）。
  策略在 app 层意味着 bot 宿主可自行组合或替换，SDK 只负责接线。同一处还有 D7 的**降级**：一趟回合结束
  （Completed / Cancelled / provider 报错都算）时，仍未进过任何 provider 请求的 steer 由 SDK 私有助手
  `demote_leftover_steering` 搬进 follow-up 队列（`UserMessageQueue::move_front_into`，追加在已有条目
  之后；装不下的留在 steering 队列，下次 `pre_chat` 照常送达，绝不丢弃）——它错过了它针对的那趟回合，
  再当 steering 用就会挡在下个 prompt 的首个请求前面。无回合运行时的 `steer` 不降级。
- **pending 队列的生命周期**（ADR-0033 D5/D7，工单 04）：`steer` / `follow_up` 共用一条有界队列契约——
  core `UserMessageQueue`，容量固定为导出的 `USER_MESSAGE_QUEUE_CAPACITY = 64`，满了就返回显式 `Err` 并点名
  容量（绝不丢弃），每个边界一律全量 drain，没有 per-message 策略或 queue mode。`AgentSession::clear_pending()`
  一次抽空两个队列，返回 `PendingMessages { steering, follow_up }`（各自 push 顺序；D7 降级的 steer 归在
  `follow_up`；两个队列都空时返回空 vec），撤走的文本永不送达——这是文本未送达就离开系统的显式出口，另一个是
  `dispose`。`dispose` 先置 disposed 再清空两个队列、拒绝之后的 `steer` / `follow_up` / `prompt`（统一
  `"session is disposed"`）、取消在途回合并清空监听器；disposed 是 `Inner` 之外的原子旗标（`steer` /
  `follow_up` 因此不必等回合的 take/put 锁），但只在会话锁内翻转，使 `prompt` 的「检查旗标 + reset cancel」
  与 dispose 的「置位 + cancel」不会交错；dispose 幂等且任意线程可调。回合因取消或 provider 报错结束时**不清**
  队列：残余 steer 降级进 follow-up（D7），由下一回合在自己的 would-stop 边界送达。
- **护栏与回滚游标**（ticket 08）：`RunConfig` 两个**可选**字段 `max_iterations: Option<usize>` 与
  `timeout: Option<Duration>`，默认 `None`（code 型不设上限）。设了就在**回合边界受控停止**并给可区分的
  `StopReason::MaxIterations` / `StopReason::Timeout`（超时像取消一样只在边界兑现、不打断在途请求）。
  `RunState::initial_message_count` 是 run 入口的消息数基线游标；**回滚是 bot hook bundle 的可选件**
  （app `preset::bot_phase_hooks` / `rollback_after_turn`）：一个默认 `after_turn` hook 在取消/中止时把
  `messages` 截回该游标，使半截回合不留痕；内核自身从不回滚，故 code 默认路径（不挂此 hook）无感。
  FFI / GUI / CLI 对新增 `StopReason` 变体的穷尽匹配走 catch-all——这些变体在 code preset 永不触发，
  wire 词汇与返回码不变。
- **trace 内建 seam**（ADR-0031 D4）：`ai::trace::{Tracer, SpanRecorder}`；`Provider::chat_traced`（默认方法
  转发 `chat`）让 provider 往 `provider.chat` span 记属性。core 在 `iteration` / `provider.chat` /
  `tool.{name}` 三处开 RAII span（recorder drop 即收尾，错误路径也 flush）。`tracer: None` 时全部是静默
  no-op、`chat_traced` 逐字节等于 `chat`。测试证据见 `crates/app/tests/engine_trace.rs`（`TestTraceBackend`）。
- **event bus 投递**（sdk）：回合内的事件不再在循环线程上同步回调订阅者，而是投进一条有界
  `sync_channel(256)`，由每会话一个 dispatcher 线程取出再扇给订阅者；慢/阻塞订阅者不 stall 内核线程，
   panic 订阅者被 `catch_unwind` 隔离。`prompt` / `compact_now` 末尾有一道 flush 屏障，保证**宿主视角仍同步**
  （终态事件在会话状态回填后才送达，顺序契约不变）→ golden 与 FFI 逐字节不变。见 `crates/sdk/src/bus.rs`。
- **runtime-agnostic async 门面**（ticket 07，sdk `facade`）：`AgentSession::prompt_async(Arc<Self>, text)` 在一条
  专用 OS 线程（`thread::Builder`，非 tokio）跑同步 `prompt` 并返回 `PromptFuture`（`oneshot` 包装）；
  `event_stream(&self)` 订阅 bus 并转发为 `EventStream`（实现 `futures_core::Stream`，drop 时 unsubscribe）。
  operand 仍是同步 trait，异步宿主用宿主侧 `block_on` shim 在专用线程过桥。只依赖 `futures-*`，
  **core/app/sdk 不引 tokio**（由 `architecture.rs::engine_layers_declare_no_tokio` 断言）。GUI/FFI 继续走同步面。

### crates/sdk 多模态 chat 入口（ADR-0035）

`AgentSession::chat(parts: Vec<Part>)` 用一组 part 开一个回合，role 固定为 `user`：没有 role 参数、
也没有消息列表重载，多轮对话仍由 session 负责。`prompt` 退化为「造一个 text part 再调 `chat`」的薄封装，
两者共用同一条回合管线（staged user message、hooks、事件流、Session log、single-flight guard），行为不漂移。
空 part 列表在取 turn 锁前拒绝；只含空文本的列表同样拒绝，但含至少一个 image part 的列表即使文本为空也合法。
`Part` 与 `Message` / `Role` / `AgentMessage` 一同从 SDK 重导出，宿主只依赖 `slimcode-sdk` 即可构造 part 列表。
异步门面 `chat_async` 提供同一 part 入口，同步与异步面一致；`prompt_async(text)` 只是「造一个 text part 再调 `chat_async`」的薄封装。`prompt_async` / `event_stream` 仍只属 SDK；ADR-0037 之后 FFI 的 `slimcode_session_chat` 与 GUI 的 `chat` 命令都已接收 part 列表（含图片），不再把图片当文本忽略。

### crates/sdk 会话选项与逐迭代策略（ADR-0034）

`AgentSessionOptions` 的四个新增 builder 都是**创建时配置、不持久化**：续会时宿主按自己的
system prompt 一样重新提供；未设置时循环逐字节保持旧行为。

- `with_thinking(bool)` / `with_temperature(f32)`：循环迭代请求的静态默认，只叠加在会话的 loop
  provider 配置上；turn-end compaction 仍用 `AgentSession.config` 的固定配置。非有限静态温度由
  `create_agent_session` 拒绝；没有范围 clamp，provider 自有合法范围（ADR-0016）。
- `with_provider_policy(Arc<ProviderPolicy>)`：`ProviderPolicy`（别名
  `dyn Fn(usize) -> ProviderSettingsPatch + Send + Sync`）在每次 provider 请求前经 `pre_chat`
  adapter 求值，入参是
  即将发出的请求的 1-based **Iteration**（首轮、工具续轮、follow-up 追加的迭代都算）。`Some`
  字段对该请求权威，`None` 回落到 hook sticky 覆盖再回落静态/base；瞬时 patch 每轮被内核清空，
  上一轮的决策不泄漏。policy 返回非有限温度在请求前让本轮以 `Err` 失败。
- `with_after_iteration(Arc<AfterIterationHook>)`：`AfterIterationHook`（别名 `dyn Fn(&mut
  AfterIterationCtx) -> Result<IterationAction, String> + Send + Sync`）是单个在创建时固定的 hook，
  经 `post_iteration` adapter 挂到上节所述边界。`AfterIterationCtx` 暴露 1-based `iteration`
  （字段兼 `iteration()`）、只读 `messages()`（含刚落库的工具结果）、可多次按调用顺序 staging 的
  `append_user_message`、`set_thinking` / `reset_thinking` 与 `set_temperature -> Result<(), String>`
  / `reset_temperature`（非有限值在 setter 处即拒绝）。adapter 先缓冲全部变更，只在闭包返回 `Ok`
  后才写入 `RunState`；`Err` 时一个追加或覆盖都不生效。`IterationAction::Continue` flush 后继续，
  `Stop` flush 后走 `Abort` 并以 `Completed` 收尾；两者都不产生新事件或停止原因。
- **接线顺序**：每个回合以 `preset::code_phase_hooks` 起步，`pre_chat` 依次追加 steering drain
  与 provider policy adapter，`before_stop` 依次追加 steering 与 follow-up adapter（ADR-0033 的
  先 steering 后 follow-up 不变），`post_iteration` 在 code 默认 hooks 之后追加 after-iteration
  adapter，再以 `Preset::Custom` 交给 Engine。SDK 只负责接线，策略实现仍在 core/app。
- **Engine 重导出**：`slimcode-sdk` 从 app/core 精选重导出 `Engine` / `Preset` / `PhaseHooks` /
  `RunSpec` / `RunState` / `HookAction` / `ToolHookAction` / `RunConfig` / `Tracer` /
  `ProviderSettingsPatch` 等构造与 hook 类型，外部宿主只依赖 `slimcode-sdk` 就能直接搭 Engine；
  `slimcode-app` 仍是实现归属。同步 `prompt` 与 `prompt_async` 走同一组选项，行为一致。

### crates/sdk 会话级收尾钩子与护栏配置（ADR-0036）

`AgentSessionOptions` 再增两个**创建时配置、不持久化**的 builder（续会时宿主重新提供；未设置时逐字节保持旧行为）：

- `with_after_turn(Arc<AfterTurnCallback>)`：`AfterTurnCallback`（别名
  `dyn Fn(&AfterTurnCtx) -> Result<(), String> + Send + Sync`）在内核既有 `after_turn` 相位运行一次，覆盖 Completed /
  Cancelled / Abort / MaxIterations / Timeout，provider 报错路径不运行；位置在 `TurnFinished`、
  compaction 与日志收口之前。`AfterTurnCtx` 只读暴露 `stop_reason` / `iterations` / `messages()`，
  没有改写历史的入口（SDK 的会话历史来自内核发出的消息事件）；hook 返回 `Err` 经 adapter 的 `?`
  传播，整轮失败、不发 `TurnFinished`、不 compact。需要 provider 的收尾仍走 `with_turn_end`。
- `with_run_config(RunConfig)`：一次性暴露 `parallel_tools` / `max_iterations` / `timeout`，替换回合装配处
  原先硬编码的 `RunConfig::default()`；默认不设上限，边界值原样透传（`Some(0)` 在首个请求前停下），
  provider 设置不进 `RunConfig`（ADR-0016）。

内核重导出的 `AfterTurn` / `AfterTurnHook` 保持原样供 Engine 宿主使用；SDK 的 callback 另立满足
`Send + Sync + 'static` 的类型（否则 `prompt_async` 无法把 `Arc<Self>` 移进线程），由 adapter 包装成
重导出的 `AfterTurn<'static>`。该 SDK 切片本身不改 FFI / CLI / GUI；后续 ADR-0037 只把 `run_config` 镜像给 FFI / GUI，`after_turn` 这类回调钩子仍为 SDK 专属。

### crates/sdk 前端共享逻辑面（ADR-0039 D4）

SDK 以 **curated re-export** 收口前端此前直连内部 crate 的共享逻辑，全部指向既有类型，不另造 DTO：

- `slimcode_sdk::todo`：`project` / `replay` / `restore` / `save` 与 `Todo` / `TodoList` /
  `TodoProjection` / `TodoProjectionRow` / `TodoStatus` / `TodoSnapshot` / `TodoAction`；两块 Todo
  面板读到的仍是同一份从 Message history 派生的只读投影（ADR-0032）。
- `slimcode_sdk::compaction`：  `estimated_context_window()` / `estimate_total_tokens()` /
  `estimate_message_tokens()` / `should_compact()` / `DEFAULT_CONTEXT_WINDOW`；TUI footer 的
  ContextUsage、GUI Usage HUD 与 turn-end 压缩阈值共用这一组估算，CLI 只做百分比与展示。
- `slimcode_sdk::render`：`map_event` / `usage_summary`（`DisplayItem` / `Renderer` 仍在 crate
  根重导出）；根层另重导出 `AgentEvent`，宿主仅依赖 SDK 即可构造事件并复用显示映射与文案。
- `slimcode_sdk::commands`：`COMMANDS` / `Command` / `CommandKind` / `find` / `suggest`，包含别名、
  `usage` 与 `gui_applicable`；命令**分发**仍是前端职责（ADR-0039 D5）。
- `slimcode_sdk::history`：`HistoryStore` / `HISTORY_LIMIT` / `HISTORY_DISPLAY` /
  `render_history` / `resolve_replay_index` / `trim_to_limit`；输入历史与 Session message history
  严格分开。

`slimcode-app` 同时从 `slimcode-commands` 转出命令词表，并从 core 转出 `AgentEvent` / `ToolCall`
以满足这些公共函数的签名；依赖矩阵不变（`sdk → app`，`app → ai/core/commands`）。外部行为证据在
`crates/sdk/tests/frontend_services.rs`，只通过 SDK 公共 API 驱动。

### crates/commands 命令注册表（`slimcode-commands`）

前端无关的 `/` 命令定义与预测逻辑（纯数据 + 纯函数，无 I/O、无依赖）：

- `Command`：规范名 `name`、别名 `aliases`、用法串 `usage`（含参数占位，如
  `/!N`）、描述 `description`、匹配种类 `kind`、`gui_applicable`（该命令是否有对应的前端
  动作，`false` 者如 `/history`、`/install-skill`、`/!!`、`/!` 不进 GUI 候选池，见 ADR-0026 D2；
  builder `not_gui()` 置否）；
- `CommandKind::Exact`（按规范名/别名精确或前缀匹配）与
  `CommandKind::Numbered`（如 `/!N`：`name` 后跟数字序列，匹配 `/!3`）；
- `COMMANDS`：命令注册表的单一事实来源（`/help`、启动 banner、未知命令提示均由此生成）；
- `find(input)`：精确解析规范名或别名到命令；
- `suggest(input)`：按前缀预测匹配命令（`/` 单独列出全部，非 `/` 输入返回空）；
- `fuzzy`（ADR-0005）：通用子序列模糊匹配器 `fuzzy_match(query, text) -> Option<i64>`，
  **分数越低越优**——连续命中（每字符 −50）、词边界（`-_. /:` 前，−100）、精确匹配（−1000）加分，
  间隔（每字符 +20）与靠后位置（+1/索引）减分，启发式整数缩放自 pi 的 `fuzzy.ts`；
  纯函数、无依赖、可独立单测，供 `/` 补全弹框的候选排序使用。

这里只登记**内置**命令；安装的 **skill** 是另一组动态 `/` 触发
（`slimcode-app::skills`），同样是前端无关的纯函数：CLI 在启动时把命令表与 skills 快照
合成注入 TUI 的 `/` 候选池（`app::skills::complete`，泛型自 `SkillView`：name/description
只读视图，`Skill` 与任何前端快照各实现一次），did-you-mean 文案走
`combined_suggestions`（同模块）；TUI 自己既不读注册表也不读 skills store（ADR-0014 D3）。

### crates/app 前端无关应用模块（`slimcode-app`）

自 cli 抽出的前端无关 module，任何前端（one-shot CLI、TUI、未来 Web）可直接复用，不依赖终端
二进制：

- `config`：四层优先级（frontend overrides > env > `config.toml` > 默认值）的单一 owner，
  并拥有 env 变量名（`ENV_*`）与默认值（`DEFAULT_BASE_URL` / `DEFAULT_MODEL`）常量；
  `cache` 项（llm-cache）同样四层解析：`--cache`/`--no-cache` override（`Overrides.cache`）>
  `SLIMCODE_AI_CACHE`（`true`/`false`/`1`/`0`/`yes`/`no`/`on`/`off`，大小写不敏感，非法值启动报错
  指明变量名）> `config.toml [ai] cache` > 默认 `true`（默认开启）；与 `base_url`/`model`
  逐项独立回落；
  `resolve(file_toml, env, overrides)` 纯解析核心（返回 `(ProviderConfig, ApiKeySource)`）
  + `load_app_config(overrides)` I/O 包装，产出 `AppConfig { provider, api_key_source,
  sessions_max_bytes }`；provider 携带 `ApiKeySource`（Cli | Env | File）标记；API key 三来源
  优先级 `--api-key`（`Overrides.api_key`）> `DASHSCOPE_API_KEY` > `[ai] api_key`
  （`FileAi.api_key`，serde optional），三者皆缺报错且措辞同时指向 env 与 config.toml；
  `slimcode config` 的纯函数核心也在此：`read_ai_fields(existing)`（读当前 `[ai]` 值作
  交互默认）+ `merge_config_toml(existing, answers)`（基于 `toml::Value` 的整文档合并：
  只覆盖非空填写项、空回答保留现有值、不碰 cache，未触碰的表/键保留，仅注释在
  TOML 重写中丢失），供 CLI 子命令消费；`slimcode_home()` 解析 `$SLIMCODE_HOME` /
  `~/.slimcode`；会话配额只走文件与默认两层：`[sessions] max_mb`（`FileSessions.max_mb`，
  默认 `DEFAULT_MAX_MB = 500` MiB，无 env/CLI 覆盖）→ `resolve_max_mb(file_toml)` +
  `max_mb_to_bytes(mb)` 换算为字节；
- `session`：项目分区的 `SessionStore`（`~/.slimcode/sessions/<project-key>/<id>.jsonl`，
  ADR-0009 追加式 JSONL 日志），project key = project home 的 basename + 全路径
  FNV-1a hash 前 12 hex（`project_key()`，无外部依赖、跨版本稳定）；id
  `slimcode-<unix>-<pid>-<n>`、created_at RFC3339 UTC（无 chrono 依赖）、标题取首条
  用户消息截断 48 字符；`append`（首个 assistant 消息时独占建日志：头 + title + 全量
  backlog，此后每条一行的追加，之前为 no-op）、`append_closing`（失败/取消回合的收尾 assistant，
  `stop_reason`/`error` 写在记录信封：`{"type":"message","message":{…},"stop_reason":…,"error":…}`，
  缺省省略）、`append_title`、宽容的 `load`（未知/损坏记录跳过并计数、旧格式裸消息载荷与
  `role:"system"` 遗留记录均兼容（后者跳过，ADR-0012 D3）、残缺尾行丢弃并补换行、悬空的工具调用批次在内存补
  `Error: interrupted`，磁盘字节不改写）、`entries`：对当前项目子目录每个 `.jsonl` 做一次
  流式扫描，产出 `SessionSummary { id, title, modified, messages }`（日志头必须解析，否则整个
  文件跳过；按 record `type` 的前缀识别计数 `message`、取首个 `title`，不整份 JSON 解析；
  按文件 mtime 降序、同 mtime 按 id 降序），配 `unix_secs(SystemTime) -> i64` 与
  `format_minute(secs) -> "YYYY-MM-DD HH:MM"`（UTC 时钟、无时区换算、无 chrono 依赖）；
  每次追加后
  `evict_over_quota` 以 mtime 最旧优先删到配额一半（`.jsonl` 与遗留 `.json` 一起计数，
  `DEFAULT_MAX_BYTES`，`with_max_bytes` 覆盖，跳过当前 session，删空目录，尽力而为），
  `cleanup_empty` 在启动时静默清理当前项目内重放不到任何 assistant 消息的 `.jsonl`；
- `bot_session`：slimbot 兼容的 bot 会话存储（ADR-0038 D4）：`<root>/{channel}:{chat_id}.jsonl`
  每条消息一行（role-tagged 的 `system`/`user`/`assistant`/`tool`，user content 可为旧纯文本或
  typed blocks），`<root>/{channel}:{chat_id}.meta.json` 存 `consolidated_lines`、
  `total_persisted`、`char_per_token_ratio`、`last_summary`；`append` 只追加不重写，`load`
  按游标跳过头部行并对齐旧日志的 `total_persisted`，meta 原子写；Ephemeral session 全部写操作
  为空操作、`finish()` 清空内存，不落盘也不进 consolidation。项目分区的 `SessionStore` 与
  `BotSessionStore` 并存，二者均由 `slimcode-sdk` 重导出，宿主/preset 自行选择；
- `history`：`HistoryStore`（`~/.slimcode/history.json`，JSON 数组，上限 500 条丢最旧）
  记录 `input history`（仅普通 prompt，不含 `/` 命令），与会话 `message history` 严格区分
  （见 GLOSSARY.md）；
- `skills`：`Skill` 模型 + `SkillStore`（前端无关）：`SKILL.md` 的 YAML 风格
  frontmatter（`name` / `description` / `disable-model-invocation`）解析、
  user（`<home>/skills/`）与 project（`<cwd>/.slimcode/skills/`）两 scope 的**递归深搜**
  发现（任意深度含 `SKILL.md` 的目录都是 skill，分类目录逐层穿透；skill 目录本身不
  下钻；同 scope 同名时最浅目录优先、路径排序保证确定性；同名时 project 优先）、
  `install`（目录或单文件源，落为
  `<scope>/skills/<name>/SKILL.md`）、纯函数 `find_skill` / `suggest_skills` /
  `skill_prompt` / `format_skills_for_prompt` / `normalize_skill_trigger`；`disable-model-invocation: true` 的
  skill 不进系统提示词，只通过显式 `/skill:name` 触发；`Skill` 携带 `dir`（发现/安装时
  确定）与 `file`（`SKILL.md` 文件路径，用于 `<location>`）；`skill_prompt` 以 pi 风格
  `<skill name location>` XML 块把正文注入触发消息并附 `References are relative to
  <dir>.` 行，`already_loaded` 时正文换成去重提示（保留 base-dir 行，并附两个基本
  提示：skill 的 base directory，以及 references / scripts 等资源从 base directory
  开始搜索）；`format_skills_for_prompt` 产出
  `## Skills` markdown 广告索引（每 skill 一行 `- name: description [Read from
  <file>]`，含“按名字/描述匹配即用，或显式 `/{name}` 引用”的说明）；
  `normalize_skill_trigger` 把裸 prompt 开头的 `/skill:name` 改写为 `/{name}`（one-shot CLI
  无命令解析，避免 `/skill:` 前缀原样进 LLM）；`find_skill` / `suggest_skills` 兼容 `/skill:name`
  与裸 `/name` 两种拼写，补全池统一用 `/skill:name`；`skill_for_read_path` /
  `skill_for_read_args` 解析 `read` 工具的路径/JSON 参数，命中 skill 自身 `SKILL.md` 时把这次
  读取当成 skill 激活（payload 文件如 references/scripts 不算）；
- prompt preprocessing（ADR-0026，前端共用）：纯函数 `prepare_user_prompt(input, skills, history) ->
  `PreparedPrompt`（`Prompt(String)` 普通文本 / 未识别前导 `/xxx` 归一化后原样送模型；`Skill
  { name, model_text, display }` 命中 `/skill:name` 时 `model_text` 为展开的 `<skill>` XML 块送
  模型、`display` 供前端展示、`already_loaded` 由 `context::skill_loaded_in(history, skill)` 从历史
  算得），取代 CLI 原有的两份私有副本；候选池按作用域过滤：`complete_in(scope, input, skills)` +
  `CompletionScope::{All, Gui}`（`Gui` 依 `Command::gui_applicable` 剔除非 GUI 命令），`complete`
  委托 `All`；GUI 宿主（`gui/src-tauri`）内嵌 `SkillStore` 快照、暴露 `complete(input)` IPC，`prompt`
  路径跑 `prepare_user_prompt`；
- 显示层（cli `render.rs` / tui `app.rs`）：skill 激活统一显示为专用的 `[skill] <name>`
  块（pi `SkillInvocationMessageComponent` 样式，`customMessageBg` 背景），而非 read 工具块或
  普通用户输入。TUI 块默认**折叠**为一行 `[skill] <name> (Ctrl+O to expand)`（不显示 skill
  正文），全局 Ctrl+O 展开时才显示名称与正文 markdown（与工具块共用展开开关）；
  `parse_skill_block` 按 pi 的 `ParsedSkillBlock` 把 `<skill>` 块拆成 `(name, inner)`，
  `RenderItem::Skill.content` 携带 inner（不含 XML 外壳）。TUI 的 `/skill:name` 触发在提交前
  先 emit `RenderItem::Skill`；`run_turn` 经
  `run_turn_with_hooks`（app `runner.rs` 新增钩子接缝，`run_turn` 薄封装不传钩子）注入
  `before_tool` 钩子：拦截对 skill 自身 `SKILL.md` 的 `read`，以
  `ToolDecision::Skip(Ok(skill_prompt(...)))` 把 `<skill>` 块作为工具结果（已加载时附去重提示），
  钩子用 turn 开始时的历史快照（**含**本次触发 prompt）判断 `already_loaded`，使 `/skill:name`
  触发后模型再次 read 同一 skill 得到去重提示而非重复正文；`TuiAdapter::with_skills` /
  `TextRenderer::with_skills` 记住被抑制的 skill-read 起止对，把结果拆成 Skill 块（TUI）
  或打印 `[skill] <name>` 单行（one-shot，pi 折叠态）；历史回放
  `history_to_render_items` 用 `parse_skill_block` 识别 skill 工具结果与 skill 触发用户消息，
  抑制配对 read 的起止并渲染为 Skill 块；one-shot `run_once` 对开头的 `/skill:name` / `/{name}`
  （命中已安装 skill）直接注入 `skill_prompt` 作为用户消息，并接同样的 `before_tool` 钩子；
- `/` 补全（ADR-0005）：`CompletionItem { value, description }` + `complete(input,
  skills) -> Vec<CompletionItem>`——把 `slimcode-commands` 的每个命令拼写（规范名 + 别名）
  与每个已安装 skill 合成候选池，用 `fuzzy::fuzzy_match` 模糊排序（裸 `/` 按注册表顺序列全部，
  命令在前、skill 在后；非 `/` 输入返回空）；候选 `value` 是命令的裸拼写（`/usage`、`/session`）
  与 skill 的规范触发 `/skill:name`，**不含** `usage` 的参数占位符，提交时经
  `find`/`find_skill` 可解析；skill 只按**裸名字**参与模糊打分（`/skill:` 前缀是纯拼写，
  若一起打分会让 `s`/`k`/`i`/`l` 等前缀字母命中所有 skill、并淹没名字自身的边界奖励），
  输入里的 `/skill:name` 触发拼写也会先剥掉 `skill:` 前缀再按名字匹配；弹框高亮：用户未
  用 `↑`/`↓`/`PgUp`/`PgDn` 移动时，每个按键后高亮自动跟随重排后的最佳候选，只有手动移动过
  才在后续输入里粘住当前选中值（直到该值被过滤掉或弹框关闭）；
- `context`：`ContextBuilder`（前端无关）把一轮 prompt 的上下文组装收敛为单一
  入口：基础系统提示（默认 `DEFAULT_SYSTEM_PROMPT` 或 `with_system` 覆盖）+
  可选环境信息（`with_environment`，注入 `## Environment` markdown 章节：OS /
  global home / project home，位于基础提示之后、上下文文件之前；不调用则
  整个章节省略，默认提示词保持逐字节不变）+
  可自动调用 skill 广告（`with_skills`，build 时经 `format_skills_for_prompt` 过滤
  `disable-model-invocation`，产出 `## Skills` markdown 索引）+
  可选 message history（`with_history(Vec<AgentMessage>)`，history 不含 system）+ user prompt
  （`with_user_prompt`）。skill 触发的消息文本由 CLI 渲染（`skills::skill_prompt`，先用
  `context::skill_loaded_in` 对照 history 判断该 skill 是否已注入过，决定重复 body 还是
  “already loaded” 提示），再作为普通 user message 传入 —— 命令与 skill 语义都在 CLI
  （ADR-0013 D3）；
  `build()` 返回 `Context { system: ai::Message, messages: Vec<AgentMessage> }`（ADR-0012 D3）：
  system 由现组状态（基础提示、环境、context files、skills）合成，与 messages 分开返回，
  缺 user 时报错；一个回合只向 history 新增一条 prompt 消息；历史中的 `CompactSummary` 是压缩边界，
  `build()` 把它就地包成 `user` 消息（含 `<summary>` 标签），前后消息按原顺序保留；而被它
  替代的旧记录由 **load** 边界丢弃（见下节 `compaction`）；
- `compaction`（spec `.scratch/compact`）：自动压缩的纯逻辑与 LLM 执行。
  - 估算与阈值：`estimate_message_tokens` 用 `字符数 / 4` 向上取整（连同工具调用的 name+arguments），
    `estimate_total_tokens` 求和，`estimated_context_window()` = 200_000；`should_compact` 在总量
    ≥ 窗口 − `MIN_CONTEXT_REMAINING`（16_000，即剩 ≤16k 空 context）且最新一条不是
    `CompactSummary` 时为真；
  - `compact_messages(provider, &ProviderConfig, &CancelToken, &[AgentMessage])`：从末尾向前累计
    token 到 `keep_recent_tokens()`（窗口 8% = 16_000，且不落在 `tool` 结果上，避免拆散 tool call/result），
    把边界之前的 span（去掉旧 `CompactSummary`）序列化成 `[User]: …` / `[Assistant]: …` /
    `[Assistant tool calls]: read(path="a.rs")` / `[Tool result]: …`（result 截断到 2000 字符），
    用 pi 的 `SUMMARIZATION_SYSTEM_PROMPT` + `SUMMARIZATION_PROMPT`/`UPDATE_SUMMARIZATION_PROMPT`
    请求一次摘要（`with_cache(false)` + `max_tokens=2048` + `with_thinking(false)`——一次性摘要不回写缓存、
    思考也不会进入摘要正文，只会和摘要争抢这个上限；有旧摘要时合并而非重写），
    返回 `[CompactSummary, ...kept]`；失败/取消/空摘要返回 `Err`，调用方保留原历史；
  - 保留边界：checkpoint 记录它保留了多少条紧邻其前的近期消息（Kept tail，`kept_count`），
    `compact_messages` 产出 checkpoint 与保留尾部时一并写入；旧日志的 checkpoint 无此字段，
    serde 取默认 `0`＝"丢弃之前一切"，向后兼容；
  - 持久化：`CompactSummary` 作为普通 message 记录追加到 .jsonl（磁盘上是 `…kept, compact, …new`）；
    load 定位**最新** checkpoint，向前收集 `kept_count` 条非-checkpoint 记录（跳过更旧的
    已取代 checkpoint），重建为 `[checkpoint] ++ Kept tail ++ [其后记录]`，使恢复的 Session 与实时
    一致、Kept tail 跨 resume 存活（ADR-0025，修订 ADR-0020 D2）；tool-batch 悬空修复在裁剪之后
    只对存活历史进行，被丢弃的旧区段不计入 `repaired_tool_calls`；
- `context_files`：`AGENTS.md` 上下文文件的发现与渲染（对齐 pi 的项目上下文加载）：
  先读全局 `<home>/AGENTS.md`（scope `global`）；project 只判定两个位置——cwd 自身
  与 **git 仓库根**（最近的含 `.git` 条目的祖先目录，`.git` 可以是目录或
  `gitdir:` 文件标记，兼容 worktree/submodule），按 git 根在前、cwd 在后的顺序
  （scope `project`），按规范化路径去重（cwd 嵌套在 home 下时全局文件不再重复
  作为 project）。`format_context_files` 把它们渲染成 `## Project context` markdown
  章节（对齐 `## Skills` / `## Tools` 的标题层级），每个文件一个
  `<project_instructions path scope>` XML 块包裹内容（`scope="global|project"`
  标注意图，XML 块隔离内容，防止 AGENTS.md 内部的 `#` 标题/列表与外层 markdown
  冲突），段首声明项目要求可覆盖全局要求；没有可注入的 AGENTS.md 时整个章节
  省略，system 与未启用该功能时逐字节一致；注入位置在基础 system 之后、
  `## Skills` 索引之前；发现逻辑无失败路径（文件缺失即返回空列表）。
  同模块的 `resolve_project_home(cwd, user_home)` 供环境信息复用同一套 git 根
  发现：取最近含 `.git` 的祖先，无则回退到 OS 用户主目录（`$HOME`），再无则回退
  到 cwd 自身。
- `tools`：把八工具 factory 绑定到启动 `cwd`；默认八工具由 SDK 在
  `create_agent_session` 时构建并绑定会话自己的 `CancelToken`，所以 `abort()` / `dispose()`
  连 `bash` 子进程一起杀（ADR-0022 D3）。
- `render`（ADR-0004）：前端无关的显示模型。`DisplayItem` 是渲染单元（turn 标记 /
  流式文本片段 / 思考行 / 工具开始与结果 / 停止标记 / token 用量）；
  `map_event(AgentEvent) -> Option<DisplayItem>` 是事件→显示单元的共享纯映射
  （`AgentEvent::Message` 不映射到任何单元，其 usage 由 runner 的 sink 单独播出）；
  `usage_summary(TokenUsage) -> String` 是 token 用量汇总行（含 `({cached} cached, {pct}%)`
  与缓存命中百分比）的共享措辞，cli 汇总与 TUI `/usage` 都消费它；
  `Renderer` trait 消费 `DisplayItem`，每个前端只实现自己的渲染器（cli 的文本行、
  tui 的 widget 状态）。
- `runner`：共享 turn runner `run_turn(provider, tools, context: Context, &RunConfig, &ProviderConfig,
  &CancelToken, &mut dyn Renderer, &mut dyn FnMut(&AgentMessage, Option<&TokenUsage>))
  -> Result<(Vec<AgentMessage>, StopReason), String>`（ADR-0012 D3 改为收 `Context`，ADR-0009 D5 加
  `on_message` 回调与 `StopReason` 返回值，ADR-0016 加 `&ProviderConfig`，ADR-0020 D6 把
  `AgentEvent::Message` 的 usage 一并交给 sink 并逐条播出 `DisplayItem::Usage`）：逐事件流式回调渲染器，每条进历史的消息（assistant 回复、
  每个工具结果）同步回调一次 sink（SDK 借此实时追加日志），返回更新后的消息历史与
  终止原因（`Completed`/`Cancelled`）。cli 与 tui 共用同一 turn 循环，行为不漂移。

### crates/tui 终端库（`slimcode-tui`）

`crates/tui` 是**终端库**（ADR-0003 / ADR-0013）：它被 CLI **进入**，不自己跑起来。
CLI 拥有进程与应用生命周期；本 crate 拥有纯 `App` 状态机与帧循环，且**不依赖任何
其他 `slimcode-*` crate**（含 dev-dependency，见 ticket 06 的矩阵测试）。模块：
`theme`（pi dark.json 词法转的只读 token 表：`Token::color()` 前景 / `BgToken::color()`
背景）、`text`（折行/截断/宽度，CJK 双宽）、`markdown`（pulldown-cmark → 样式 span，代码围栏行映射等）、`toolcall`（内置工具紧凑调用标题 composer，pi `format*Call`
移植：`CallPart` 纯函数 + 逐工具单测）、`footer`（pi `footer.ts` 的 `formatTokens` /
`formatCwdForFooter` / stats 纯函数移植）、`git`（`terminal_title` / `current_branch`
纯包装）、`render`（TUI 自己的显示词汇 `RenderItem`，ADR-0014 D1）、`handler`
（运行 seam：`UiHandler` / `Prompt` / `TurnReport` / `ControlFlow` /
`CompletionProvider` / `CompletionItem`，ADR-0013 D1）、`app`（纯 reducer + draw）、
`run`（帧循环 + worker-thread runner；`lib.rs` 把它导出为 `slimcode_tui::run`）。
分层：

- **自有显示词汇（ADR-0014 D1/D2）**：TUI 不消费 `app` 的 `DisplayItem`。`RenderItem`
  载 agent 流输出（`Text` / `Reasoning` / `ToolStart` / `ToolResult`）与 CLI 自有的状态
  （`Notice` / `Error` / `UserPrompt` / `Usage { usage: FooterUsage, context: Option<ContextUsage> }` / `Branch` /
  `SessionChanged`），不含任何 `ai`/`core`/`app` 类型；`App::apply(RenderItem)` 是唯一
  入口，transcript 合并与工具配对规则仍是私有实现。三套词汇两层转换：`AgentEvent`
  （core）→ `DisplayItem`（app，共享 `map_event`）→ `RenderItem`（tui）；中间的适配器
  属于 **cli**（`cli/src/render.rs::TuiAdapter`，`Renderer` 实现），在 turn 的 worker
  线程上把每条 `DisplayItem` 转成 `RenderItem` 交给库的 emit 回调；`Turn` 与 `Stop` 被
  丢弃（transcript 无 turn 标记、stop 不渲染）。`FooterUsage` / `ContextUsage` 只保留平凡构造函数，token
  用量换算与 context 估算在 CLI 侧完成（估算器与压缩触发同源），故 TUI 源码不出现 provider 的用量类型
  与消息历史。Usage 的 context 为 `Option`：`SessionChanged` 把上一会话的 context 段置空，等 CLI 的
  后续 Usage 项重新建立（避免残留）。`app` 的显示契约
  （`DisplayItem` / `map_event` / `Renderer` / `usage_summary` / 共享 runner）保持原样。
- **运行 seam（ADR-0013 D1/D2）**：库入口是 `tui::run(terminal, app, handler)`——
  terminal 与 app 由 CLI 构造好，`handler` 是 CLI 实现的 `UiHandler`：

  ```rust
  pub trait UiHandler: Sync {
      fn on_effect(&mut self, effect: Effect, emit: &mut dyn FnMut(RenderItem)) -> ControlFlow;
      fn submit(&self, prompt: Prompt, emit: &mut dyn FnMut(RenderItem)) -> Result<TurnReport, String>;
      fn cancel(&self);
  }
  ```

  `on_effect` 在 UI 线程回答 reducer 的每个意图；`ControlFlow` 是 crate 自有的
  `Continue` / `Submit(Prompt)` / `Quit`（std 的 `ControlFlow` 载不了“请库跑一轮”），
  `Submit` 让**库**把该 turn 放到 worker 线程上跑 `submit`；`cancel` / `steer` /
  `follow_up` / `withdraw_pending` 由帧循环在 turn **运行中**调用（Esc / Enter /
  Alt+Enter / Esc 收尾），所以这几个方法都取 `&self`（`Sync`，turn 期间从 UI 线程与
  worker 并发可达；CLI 用互斥量满足它）。库负责通道、`event::poll(80ms)` 帧定时器、排空、`draw`、
  `app.tick()` 与 scoped worker；raw mode / alternate screen / 鼠标订阅 / 终端标题 / panic hook /
  退出码全在 CLI（鼠标滚轮：ADR-0017）。
- **`/` 补全来自注入的 provider（ADR-0014 D3）**：reducer 每次按键刷新弹框，但候选池
  由 CLI 在 `App::new` 时注入（`CompletionProvider::complete(&self, input) ->
  Vec<CompletionItem>`，`CompletionItem` 是 TUI 自己的类型）。CLI 的实现由
  `slimcode-commands` 的命令表 + skills store 拼成，所以 TUI 既无命令注册表也无 skills
  store；`/help` 文案、未知命令的 did-you-mean 与 skill 名解析都由 CLI 生成并以
  `RenderItem` 到达。
- **主题（ADR-0006 D1）**：唯一风格来源是 pi `dark.json` 的逐字十六进制；TUI 渲染只
  引用 token（`Token` 前景 / `BgToken` 背景），不出现裸颜色。现有测试把每个 token
  的 hex 钉死，换肤只需改一处表。
- **两级空格（markdown 渲染器 + transcript 行构造器）**：TUI 的呼吸感分两级。
  **markdown 文档内部**（`markdown` 渲染器）：相邻 block（heading / paragraph /
  code / blockquote / list / hrule）之间恰好一行空行，heading 因此总在其正文前得到
  空行；源码里连续空行塌陷为这一行（`pulldown-cmark` 对空行不发事件，渲染器只在
  block 前补一次空行，且该空行幂等：结尾已是空行就不再补）；blockquote 内的空行
  渲染为 `│ ` 行；文档结尾不输出尾随空行；list item **内部**相邻 block 不插空行
  （loose list 的项间空行是唯一例外，由列表几何单独负责）。**transcript 各 Entry 之间**（`app::all_rows`）：
  每个 Entry 上方恰好一行无样式空行（pi 的 `Spacer(1)`），启动头部在首位所以上方无空行，
  最后一个 Entry 之后不补空行；boxed 块（user prompt / tool）自己的内边距行与这行真空行
  同时保留。
- **列表几何（markdown 渲染器）**：无序项用 `- ` 前缀（`*` / `+` 归一到 `- `），有序项
  按列表起始号重编号（`N. `，尊重显式起始值）；checkbox（`[x]` / `[ ]` / `[X]`）按
  原样保留并沿用正文色（task-list 选项关闭，不合成不重染）；嵌套每层缩进四空格；首行
  前缀为 `缩进 + marker`，后续行（折行文本、第二段、嵌套列表、项内代码块）以前缀等宽的
  空格对齐到项文本下；项内段落各自成行；loose list（项间有空行）只在项之间插一行空行，
  最后一项之后不插（复用同一幂等 gap 助手，故不会与下一 block 的 gap 叠加）；折行宽度
  扣除 quote 前缀、缩进与 marker 宽度，所有行不超出 pane。
- **块感知 transcript（ADR-0006 D2）**：App 持有 `Vec<Entry>`（`Header` /
  `UserPrompt` / `Assistant` / `Thinking` / `Tool` / `Skill` / `Notice` / `Error`），不再是
  扁平的逐 kind 行；流式文本/思考相邻片段仍按“同 kind 合并”规则拼进同一条目。
  用户消息是 `userMessageBg` 整块背景的 boxed markdown；assistant 文本/思考按
  pi markdown token 渲染（thinking italic 灰）；工具调用由 start/result 配成单个
  状态色块（pending 深灰 / success 暗绿 / error 暗红背景，色带横贯整行宽度；内置工具的
  头部是 `toolcall` 模块产出的紧凑调用标题 —— `read <path>:<range>` / `ls <path>` /
  `grep /pattern/ in <scope>` / `$ command` 等，不再显示 JSON 参数区；未知工具保留
  bold 名 + pretty JSON 兜底；标题下方灰色输出，超过 `TOOL_PREVIEW_LINES=10` 折叠为
  `… (N more lines, Ctrl+O to expand)`，`Ctrl+O` 全局展开）；skill 激活是 `customMessageBg` 背景的
  `Skill` 条目，默认折叠为一行 `[skill] <name> (Ctrl+O to expand)`（不显示正文），同一 `Ctrl+O`
  展开为名称 + 正文 markdown；启动头部是 transcript 顶部的
  `Header` 条目（bold accent `slimcode` + dim ` v<version>` + 一行 dim 快捷键提示）；
  错误红字、notice dim；**不**渲染 turn 标记 / `done` 行 / 每轮用量行。`/new`、
  picker 载入会话会清空后重建会话视图（transcript 重插启动 Header、footer 用量归零、
  session id 更新、picker 关闭）。`/` 补全弹框是 SelectList 裸行样式（无边框、无标题，顶部一条
  全宽 `─` 分隔线（border 色）把弹框与上方 transcript 隔开；选中行
  `→` + accent、无反色，描述 muted，滚动标记 `(i/n)` muted），显示在输入框正上方。
- **Session picker 视图（ADR-0018 D2）**：`slimcode-tui` 的第一个（也是唯一的）非聊天视图，
  `App.picker` 非空时整帧只画 picker：`[1 行 header][Min(0) 列表][2 行 footer]`。
  header 左侧 `Sessions (this project)`、右侧 `N saved`；行 = `光标列(2) + 当前标记列(2) +
  标题 + 空隙 + meta`（`›`/`*` 标记、标题 `…` 截断、meta 右对齐、宽度不足时先丢 meta），
  选中行整行 `selectedBg` + 加粗，当前会话标题 accent；列表溢出时最后一行作 `(i/n)`
  指示（可见行数随减一），窗口 `offset` 保证选中行可见；空态显示
  `no saved sessions in this project`、提示行变 `Esc close`。picker 打开时
  `handle_key` 把按键全部交给 `handle_picker_key`（`↑`/`↓` 一行、`PgUp`/`PgDn`
  `PAGE_LINES` 行、两端 clamp；`Enter` 产 `Effect::LoadSession { id }` 并关闭；`Esc`
  关闭且无 Effect；Ctrl+C/Ctrl+D 仍退出；其余忽略），滚轮改移选中行（`WHEEL_LINES`）且
  不动 transcript 的 `scroll`/`follow`/滚动条淡出计数。
- **纯 App core（`app`）**：前端无关、无 I/O 的 reducer。持有 transcript、输入框、
  `history`（input history 快照）、`recall` 态、`completion`、`picker`（`Picker { rows,
  selected, offset }`）、`scroll` /
  `scrollbar_ticks`（auto 模式滚动条：出现后 ~1s 淡出，与 scroll 位置无关）、
  `content_width` / `view_height`（最近一次 draw 的 transcript 面板宽度/高度，
  行宽折行与滚轮溢出判定都依据它）、
  `status`（`cwd` / `session_id` / `branch` / `usage: FooterUsage` / `context: Option<ContextUsage>` / `running` /
  `spinner_frame`）、注入的 `completions` provider、全局 `tool_output_expanded`、
  `version`。`handle_key` / `handle_key_running` / `handle_mouse` / `tick()`（推进 spinner 帧、递减滚动条
  淡出计数）是纯 reducer；`Effect` 只有八个变体——`SubmitPrompt(Prompt)`（打字的 prompt
  或 recall 重跑，`Prompt.record` 决定是否写输入历史）、`Command { name, arg }`、
  `LoadSession { id }`（picker 回车选中行）、`Quit` /
  `QuitAfterTurn` / `CancelRunning`、`Steer(String)` / `FollowUp(String)`（turn 运行中的
  Enter / Alt+Enter，ADR-0033 D1/D3/D4）——**reducer 不解析命令语义**：`/` 开头的输入原样变成
  `Command`，含义（`/help` / `/new` / `/session` / `/usage` / `/history` /
  `/skills` / `/install-skill` / `/exit` / `/!!` / `/!N` / skill 触发 / 未知命令）全由
  CLI 在 `on_effect` 里决定（ADR-0013 D3）。`draw` 用 ratatui `TestBackend` 做帧缓冲测试
  （spec：好测试断言**帧缓冲**而非内部状态）。布局是 ADR-0007 D4 四区 dock：
  `[transcript(Min0) | popup(0|n) | input | footer(2)]`；补全弹框（0 行时收起）位于输入框
  正上方，开合只吃 transcript、不移动输入框；编辑器为无左右竖线/圆角的上下两条全宽 `─`
  横线，边框色蓝色（`border`）闲置 / 青色（`borderAccent`）运行中，右缘滚动条 thumb。
  输入历史 recall：输入框为空时 `↑`/`↓` 进入（最新一条开始），`Enter` 把选中的历史 prompt
  作为新一轮重跑（不再写入历史）；每轮提交时追加（不查重，同 `HistoryStore::append`）。
  滚动位置上限是 `max_scroll(total_lines, view_height)`（“面板始终填满 transcript”）：
  滚轮与 `PgUp`/`PgDn` 都不会把空白滚进视口（旧版“至少留一行”的上限会让到顶时只剩
  一行内容、其余是空白），内容不足一屏时两者都停在原处（ADR-0017 D5）。
  视口靠内容锚泊：`apply` 只在 `follow` 时重新锚到底部，否则把本次追加的行数加到
  `scroll` 上，所以上滚后（`follow == false`，滚轮或 `PgUp` 都一样）流式新内容**不会**把
  视口拽回底部，窗口停在原内容上（ADR-0017 D6）；`/new` 与 picker 载入换 transcript 仍整体
  `reset_view`。
  `handle_mouse`（ADR-0017）是与键盘 reducer 并列的鼠标入口，**无返回值**（滚轮不产生
  `Effect`）：只认 `ScrollUp`/`ScrollDown`，每格调用既有 `scroll_up`/`scroll_down` 3 行
  （`WHEEL_LINES`），坐标/修饰键/点击/按下释放/水平滚轮一律忽略；内容不足一屏时
  `scroll_up` 直接返回（`max_scroll == 0`），所以既不移动也不退出 follow/不重启滚动条
  淡出（滚轮与 `PgUp` 同一规则，只有一份）。它刻意**不**走 `PgUp`/`PgDn` 的
  “弹框优先”分支：弹框打开时滚轮仍滚 transcript（候选高亮不动），仍不进入输入历史
  recall。这些边界都是有意的、且逐条有单测钉死（弹框、指针坐标、短内容、点击/按下
  释放/水平滚轮零状态变化）：滚轮 ≠ `PgUp`/`PgDn` 的作用域优先级，事件坐标一律忽略
  （不按指针下区域分派）。
- **Footer / 状态指示器（ADR-0006 D5/D6）**：两行 dim footer 由纯函数拼装——第一行
  `~/cwd (branch) • session`（`footer::format_cwd_for_footer`：只在词法上位于 `$HOME`
  内时缩写为 `~` / `~/rel`），第二行 `stats_line_with_context`：dim 统计（`↑in ↓out Rcache WcacheWrite
  CH{pct}%`，零值省略；`format_tokens` 与 pi 同表：<1000 原样、<10k `x.xk`、<1M 取整
  `xk`、<10M `x.xM`、否则取整 `M`）+ 按等级着色的 context 段（`context_part(percent, window)`
  → `45.3%/200k`；`ContextLevel`：≤70 dim / >70 黄 / >90 红，仅该段着色）+ 右对齐的模型名，
  宽度不足时先截模型名、极端情况再连同统计+context 一起截。footer 的用量由
  CLI 每条 assistant 消息以 `RenderItem::Usage` 喂入（换算与 context 估算都在 CLI 侧），
  启动/`/new` 为 `0%/200k`、载入会话按恢复历史估算。运行中把 `⠋ Working...`
  （braille 帧、80ms 一帧）嵌入输入框上边框左侧，整行用运行色（borderAccent 青）渲染，
  其后跟一句运行中的按键提示（`Enter steer · Alt+Enter follow-up · Esc abort`，
  `RUNNING_HINT`；宽度不足时只留短状态），所以中途可用的手势恰好在其可用时可见；
  空闲恢复纯 `─` 上边框（不再占独立状态行）。
- **worker-thread turn runner（ADR-0006 D6/D6a，ADR-0013 D2）**：`run` 在提交一轮时建
  `mpsc::channel::<RenderItem>()`，用 `thread::scope` 起 worker 跑
  `handler.submit(prompt, &mut emit)`（`emit` 就是往通道 send 的闭包）；UI 线程留帧循环
  `event::poll(80ms)` 当帧定时器，poll 事件 + 排空通道（`app.apply`）+ `draw` +
  `app.tick()`，spinner 因此边 HTTP 等待边动画。运行中的按键走
  `handle_key_running` + `apply_running_effect`（副作用单独一个函数，无终端也能单测）：
  输入框**保持可编辑**，`Enter` → `handler.steer()`（并发 `prompt` 会被 SDK 拒绝，所以
  “运行中提交”就等于 steer），`Alt+Enter` → `handler.follow_up()`（app 层 would-stop
  钩子在同一回合内作答）；被接受后才在 transcript 里落一行 dim 斜体的
  `queued steering: …` / `queued follow-up: …`，送达时该行原位变成普通用户消息块；
  队列满则在 transcript 落一行错误并**把文本还给输入框**（`App::restore_input`），绝不
  静默丢字。`Shift+Enter` / `Ctrl+J` 换行，`↑`/`↓`/`Tab`/翻页键保持闲置语义（历史
  recall、`/` 补全、翻 transcript 只在闲置时有效），`/` 开头的输入运行中被拒绝并给出
  一行说明（命令语义只属于闲置态，`/help` 原样发给模型更糟）。裸 `Esc` →
  `handler.cancel()` 后立刻 `handler.withdraw_pending()`（`clear_pending()` 一次抽空两个
  队列）：抽回的文本按队列顺序还给输入框、`queued …` 行随之消失（CLI 持有
  `Arc<AgentSession>`，`submit` 开头由 SDK 重置 cancel；`TuiSession::cancel` 只调
  `abort()`，worker 在下一 runner 边界 /
  下个 socket chunk 中止在途请求，并杀掉 bash 子进程组；以 `StopReason::Cancelled` 静默
  结束、已流式内容保留、不进历史）；Ctrl+C / Ctrl+D → `Effect::QuitAfterTurn`，其余
  编辑键只进输入框。**鼠标事件在两条路径上都转发给 `app.handle_mouse`**（空闲态主循环 + 运行中轮询
  循环），所以运行中照常滚 transcript（3 行/格、滚动条淡出、上滚停跟随且新流式内容
  不把视口拽回底部），而滚轮既不会取消这一轮也不会成为输入（不产生 Effect）；运行中 `Esc` 取消、Ctrl+C/Ctrl+D
  标记退出后仍不变（ADR-0017 D1/D4/D6）。`handle.is_finished()` 门控 join，任何路径都先 join 再让 worker 归还会话
  （不变量：会话总被归还）。turn 的收尾由 SDK 完成（ADR-0022 D2）：会话持久化为**每条消息实时追加**
  （ADR-0009 D5），`run_turn_with_hooks` 的 sink 把进入历史的每条消息同时推进 session 并
  `store.append`（追加失败不打断 turn）；失败/取消且本轮已产出过消息时
  用 `append_closing` 追加一条带 `stop_reason`（`error`/`aborted`，写在记录信封）与短文本
  的 assistant 消息收尾，保证日志不悬在工具批次上；一轮在首个 assistant 前失败则不产生
  任何文件。`submit` 返回 `Err` 时库把它渲染成一行错误（SDK 已先关好日志）。
- **注入消息的回放诚实性（ADR-0033 D6）**：steering / follow-up 送达后就是一条普通用户
  消息（同时进 history、JSONL 日志与 `SdkEvent::Message`），不带任何 tag 或 metadata。
  TUI 因此只做一件事：把自己排队的那行 `queued …` 在送达时**原位**换成普通用户块
  （`RenderItem::UserPrompt`，与打字 prompt 同一渲染）。**会话重放（picker 载入 /
  `/session`）无法区分注入的用户消息与用户亲手输入的 prompt**——两者在日志里逐字相同，
  TUI 不假装能区分（pi 有同样的限制）。
- **测试 seam**：决定逻辑都在 `app` 纯 core 与 `footer`/`git` 纯函数里（帧缓冲测试、
  纯单测）；`run` 只有原始 I/O + 通道搬移，但运行中的按键副作用单列成
  `apply_running_effect`，用一个记录调用的假 handler 在无终端下断言（Enter → steer、
  Alt+Enter → follow-up、Esc → cancel + withdraw 回输入框、队列满 → 错误行 + 文本回填）。
  CLI 侧有 handler 测试（脚本化 provider +
  记录 emit 的闭包：命令语义、skill 解析、重跑、会话落盘、失败收尾、并发拒绝、cancel
  重置、运行中 steer / follow-up 进入下一次请求、中止抽回不再送达、队列满报容量）与表驱动适配器测试（覆盖每个 `DisplayItem` 变体，含被丢弃的 `Turn`/`Stop`）；
  tmux 冒烟在 `crates/cli/tests/tui_smoke.rs`（无 tmux 自动跳过）：`Tmux::new()` 给
  `new-session` 显式传 `bash --noprofile --norc -i`，不继承 `~/.tmux.conf` 的
  `default-shell` / `default-command`（登录 zsh 拿不到 history lock 时会吞掉注入按键）；
  对本地 mock SSE 服务器起真终端，capture-pane 断言头部/色块 prompt/markdown 思考/
  工具块/spinner 动画（已嵌入上边框）/footer 两行/补全弹框/滚动/改尺寸 dock 固定/
  OSC 0 标题/Ctrl+C 退出/Esc 中途取消（spinner 消失、已流式 partial 文本保留、
  无错误文本、下一 prompt 正常运行）。
- **one-shot 与 TUI 不漂移**：两端的 `DisplayItem` 映射、`usage_summary` 措辞与
  `ContextBuilder` 上下文组装仍来自 `app`；回合编排两端共用 SDK 的 `AgentSession::prompt`
  （ADR-0022）；one-shot 从一开始就不经 TUI crate。

### crates/cli 唯一二进制 = 总入口（`slimcode`）

唯一的二进制入口（ADR-0011 D3），SDK 之上的薄壳（ADR-0022）：argv / 模式选择 /
终端 / 配置解析（启动时冻结）/ `/` 命令语义 / 输入历史 / 会话 picker 列表 /
两个显示适配器（one-shot 文本与 TUI）/ 会话对象管理（创建、切换、dispose `AgentSession`）
全在这里；TUI 只是它进入的一个库，回合编排由 `slimcode-sdk` 统一提供。I/O 与
逻辑分离（`run(args, out, tty)` 便于测试），按启动规则分派（`std::io::IsTerminal` 判定
stdout 是否 TTY）：

- `--help` / `-h`：打印用法后退出；
- `slimcode config`：第一个参数为 `config` 时特判为子命令（先于 prompt 解析）→
  `config_cmd` 模块（交互壳 + 写回）：stdin/stdout 行输入逐项询问缺失的
  model / base_url / api_key（已有值显示为默认、回车保留），合并核心是
  `app::config::merge_config_toml` 纯函数，写回后（Unix）若含 api_key 则
  chmod 600 并打印文件路径；非 TTY / 多余参数报错；不处理 cache（保持手动编辑）；
- **one-shot**：`slimcode "<prompt>"`（可 `--cwd <dir>`、`--model <model>`、
  `--base-url <url>`、`--api-key <key>`）建 `persist: false` 的 `AgentSession`：先取
  `session_options::frozen_session_options` 的冻结结果（`with_home` pin 住 home + 冻结配置 +
  skills 快照），再追加 `with_persist(false)`；开头的 `/skill:name` 先被 `normalize_skill_trigger`
  改写为 `/{name}`（one-shot 没有命令解析器），订阅 `Display` 事件流式渲染（`TextRenderer`），
  跑一轮 `prompt`；上下文组装（skill 广告 / 环境 / context files）与八工具循环都在 SDK 内
  （ADR-0022）；**不落盘会话**（ADR-0009 D5：无交互式会话工作流（picker），与 TUI
  「首个 assistant 前失败不建文件」规则一致；`main` 里的启动 `cleanup_empty` 仍执行）；
- **chmod 提示**：`load_app_config` 之后，若 `ApiKeySource::File` 且（Unix）
  `config.toml` 权限 `mode & 0o077 != 0`，stderr 打印 `chmod 600 <path>` 提示（one-shot
  与 TUI 共用此打印点，TUI 进 alternate screen 前已打过）；非 Unix 跳过；
- **无 prompt + TTY**：交给 `tui::run`（`cli/src/tui.rs`）启动全屏 TUI（见上节）：
  经 SDK 建首个 `AgentSession`（同一个基座的冻结配置 + skills 快照，交互侧只追加条件续会 id 与
  注入的 provider / tools）、建 `App` 与
  `TuiSession` handler、进 raw mode/alternate screen、
  设标题、跑 `slimcode_tui::run`、退出前恢复终端；
- **无 prompt + 非 TTY**：在配置解析前就以明确错误退出（非零退出码）。

模块：

- `tui`：TUI 入口与 handler（ADR-0013）。`run` 拥有进程生命周期（raw mode / alternate
  screen / 鼠标订阅 / 终端标题 / panic hook / 退出码）：进入 TUI 时发最小鼠标订阅
  `?1000h`+`?1006h`（DECSET press/release + SGR 坐标，**不**订阅 motion、不发
  `XTSHIFTESCAPE`），`restore_terminal()` 发其逆向 `?1006l`+`?1000l`，panic hook 复用
  同一恢复函数，所以异常退出也不会把鼠标留在 app 手里（ADR-0017 D2/D8）；`TuiSession` 实现 `UiHandler`，持有
  `Inner { session: Arc<AgentSession>, adapter: Arc<Mutex<TuiAdapter>> }`（ADR-0022 D2）：`submit` 短暂
  取锁克隆 `Arc` 后调 `prompt`（锁不跨回合），`cancel` 只调 `abort()`（永不等待会话锁），`/new` 与
  加载只在 worker 空闲时替换并 dispose 旧会话；session store（picker 列表）、input history、skills、home
  由 CLI 持有并传入，回合编排（prompt 记录、标题推断、落盘、失败/取消收尾、自动压缩、skill read 拦截）
  全在 SDK。命令语义仍在 CLI（**全部命令语义**（`/help` / `/new` / `/session` /
  `/usage` / `/compact` / `/history` / `/skills` / `/install-skill` / `/exit` / `/!!` /
  `/!N` / skill 触发 / 未知命令 + did-you-mean））。每轮 `Completed` 后 SDK 按
  `compaction::should_compact` 自动压缩（剩 ≤16k 空 context 才触发），从回填后的会话状态渲染
  `usage + "context compacted: X → Y tokens"`；`/compact` 走 `compact_now()`（强制压缩、单飞），
  成功按返回值渲染同一组行、失败渲染错误行；两条路径渲染一致。`/session` 在 UI 线程同步扫 `store.entries()`，把每个摘要拼成
  `SessionRow { id, title: title ?? id, meta: "N msgs  YYYY-MM-DD HH:MM" }` 后发
  `RenderItem::SessionPicker { rows }`；`Effect::LoadSession { id }` 经 `with_session_id` 建续会（SDK 内部
  宽容回放，repair 计数提示已移除，ADR-0022 D5），先发 `SessionChanged` 再发 title/`loaded session`
  notice（否则清屏会
  吃掉提示），**随后把该会话的历史消息重放为 transcript 条目**（`history_to_render_items`：
  user prompt 框 / assistant 文本 / 成对的工具 start-result 块 / `CompactSummary` 压缩边界
  notice），屏幕恢复这段对话而非停在
  header，且选中当前 session 时直接 no-op（ADR-0018 D3）。`CliCompletions` 是注入 TUI 的 `/` 候选 provider（命令表 + skills 快照，
  `/install-skill` 后就地刷新）。
- `render`：两个 `Renderer` 实现。`TextRenderer` 把共享 `DisplayItem` 流（流式文本 / 流式思考 / 结构行 / 用量汇总）渲染为终端输出，原始 tool_call delta 与
  `Done` 事件被抑制；流式文本与思考（带 `> ` 前缀）按 delta 拼接、不逐 delta 换行，换行只来自内容本身的 `\n`，结构行（工具开始/结果、停止标记、turn 标记）总是另起一行；事件→DisplayItem 的映射是共享的 `app::render::map_event`。
  `TuiAdapter`（ADR-0014 D2）是 Send + Sync 的状态对象：持有自己的
  `Mutex<LiveUsageView>`（session 消息历史 + 累计用量，由 SDK 的 `SdkEvent::Message` 更新），
  `render(item, emit)` 按调用传入 emit，在 turn 的 worker 线程上把每条
  `DisplayItem` 转为 `slimcode_tui::render::RenderItem`；`Turn`/`Stop` 丢弃，`Usage` 经
  `to_footer_usage` 完成 `TokenUsage → FooterUsage` 换算、并以 `to_context_usage`（与压缩触发同一
  `chars/4` 估算器与 200k 窗口）从 `LiveUsageView` 组装 context 段（表驱动单测覆盖每个变体）。
  `DisplayItem` / `Renderer` / `map_event` / `usage_summary` / `run_turn` 仍全在 `app`
  （ADR-0004 未变）。
- `session_options`：启动期会话 options 的**唯一**归属。`frozen_session_options(cwd, home, &config,
  &skills)` 把启动时解析好的 `ProviderConfig`、pinned home、cwd 与 skills 快照组装成
  `AgentSessionOptions`（ADR-0022 D5：override 在 SDK 四层解析里优先级最高，所以 `/new` 与续会
  复现的是启动值而不是重读 `config.toml`）。它只搬值：不读环境、不碰文件、不解析配置。两条启动
  路径的差异留在各自调用点（one-shot 的 `with_persist(false)`；交互式条件追加 `with_session_id`
  与注入的 provider / tools），因此基座的签名里没有「哪条路径」的开关。
- provider + 工具构造（默认八工具绑定会话自己的 `CancelToken`）由 `create_agent_session` 统一完成
  （ADR-0022 D3），one-shot 与 TUI 都消费 SDK 的 `AgentSession`，两端不各自实现。

交互能力（历史 recall、`/` 命令、skills、`/new`、`/session`、`/exit`）已整体移入
TUI（`slimcode-tui`，见上节），行式 REPL 已移除（见 ADR-0003）。

core crate 的 `core` 模块 `pub use session::{Message, Role, ToolCall}`，CLI 统一从
`slimcode_core::agent` 引用消息类型。

### crates/ffi 纯 C ABI（`slimcode-ffi`）

`crates/ffi` 是 `slimcode-sdk` 之上的薄 ABI 层（ADR-0023），给非 Rust 宿主（Node ≥ 26 的内建
`node:ffi`、Python 的 ctypes/cffi、C）一个进程内入口，而不是起子进程解析终端输出。
`crate-type = ["cdylib", "rlib"]`，依赖只有 `slimcode-sdk` + `serde`/`serde_json`（含
`[dev-dependencies]`）；架构测试 `crates/cli/tests/architecture.rs::ffi_depends_on_sdk_only`
把 `ffi → 仅 sdk` 这条边界钉死。`cdylib` 是宿主 `dlopen` 的发布产物
（`libslimcode_ffi.{dylib,so,dll}`），`rlib` 是集成测试能 `use slimcode_ffi::…` 并直接
`unsafe` 调用符号的前提（仅 cdylib 时连 `use` 都解析不了，E0433）。

契约载体是手写头文件 `crates/ffi/include/slimcode.h`：符号与签名、返回码、字符串所有权、
thread-local 错误、线程语义与 ABI 版本（当前 1；只有不兼容的签名 / 返回码 / 所有权变化才升版本，
新增符号与可选 JSON 字段是加法）——ticket 05 的 `steer` / `follow_up` / `clear_pending` 以及
ADR-0037 的 `prompt_with_system` / `chat` 都是这么加进来的：五个新符号叠加在原有 13 个之上，
老符号一字未改，版本仍是 1。`tests/abi_contract.rs::the_abi_is_exactly_the_spec_symbol_set`
断言头文件声明的符号、测试里 `ABI_SYMBOLS` 记录的 ABI 清单（现为 18 个）与
`src/**/*.rs` 里定义的 `slimcode_*` 符号三者相等，头文件不会与实现漂移。

模块（`src/`）：`error.rs` thread-local `last_error`；`handle.rs` 进程级句柄注册表
（`Arc<SessionHandle>`，指针作 key）与 per-handle 事件队列（`Mutex<VecDeque>` + `Condvar`）；
`options.rs` 选项 JSON → `AgentSessionOptions`；`wire.rs` `SdkEvent` → 扁平 wire JSON 的穷尽映射；
`abi/{session,events,lifecycle,state,compact,steering,system_prompt,chat}.rs` 八个文件按符号分组。

#### 符号表（ABI version 1，共 18 个）

| 符号 | 返回 | 语义与所有权 |
| --- | --- | --- |
| `slimcode_abi_version()` | `uint32_t` | 本库实现的 ABI 版本（当前 1）；无前置条件、永不失败 |
| `slimcode_session_create(options_json)` | `void*` | 成功 = 不透明句柄（归调用者，直到 `dispose`）；失败 = `NULL` + `last_error` |
| `slimcode_session_prompt(session, text)` | `int32_t` | 同步跑完一整轮：`0` Completed / `1` Cancelled（非错误）/ `-1` + `last_error`；按句柄单飞 |
| `slimcode_session_prompt_with_system(session, text, system)` | `int32_t` | ADR-0037 新增：仅 exact 模式会话接受，`system` 为本回合一次性精确 system message（空串合法、`NULL` 报错）；返回码 / 错误规则同 `prompt`，不写进历史与日志，下回合回到 base |
| `slimcode_session_chat(session, parts_json)` | `int32_t` | ADR-0037 新增：`parts_json` 是 SDK `Part` serde 形状的 JSON 数组（`{"type":"text","text":"…"}` / `{"type":"image","data_url":"…"}`），空数组 / 全空文本由 SDK 拒绝；返回码 / 错误规则同 `prompt`，无 combined parts-plus-system 入口 |
| `slimcode_session_next_event(session, timeout_ms)` | `char*` | 成功 = 一条事件 JSON（`free_string` 释放）；`timeout_ms < 0` 无限等待、`0` 轮询、`> 0` 至多等该毫秒数；超时 / 空轮询 / `dispose` 唤醒 = `NULL` 且 `last_error` 为空，句柄无效 = `NULL` + `last_error` |
| `slimcode_session_compact_now(session)` | `char*` | 成功 = `{"before":N,"after":M}`（释放同上）并往队列推一条 `compacted`；失败 = `NULL` + `last_error`（历史不变）；与 `prompt` 单飞互斥 |
| `slimcode_session_abort(session)` | `void` | 任意线程、任意时刻可调；只碰取消令牌、不等会话锁；无回合 / `NULL` / 未知句柄 = no-op；既不设也不清 `last_error` |
| `slimcode_session_dispose(session)` | `void` | dispose SDK 会话、唤醒 `next_event` 等待者（`NULL`）、丢弃未取事件、句柄失效；`NULL` / 未知 / 二次 `dispose` = 静默 no-op（不碰 `last_error`） |
| `slimcode_session_id(session)` | `char*` | 会话 id（`slimcode-<unix>-<pid>-<n>`）；`free_string` 释放；`NULL` / 失效句柄 = `NULL` + `last_error` |
| `slimcode_session_title(session)` | `char*` | 推断出的标题；无标题 = 空串（从不是 `NULL`）；释放同上 |
| `slimcode_session_usage_json(session)` | `char*` | 累计 token 用量的 JSON 对象（与 `usage` 事件载荷同形）；释放同上 |
| `slimcode_session_messages_json(session)` | `char*` | 历史 `AgentMessage` 的 JSON 数组（会话日志形状）；释放同上 |
| `slimcode_session_steer(session, text)` | `int32_t` | 排队一条 steering 消息：`0` 已接受 / `-1` + `last_error`（句柄无效 / 已 dispose、`text` 为 `NULL` 或非 UTF-8、队列满并点名容量 64）；任意线程可调、不等会话锁 |
| `slimcode_session_follow_up(session, text)` | `int32_t` | 排队一条 follow-up 消息：返回码与失败面同上；同一回合多跑一次迭代，不伪造第二个回合 |
| `slimcode_session_clear_pending(session)` | `char*` | 撤回未交付的条目：成功 = `{"steering":[…],"follow_up":[…]}`（释放同上，两数组总在、各按 push 顺序）；`NULL` + `last_error` = 句柄无效；撤回的东西永不交付 |
| `slimcode_last_error()` | `const char*` | 本线程最近一次错误，或 `NULL`；库所有、**不可** `free_string`。规则只写一次：每个可失败入口进入时清空旧消息、失败时设置新消息，从不碰它的是 `slimcode_abi_version` / `slimcode_session_abort` / `slimcode_session_dispose` / `slimcode_last_error` / `slimcode_free_string`，所以指针在同线程下一次**会更新它的**调用前有效（要留就自己拷贝） |
| `slimcode_free_string(s)` | `void` | 释放库返回的字符串；`NULL` = no-op；不得传 `last_error` 的指针、不得二次释放 |

#### 排队用户输入：steering / follow-up / 撤回（ticket 05）

`prompt` 按句柄单飞，但人往往在回合跑着的时候还想补一句话。三条符号把 SDK 的排队用户输入
（ADR-0033）暴露给非 Rust 宿主，两个队列都按 64 条封顶、边界全量 drain：

- **`steer`**（steering 消息）：在模型下一次请求前作为普通用户消息进历史；如果 agent 已经在收尾，
  则在 would-stop 边界被取走，所以最后一刻敲的话不会搁浅。在途的 provider 请求与工具调用不会被打断。
  没有回合运行时排队，它会跟在下一个 `prompt` 之后进入那一回合的首次请求。
- **`follow_up`**（follow-up 消息）：只在 agent 本来要停下时消费，让同一回合多跑一次迭代——
  没有新 `prompt`，也没有第二个 `turn_finished`。prompt 之前排队，就在那次回合的首个回答之后回答。
- **`clear_pending`**：一次抽干两个队列并把文本交回宿主（`{"steering":[…],"follow_up":[…]}`, 
  各按 push 顺序；上一回合结束时被降级的 steering 会在 `follow_up` 里），宿主可以塞回输入框。
  撤回的东西**永不**交付：在途请求与已进历史的消息不受影响，所以回合跑着的时候也能撤回。

三条都可以在 `prompt` 阻塞于 provider / 工具时从任意线程调用（只碰共享队列，不等会话锁）。队列满
是显式错误并点名容量（`64`），文本不会静默丢失；唯一的丢弃路径是 `dispose`，它按 teardown 语义
清空两个队列并让之后的 `steer` / `follow_up` 返回 disposed 错误。

**重放诚实性**：交付的 steering / follow-up 就是**普通用户消息**——同一个 `message` 事件、
同一个 `messages_json` 条目、同一条 JSONL 记录，**没有任何 tag 或 metadata**。因此重放（续会、
`messages_json`、会话日志）**无法**区分注入的用户消息与用户手敲的 prompt；这是 pi 同样的已知限制，
文档如实写下而不是假装能区分。需要区分时只能由宿主自己记。本 ABI 也**没有**队列状态事件：
待交付内容只能靠 `clear_pending` 的返回观察（SDK / FFI 层都没有队列事件；GUI 宿主自己定义了
`queue` wire 事件镜像待交付列表，见下文 GUI 一节）。

#### 选项 JSON（`slimcode_session_create`）

一个 UTF-8 JSON 对象；未知字段报错（`deny_unknown_fields`，防 `api_key` 拼错被静默忽略）：

```json
{ "cwd": "/path", "persist": true, "session_id": "slimcode-…",
  "base_url": "http://…", "model": "…", "api_key": "…",
  "cache": false, "home": "/path/to/slimcode-home",
  "system_prompt": "…", "system_prompt_exact": false,
  "thinking": true, "temperature": 0.7,
  "run_config": { "parallel_tools": true, "max_iterations": 10, "timeout_ms": 5000 } }
```

- 前八个字段省略时回落 SDK 的四层配置解析（显式选项 > 环境变量 > `config.toml` > 默认值）；
  `system_prompt` / `system_prompt_exact` **没有**环境变量与 `config.toml` 层，省略即 SDK 默认
  （不写 base prompt、exact 模式关）——宿主只能通过选项 JSON 给它们；
- `persist` 缺省即 `true`，与 SDK/CLI 一致（ADR-0021 D3）：不写选项 = CLI 等价行为；
  `persist: false` + 临时 `home` = 零文件会话；`session_id` 与 `persist: false` 同时给 = 创建失败
  （没有 store 的续会是静默的谎言）；
- `home` 钉住 slimcode home（会话日志根、skills、AGENTS.md 发现）；`cwd` 是工具与项目解析的基准；
  `base_url` / `model` / `api_key` / `cache` 是 provider overrides；
- FFI **不暴露** provider / tools / skills 注入：Rust trait 对象与工具闭包跨不了 C ABI，宿主唯一
  可替换的外部依赖是 HTTP 端点（`base_url`）——测试与 demo 因此伪造端点而不是 provider，保证
  被测产物 == 发布产物；
- 两个 prompt 字段镜像 SDK 的 **Exact system prompt** 能力，字段名与语义都照抄，不另起一套：
  `system_prompt` 是宿主自有的 base system message 全文，`system_prompt_exact` 是选 exact 模式的
  布尔。**exact 模式开** = provider 收到的 system message 就是这段文本（没给 `system_prompt`
  时是 SDK 默认 base prompt），不追加 `## Environment` / `## Project context` / `## Skills`；
  **exact 模式关（默认）** = 宿主文本当 base，那三段照常追加在后面。
- `thinking`（bool）/ `temperature`（number）是循环迭代请求的静态默认，镜像 SDK 的
  `with_thinking` / `with_temperature`；省略即 SDK 默认（thinking 开、temperature 不上线）。
  嵌套 `run_config` 镜像 `RunConfig`：`parallel_tools`（bool，默认 true）、`max_iterations`
  （非负整数，默认无上限）、`timeout_ms`（非负整数毫秒，转 `Duration`，默认无超时）。
  `run_config` 只给部分字段时从 SDK 默认出发只覆盖给定字段；`deny_unknown_fields` 在顶层与
  `run_config` 内都生效，`max_iterations: 0` / `timeout_ms: 0` 等边界值原样透传；全部字段都是
  创建期配置、不持久化，续会要重发。
- ADR-0037 另加两个**加法**符号 `slimcode_session_prompt_with_system` / `slimcode_session_chat`
  （见上表）：前者是 exact 会话的单回合 system 覆盖，后者接收与 message 事件共用的 part JSON；
  不新增组合 parts-plus-system 入口，ABI 版本仍为 1。回调钩子（`after_iteration` /
  `provider_policy` / `after_turn`）与异步门面（`prompt_async` / `event_stream`）仍是 SDK 专属，
  C 面没有 callback ABI；宿主继续自己 pump 事件队列。
- bridge 不做归一化：空的、超长的、CJK 的字符串原样过线，不 trim、不截断、不改写（JSON 传输当然
  要转义引号与换行，那是编码器的事，不是对值的加工）；类型不对或拼错键则是创建期错误，永不静默
  回落到默认 prompt。
- system message 每回合重新派生、**从不**写进 Session 或它的 JSONL 日志，所以续会
  （`session_id`）必须把这两个选项再发一遍才能拿回同一段 system message；回合末压缩用自己固定的
  摘要 system message，exact 模式只管 agent 回合的请求，不管压缩摘要；
- 两个 system prompt 字段本身是纯增量 JSON 面：省略它们的老宿主 system message 一个字节都不变；
  后续 ADR-0037 的两个符号也是加法的，不动 `abi_version` 与头文件 guard。

#### 事件 JSON（`slimcode_session_next_event`）

`create` 时为句柄订阅一个 SDK 监听器，把每个 `SdkEvent` 编码成一条扁平 JSON（`kind` 字段）推入
该句柄的队列；宿主 `switch (event.kind)` 消费。映射在 `wire.rs` 里对 `SdkEvent` / `DisplayItem`
穷尽 match（无 `_` 分支），所以 `DisplayItem` 新增变体时 FFI 编译失败，逼着 wire 契约与头文件
一起更新；`DisplayItem` 本身不加 `Serialize`（serde 的 internally-tagged 表示装不下
`Text(String)` 这类 newtype-in-primitive 变体）。

```json
{"kind":"turn","turn":1}
{"kind":"reasoning","text":"…"}
{"kind":"text","text":"…"}
{"kind":"tool_start","tool_call_id":"…","name":"…","arguments":"{…}"}
{"kind":"tool_result","tool_call_id":"…","name":"…","ok":true,"result":"…"}
{"kind":"stop","reason":"completed"|"cancelled"}
{"kind":"usage","usage":{"prompt_tokens":0,"completion_tokens":0,"total_tokens":0,
                         "prompt_tokens_details":{"cached_tokens":0,"cache_creation_input_tokens":0}}}
{"kind":"message","message":{"kind":"llm","…":"…"},"usage":null}
{"kind":"turn_finished","stop_reason":"completed"|"cancelled"}
{"kind":"compacted","before":0,"after":0}
```

ADR-0039 追加的语义生命周期 kind 不改上面任何旧 kind 的 payload 或相对顺序；每个都带
`run_id`、`turn_kind`（`attended` / `unattended`）与宿主自有字符串的 `extensions` map，
未知 kind 的宿主可以直接忽略，`abi_version` 仍为 1：

```json
{"kind":"task_started","run_id":"…","turn_kind":"attended","extensions":{…}}
{"kind":"task_completed","run_id":"…","turn_kind":"attended","extensions":{…},"stop_reason":"completed"}
{"kind":"task_failed","run_id":"…","turn_kind":"attended","extensions":{…},"error":"…"}
{"kind":"pre_iteration","run_id":"…","turn_kind":"attended","extensions":{…},"iteration":1}
{"kind":"post_iteration","run_id":"…","turn_kind":"attended","extensions":{…},"iteration":1}
{"kind":"assistant_message","run_id":"…","turn_kind":"attended","extensions":{…},"message":{…},"usage":null}
{"kind":"tool_call","run_id":"…","turn_kind":"attended","extensions":{…},"tool_call_id":"…","name":"…","arguments":"{…}"}
{"kind":"tool_result_event","run_id":"…","turn_kind":"attended","extensions":{…},"tool_call_id":"…","name":"…","ok":true,"result":"…"}
{"kind":"approval_redeemed","run_id":"…","turn_kind":"attended","extensions":{…},"approval_id":"…"}
```

`tool_result_event` 是语义生命周期结果；旧的 `tool_result` 仍是流式 DisplayItem，形状不变。

- `message.message` 用会话日志的 `AgentMessage` 形状（`{"kind":"llm",…}` /
  `{"kind":"compact_summary",…}`），因此队列、`messages_json` 与 JSONL 会话日志可以共用一个
  解码器；user 消息的 `parts` 可含 text / image（`{"type":"image","data_url":"…"}`），与
  `slimcode_session_chat` 的输入同形；用户 prompt 与工具结果的 `usage` 为 `null`，assistant
  回复带本请求的 usage；
- 交付的 steering / follow-up 消息就是普通的用户 `message` 事件（见上文「排队用户输入」），
  **没有**标记字段，看上去与手敲的 prompt 一模一样——重放区分不出二者；
- `usage.usage` 是 `TokenUsage` 的 serde 序列化：端点没报 `prompt_tokens_details` 时该字段是
  `null`（**不**归一化零对象），读的时候要防御；
- 一个纯文本回合的顺序：用户 `message` → `turn` → 流式 `reasoning`/`text` → assistant `message`
  （带 usage）→ `usage` → `stop` → `turn_finished`（权威的回合结束，总在最后；回合末自动压缩的
  `compacted` 可能跟在它之后）。生命周期事件插在其中：`task_started` 在最前，
  `pre_iteration` 在每个 provider 请求前，`post_iteration` 在工具批之后，
  `task_completed` / `task_failed` 在 `turn_finished` 之前；上述旧 kind 的相对顺序不变。
  在到达 provider 之前就失败的回合没有 `stop` 与 `turn_finished`，失败由 `prompt` 返回码 +
  `last_error()` 表达；
- `next_event` 的两种 `NULL` 不同：等待中被 `dispose` 唤醒 = 「会话结束了」，不是错误（`last_error`
  为空）；**调用时**句柄就 `NULL` / 未知 / 已 dispose = 错误（`last_error` 非空）。两者同为
  `NULL`，只能靠 `last_error` 区分。

#### 错误、所有权与线程语义

- 失败一律 `NULL`（指针返回）或 `-1`（`int32_t`）**加** thread-local `slimcode_last_error()`。
  规则只写一次：每个可失败入口进入时清空旧消息、失败时设置新消息；从不碰它的是
  `slimcode_abi_version` / `slimcode_session_abort` / `slimcode_session_dispose` /
  `slimcode_last_error` / `slimcode_free_string`，所以 `last_error` 的指针库所有、
  **不可** `free_string`，在同线程下一次**会更新它的**调用前有效（要留就自己拷贝），
  跨线程互不可见（新线程从空开始）；
- 库返回的每个字符串（`session_id` / `title` / `usage_json` / `messages_json` / `next_event` /
  `compact_now` / `clear_pending`）都由库分配，宿主用 `slimcode_free_string` 释放恰好一次；`free_string(NULL)` 是 no-op。
  每个返回串都是 UTF-8：内部 NUL 字节无法存在于 C 字符串，会被转义成两个字符 `\0`（反斜杠 + 零），
  不截断、不丢载荷；
- `next_event` 的两种 `NULL` 靠 `last_error` 区分：超时 / `timeout_ms: 0` 空轮询 / 已阻塞时
  `dispose` 唤醒 → `NULL` 且 `last_error` 为空（「暂时没有」/「会话结束了」，不是失败）；
  调用时句柄就 `NULL` / 未知 / 已 dispose → `NULL` 且 `last_error` 非空；
- `Cancelled` 不是错误：`prompt` 返回 `1`、`last_error` 保持空；已流出的 partial 文本只作为 display
  事件交付、不进历史（ADR-0019 D3 的取消边界，provider 丢弃残缺的 SSE 尾巴）；
- 每个**可能失败**的 `extern "C"` 函数体跑在 `catch_unwind` 里：panic 转成错误码，绝不跨 ABI unwind（唯一例外是只加载常量的 `slimcode_abi_version`）；
- 线程语义：`create` / 只读访问器 / `prompt` / `compact_now` / `dispose` 任意线程可调；`prompt` 与
  `compact_now` 按句柄单飞（对方在跑时第二个调用立即失败，带 `"a turn is already running"`）；
  `steer` / `follow_up` / `clear_pending` 也只碰共享队列、不等会话锁，回合跑着时任意线程可调；
  `abort` 任意线程、任意时刻（含 `prompt` 阻塞在 provider / 工具里时）只碰取消令牌、不等会话锁；
  `next_event` 故意阻塞调用线程——C 侧永不回调进宿主语言，所以宿主自己决定 pump 放在哪个线程；
- 句柄：一个句柄一个会话（`create` 的选项里只有 `session_id` 续会，没有多会话管理）；`dispose`
  唤醒阻塞的 `next_event`（`NULL`）、丢弃未取事件、使指针失效，之后该指针不得再用、二次 `dispose`
  是 no-op；`abort(NULL)` / `dispose(NULL)` 是静默 no-op。默认八工具绑定会话自己的取消令牌，
  所以 `abort` / `dispose` 也会杀掉在途 `bash` 子进程；
- 队列无界：事件不丢不合并（当前 wire 类型不可能编码失败；万一失败，监听器把它记进回合线程的
  `last_error`，而不是静默丢弃），宿主必须在回合进行时及时取走；ABI v1 不提供跨句柄多路复用，
  一个会话一个 pump 线程（或 `next_event(handle, 0)` 轮询）。

#### 验收证据：Node demo

前提：Node ≥ 26（内建 `node:ffi`）、`cargo`、Linux / macOS。一条命令（任意 cwd 可跑，
沿用 `CARGO_TARGET_DIR`）：

```bash
bash crates/ffi/demo/run.sh
```

它先 `cargo build -p slimcode-ffi`，按平台解析 `libslimcode_ffi.{dylib,so}`，然后依次跑两个
零依赖 Node 脚本，任一失败即非零退出：

- `node/smoke.mjs`（10 项检查）：ABI 版本、选项 JSON 创建、只读访问器、结构化错误路径、
  dispose 幂等与字符串所有权；
- `node/demo.mjs`（61 项检查，验收主体）：六段自断言——工具回合 + 实时事件流（worker 线程跑
  `prompt`、主线程 pump 同一句柄）、跨线程 `abort`（`prompt` 返回 1、partial 文本不进历史）、
  只读访问器与事件流逐条对照、持久化（`persist: false` 零文件、JSONL 落盘位置、`session_id`
  续会回放并追加）、排队用户输入（主线程在回合中途 `steer`、prompt 前 `follow_up`、`clear_pending`
  交回两个队列且撤回文本既不进请求也不进历史、64 条封顶与满队列显式错误、disposed 句柄拒收）、
  坏选项错误路径。

全部通过时打印 `PASS: slimcode-ffi Node demo — 61 checks` 与
`PASS: slimcode-ffi demo (2 script(s))`；任何一项失败打印 `FAIL <检查名> — <细节>` 并非零退出。
`node:ffi` 在 stderr 打印一行 `ExperimentalWarning: FFI is an experimental feature…` 是正常的、
**不是失败**；`--no-experimental-ffi`（或 `NODE_OPTIONS`）会禁用该模块，脚本会直接报错。
更老的 Node 可用 koffi 等第三方绑定同一份 cdylib 与头文件——`demo/README.md` 记了这条替代路径，
仓库**不提供**适配代码。demo 完全离线、不需要 API key：伪 Bailian SSE 端点绑在 `127.0.0.1:0`，
会话 `home` / `cwd` 都在 `mkdtemp` 临时根下，不读不写真实的 `~/.slimcode`。
`compact_now` 不在 Node demo 里（由 `crates/ffi/tests/compact_now.rs` 覆盖）；ABI 的各条行为路径
（文本回合 / 工具回合 / 失败回合 / 单飞 / 取消 / 持久化 / 并发句柄）由 Rust 集成测试用一个
stdlib-only 的 mock SSE 端点覆盖，`cargo test` 因此离线、无需 key。

### gui/ Tauri 桌面 GUI（`slimcode-gui`）

第三个前端（ADR-0024）：一个 Tauri v2 桌面应用，UI 是 Web 技术（React + Vite + Tailwind，浅色
现代风格），Rust 后端（**Tauri 宿主**）只 path 依赖 `slimcode-sdk`，会话目录 / 技能 / 配置 /
Todo 投影 / 上下文估算 / 显示映射都取 SDK 重导出（ADR-0039 D3/D4），内嵌 agent 能力——不走 FFI
（FFI 是给非 Rust 宿主的，Tauri 后端本身就是 Rust），不 spawn `slimcode` 二进制。

目录结构（独立于 cargo workspace，自己的 Cargo.toml / Cargo.lock 与两个 package.json）：

```
gui/
├── package.json          # app root：Tauri CLI devDependency + dev/build 脚本（postinstall 装 ui 依赖）
├── src-tauri/            # Tauri 宿主
│   ├── src/
│   │   ├── main.rs       # bin：调用 lib.rs 的 run()
│   │   ├── lib.rs        # tauri::Builder + commands 注册（注入 slimcode home 与 cwd）
│   │   ├── wire.rs       # GUI wire 事件：SdkEvent → 扁平 JSON 的穷尽映射（镜像 FFI wire.rs）
│   │   ├── controller.rs # AppController：会话注册表 + worker 线程 + 状态机（Idle/Running/Disposed）
│   │   ├── cards.rs      # Card view 的旁路：宿主侧镜像 + Card generator（ADR-0030）
│   │   ├── settings.rs   # gui.toml 读写（api_key 写入 0600）
│   │   └── commands.rs   # #[tauri::command] 面（薄壳转发，无逻辑）
│   └── tauri.conf.json   # 标识符 slimcode-gui
└── ui/                   # React + Vite + Tailwind 前端（自己的 package.json / tsconfig / vite.config）
```

ADR-0037 没有给 `src-tauri/src` 增加新文件：`chat` 命令与设置字段落在既有 `commands.rs` /
`controller.rs` / `settings.rs` 上；前端新增的只是组件 DOM 单测
`ui/src/components/{InputBox,SettingsModal,Transcript}.test.tsx`。

宿主逻辑收敛在纯 Rust 的 `AppController`（`controller.rs`）上，Tauri command 只是它的薄壳转发层
——所有可测逻辑不依赖 Tauri 运行时。

要点：

- **会话**：v1 单活跃会话（对齐 TUI 的"当前会话"心智）；`prompt` 在 worker 线程上跑（SDK 同步、
  单飞），`cancel` 先调 `abort()`（跨线程、只碰取消令牌、不等会话锁，连在途 `bash` 一起杀），
  再把尚未投递的排队文本交回前端（见下面“停止不丢文本”一项）；
- **事件桥**：每次 `prompt` 一个 Tauri v2 `Channel<GuiWireEvent>`；worker 线程把每个 `SdkEvent`
  `encode` 成扁平 JSON 后 `channel.send()`；`SdkEvent` / `DisplayItem` 不加 `Serialize`
  （internally-tagged 装不下 newtype-in-primitive，ADR-0023 D3），所以 GUI 有自己的 wire 枚举，
  穷尽 match（无 `_` 分支），`DisplayItem` 新增变体即编译失败；
- **转向 / 后续消息（steering / follow-up，ADR-0033，ticket 05）**：回合在跑时输入框不再被
  “a turn is already running” 挡回去——`prompt` 仍是单飞，前端按 `running` 分流：
  - 提交（Enter / `Steer` 按钮）走 `steer(text)`：文本在下一次 provider 请求前作为普通 user
    消息进入历史；若模型已在收尾，则在 would-stop 边界投递，不会被搁到下一个 prompt 才生效；
  - `Cmd/Ctrl+Enter` 或 `Follow-up` 按钮走 `follow_up(text)`：模型将要停下时才作答，同一个
    run 内继续，不新开回合；
  - 两条队列各自 64 上限、满即 `Err`（错误里写明容量）；前端收到错误就保留输入框里的文本并
    弹横幅，绝不静默丢弃。输入框只在宿主接受后才清空，所以被拒的提交还能改。
- **待投递队列的可见与撤回**：SDK 没有 peek API，所以列表由宿主记账（`controller.rs` 的
  `QueueMirror`，自己一把锁，与 `ControllerInner` 分开——worker 在事件监听里剪枝时会用到它，
  而调用方可能正拿着 controller 锁等会话锁）。`subscribe_queue(channel)` 返回当前待投递列表，
  之后每次变化（入队 / 撤回 / 投递 / 换会话 / dispose）都把**整份**列表推给 webview
  （`queue{steering, follow_up}`，沿用扁平 `kind` 事件规矩）；`clear_pending()` 才是权威撤回
  （被 demote 到 follow-up 的 steering 会按 `follow_up` 报回来）。宿主收到已投递的 user
  `message` 事件时把对应条目从镜像里剪掉，所以列表不会留着一条已经进历史的文本；剪枝按
  文本逐字匹配（投递的 user 消息没有标签，见下条），因此与队列条目逐字相同的 prompt 在极端
  情况下会让条目早一格消失——纯显示问题，历史与日志不受影响。输入框上方显示这份列表（每条
  带 `steer` / `follow-up` 标签），`Withdraw` 调 `clear_pending()` 把文本放回输入框（放在已有
  草稿之上，草稿不被覆盖）；纯逻辑在 `ui/src/queue.ts`。
- **停止不丢文本**：`cancel` 命令返 `{steering, follow_up}`——宿主先 `abort()`（只碰取消令牌、
  不等会话锁），再 `clear_pending()` 把未投递文本交回前端填进输入框。`dispose` 清空两条队列，
  所以释放后不会留下谁都不认领的队列文本（`steer` / `follow_up` / `prompt` 一律返回
  disposed 错误），镜像也一并清空。
- **会话共享**：与 CLI/TUI 共用同一 slimcode_home 下的 JSONL 会话仓库（SDK 的
  `SessionCatalog::list()` 出列表、`delete()` 删日志，续会仍走 `with_session_id`），CLI 建的会话
  GUI 能恢复、反之亦然；
- **项目目录**：宿主用启动时的 `std::env::current_dir()` 作为项目目录（SDK 的
  `SessionCatalog::new` 内部复用 `resolve_project_home` → 按项目分区的会话仓库），所以
  `tauri dev` 下是 `gui/src-tauri`（Tauri 在那儿起 `cargo run`），
  要验证真实项目空间就从目标目录直接跑打包后的二进制；v1 无目录选择器（规格未要求）；
- **设置**：`gui.toml`（slimcode_home 下）存 `model` / `base_url` / `cache` / 可选 `api_key`，
  以及 ADR-0037 的全量会话设置：`system_prompt`、`system_prompt_exact`、`thinking`（UI 三态
  Default / On / Off，Default 让字段缺席）、`temperature`，和 `[run_config]` 表里的
  `parallel_tools` / `max_iterations` / `timeout_ms`（毫秒）。缺席字段保持缺席、回落 SDK 默认；
  设置变更走既有「重建当前会话并按 id 续会」路径，历史不丢。Card 生成仍用自己的 provider 配置与
  固定 thinking-off，不读这些字段；GUI 只有会话级 system prompt，无单回合覆盖（`prompt_with_system`
  仅 FFI），也不装 SDK 的回调钩子 / 异步门面。**绝不写 `config.toml`**（那是 CLI/TUI/GUI 共享的
  第三层，GUI 写它会静默改变其它前端行为）；api_key v1 明文 + 0600，Keychain 为 v2 增强；
- **多模态输入**：composer 支持剪贴板粘贴图片、文件选择器与拖拽，只收 `image/*`、前端编码成
  `data:` URL，带可移除预览，不设数量 / 体积上限（provider 自有边界）；文本 part 先、图片按附着
  顺序在后，图片-only 消息跳过 `/skill:name` 预处理，其余 skills 逻辑只作用于文本 part。发送走
  Tauri `chat(parts, channel)` 命令（`prompt` 保留并委托），宿主仍按单飞 / 订阅 / 取消 / worker
  状态机处理，wire 事件无新增变体；
- **渲染**：user 消息一律按普通 user block 渲染——投递后的 steering / follow-up 与亲手敲的
  prompt 在回放里不可区分（无标签，见上面“回放诚实”一项），前端不做任何猜测性标注；user 消息
  的 image part 在转录里渲染为缩略图，仅当 `data_url` 以 `data:image/` 开头，其他 scheme 显示占位
  标签而不放进 DOM（会话日志可能来自别的宿主，webview 的 CSP 为 null）；直播与 resume 同构；
  assistant 正文走 markdown（CommonMark + GFM，ADR-0028）：单一 `Markdown` 组件（`react-markdown` + `remark-gfm`、`skipHtml`）在渲染时解析，Block 模型仍只存原始文本，所以直播与 resume 回放同构；标题保留 `#`×N 作为 Heading marker，字号只做两档；围栏代码块带语言标签、正文 sans / 代码 mono；`http(s)` 链接经 `tauri-plugin-opener`（宿主已注册；capability 只授 `opener:allow-open-url` 且 scope 限 `http(s)`，不含文件管理器 reveal）开系统浏览器，其余 target 调用 `preventDefault` 后不跳转；assistant Markdown 里的远程图片仍不渲染（`img` → alt 文本占位，避免 CSP 为 null 时模型输出引发远程请求；这与上面的 user 图片 part 缩略图是两条路径）；GFM 的任务列表勾选框降级为 `☐`/`☑` 文本、脚注引用降级为字面 `[^id]` 并丢弃其定义（否则会出现模型没写过的 “Footnotes” 标题，破坏 marker 计数）；流式不再拼 `▌` 光标；
- **卡片区（Card view，ADR-0030）**：`cards.rs` 承载这条旁路——`CardController`（自己的 `Arc<Mutex<CardRuntime>>`，与 `ControllerInner` 分开锁：生成在 fragment 流上跑，而回合可能持着会话锁）、`CardStore`（宿主侧镜像）、`Framing`（kind 行识别）与 `generate`：
  - **触发**：worker 里 `session.prompt()` 返回 `Completed` 后调 `cards.generate(...)`；`Cancelled` / `Err` 不触发。下一次 `prompt` 开始即 `cards.cancel()`（只取消、不 join，绝不阻塞网络读），`dispose` 才 join 全部；单飞（已有生成在跑时 `regenerate_cards` 报 `already running`）。
  - **事件表**：`card_begin{card_id}` / `card_op{card_id, op}` / `card_end{card_id, ok}` / `cards_snapshot{cards}`，统一以 `kind` 作 tag（snake_case）；`card_id` 就是 Card kind。`subscribe_cards(channel, system_prompt)` 返回 `Vec<CardSnapshot>`，所以窗口重载靠同一次订阅恢复；新/切/删会话后宿主 `reseed()` 并推空快照。
  - **op 原样过线**：宿主不解析、不改写 op，且**先**把 `card_op` 发给 webview、**再**自己 apply（先转发再镜像，录制方看到的就是它该看到的那一帧）。两端从同一段字节各自 apply：同一套六种 op 语义（`add` 自动建父路径、`replace` 目标缺失也写入、数组下标 splice 插入、`-` 追加、缺失的 `remove` 静默、`test` 失败则丢弃该行），逐字对齐；也都按 `\n` 切行、缓存残行、流结束时 flush。一致性由共享 fixture `gui/ui/src/fixtures/card-stream.json` 锁住：Rust 与 TS 两份测跑同一条流与同一份 expected spec。
  - **kind 行**：模型首行必须是 `{"op":"add","path":"/kind","value":"<kind>"}`。`Framing` 缓冲到第一个换行，识别出目标卡后才 `card_begin`；kind 行**不**转发、也不进 spec（首行不是 kind 行则回落到 `result`）。每轮从空 spec 重建，所以模型要逐字复现仍适用的旧内容（这就是“同一 kind 替换 + 跨轮累积”的落地方式）。
  - **提示词分界**：**系统提示由前端生成并透传**——`cardSystemPrompt()` 从 zod catalog（`ui/src/cardCatalog.ts`）现生成，组件词表只有这一份，宿主不留第二份描述；**user 提示由宿主拼装**——`card_user_prompt` = 会话摘要（`transcript_digest`：倒序 20 条 / 8000 字符，user 与 assistant 全文、工具调用只留名称、工具结果截断到 400 字符、更早的消息折成一行省略说明）+ 当前卡片快照 + 本次触发原因（回合完成 / 手动）。
  - **用量**：卡片请求新建一个 provider 实例（不与会话共享），`with_cache(false).with_max_tokens(4000).with_thinking(false)`、空工具集、独立取消令牌与线程，所以既不计入会话 usage / HUD，也不占上下文。thinking 在 `ProviderConfig` 里默认开（wire 的 `enable_thinking` 为 `true` 时省略，普通回合字节形状不变），卡片这一次生成强制关：思考内容不会渲染进卡片，还会白花 token 并拖慢第一个 patch。
  - **前端**：`ui/src/cards.ts` 是纯函数 reducer（`applyFragments` / `reduceCards`，按 rAF 合批进 React），`ui/src/cardRegistry.tsx` 是九个组件的 registry（未知类型→`UnknownType` 占位、每张卡一个错误边界降级为 `Stub`），`ui/src/components/CardView.tsx` 是固定宽度的可折叠面板（DEV 构建多一个 `Preview` 按钮，用 `CARD_DEMO_OPS` 逐行回放，不花模型调用）。
- **回放诚实**：投递后的 steering / follow-up 就是普通 user 消息（同一个 message sink、
  同一份 JSONL、同一个 `SdkEvent::Message`），**不带标签或元数据**。因此 replay（resume 一份
  日志）看到的一条 user 消息无法区分“注入的 steering / follow-up”和“亲手敲的 prompt”——
  这是机制 spec 与 ADR-0033 显式接受的限制（pi 同样如此），文档如实写明而不假装能区分。
- **门禁**：`gui/` 不是 workspace member，workspace 的 `cargo test` / clippy / `architecture.rs`
  矩阵不受影响；GUI 自己的 Rust 测试在 `gui/src-tauri` 内跑（FakeProvider + `with_home(scratch)`
  注入，沿用 `crates/sdk/tests/` 模式，离线无 key）；
  - Rust 门禁：在 `gui/src-tauri` 里 `cargo fmt` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo test`；
  - 前端门禁：在 `gui/ui` 里 `npx tsc --noEmit` / `npm run build`；`npm test`（Vitest）同时跑 reducer 纯逻辑单测（ADR-0027 D3）与渲染层 DOM 单测（jsdom + Testing Library，文件级 `@vitest-environment jsdom`，ADR-0028 D6）；像素级视觉效果仍靠 devshot 截图人工确认；
  - 开发运行：`cd gui && npm install && npm run dev`（= `tauri dev`）；打包 `npm run build`（= `tauri build`，
    在 macOS 产出 `src-tauri/target/release/bundle/` 下的 .app 与 .dmg）。Tauri CLI 把**含 `package.json`
    的那层**（`gui/`，即 app root）当项目根，`beforeDevCommand` / `beforeBuildCommand` 的 CWD 也是它，
    所以脚本写 `npm --prefix ui ...`；在 `gui/ui` 里跑 CLI 会报 “Couldn't recognize the current folder
    as a Tauri project”，在 `gui/src-tauri` 里跑则会把 `../ui` 解析到仓库上级；
- **调试截图（仅 macOS 的 debug 构建）**：Tauri 自身没有截图 API（`WebviewWindow` 只有窗口/图标/主题类
  方法），macOS WKWebView 的 Web Inspector 协议里也没有截图命令（那是 Chrome DevTools Protocol / Windows
  WebView2 的东西）。唯一真实通路是 `WKWebView takeSnapshotWithConfiguration:completionHandler:`，经 Tauri
  的官方逃生舱 `with_webview` 拿到裸指针，实现在 `gui/src-tauri/src/devshot.rs`。宿主起一个 watcher 线程，
  约定目录 `/tmp/slimcode-gui-dev`（`SLIMCODE_DEVSHOT_DIR` 可覆盖）与三个文件：`trigger`（出现即请求一次截图）、
  `shot.png`（结果，先写 tmp 再 rename，原子发布）、`shot.error`（失败原因）。取图：
  `rm -f /tmp/slimcode-gui-dev/shot.png /tmp/slimcode-gui-dev/shot.error; touch /tmp/slimcode-gui-dev/trigger`，
  然后等 `shot.png` 出现（存在即成功，`shot.error` 即失败）。这段代码在 release 构建与非 macOS 上完全不存在
  （`cfg(all(debug_assertions, target_os = "macos"))`）；前端与 agent 的工具面都碰不到它 —— 图是给开发
  harness 看的，devshot 抓的是宿主侧 GUI 画面；ADR-0037 之后 FFI 的 `slimcode_session_chat` 与 GUI 的
  `chat` 命令都已接收 part 列表（含 `Part::Image`），composer 可粘贴 / 选择 / 拖拽图片，转录只给
  `data:image/` 的 user part 画缩略图（其余 scheme 占位）；assistant Markdown 的远程图片仍不加载。
  回调钩子（`after_iteration` / `provider_policy` / `after_turn`）、async facade
  （`prompt_async` / `event_stream`）、callback ABI、组合 parts-plus-system FFI 调用与 GUI 单回合
  system 覆盖都刻意不做，均属 SDK 专属或超出当前契约。
  注：objc2 那几个依赖无法同样按 `debug_assertions` 门控（Cargo 的 `target.'cfg(..)'.dependencies` 不接受该
  值），所以 macOS release 构建仍会编译这些绑定，只是模块被 dead-strip。
- **规格**：`.scratch/gui/spec.md`（Tauri command 面、wire 事件表、验收标准）；`.scratch/gui-cards/spec.md`（Card view：catalog/registry、SpecStream op 双端 apply、kind 词表与 LRU 上限、事件表、失败语义）。
