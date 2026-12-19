# slimcode 用户手册

> 本文件面向最终用户，说明安装、配置与使用方式。随代码变更同步维护。

## 安装

cargo workspace，从源码构建：

```bash
cargo build --release
```

产物为 `target/release/slimcode`。需要 Rust（edition 2024）与 cargo。

## 配置

> 详细说明见 [configuration.md](./configuration.md)：四层配置来源、逐项覆盖规则与示例。

slimcode 的配置分四层，优先级从高到低：命令行参数 > 环境变量 > `config.toml` > 默认值。

- **API key（必填）**：来源优先级 `--api-key > DASHSCOPE_API_KEY > [ai] api_key`——
  命令行临时覆盖、环境变量、或写进 `config.toml`（明文，见下权限提示）：

  ```bash
  export DASHSCOPE_API_KEY=sk-...
  # 或：
  slimcode config   # 交互式把 api_key 写进 ~/.slimcode/config.toml
  # 或单次覆盖：
  slimcode --api-key sk-temp "…"
  ```

- **命令行参数（可选，临时生效）**：

  ```bash
  slimcode --model qwen-max "为 README 补一段简介"
  slimcode --model qwen-max --base-url https://my.example.com/v1 "列出当前目录"
  slimcode --api-key sk-temp "运行一次使用临时 key"
  slimcode --no-cache "运行 cargo test 并修复失败用例"
  ```

- **config.toml（可选）**：位于 `~/.slimcode/config.toml`（可用 `SLIMCODE_HOME`
  覆盖目录）。`[ai]` 下的 `base_url` / `model` / `cache` / `api_key` 均可选；
  `api_key` 是明文秘密，写文件后建议 `chmod 600`（`slimcode config` 会自动收紧）：

  ```toml
  [ai]
  base_url = "https://dashscope.aliyuncs.com/compatible-mode/v1"
  model = "qwen-plus"
  cache = false   # 可选：显式关闭上下文缓存（默认开启）
  api_key = "sk-..."   # 可选：明文 key；权限过宽时启动会提示 chmod 600
  ```

  不想手写 TOML？`slimcode config` 交互式补填 model / base_url / api_key：
  已有值显示为默认，回车保留、填入覆盖；写入 api_key 后（Unix）自动 `chmod 600`
  并打印文件路径。需要终端（非 TTY 报错）；不处理 cache。

- **环境变量覆盖**：

  | 变量 | 作用 | 默认 |
  | --- | --- | --- |
  | `DASHSCOPE_API_KEY` | 百炼 API key（必填；`--api-key` > env > `[ai] api_key`） | — |
  | `SLIMCODE_AI_BASE_URL` | 端点 base URL | `https://dashscope.aliyuncs.com/compatible-mode/v1` |
  | `SLIMCODE_AI_MODEL` | 模型 id | `qwen-plus` |
  | `SLIMCODE_AI_CACHE` | 显式上下文缓存开关（`true`/`false`/`1`/`0`/`yes`/`no`/`on`/`off`，非法值启动报错） | `true` |
  | `SLIMCODE_HOME` | slimcode 家目录（含 `config.toml` 与 `sessions/`） | `~/.slimcode` |

### 上下文缓存（默认开启）

显式上下文缓存默认开启：system 消息（含工具定义）加上自尾部扫描到的最后一条非空对话
消息作为稳定前缀交给端点缓存，多轮复用同一前缀时命中缓存，后续轮次只为新消息计费。
因此「system 前缀」与「完整对话前缀」都进入缓存，长会话的输入成本随轮次摊薄。

- `--cache` / `--no-cache`（命令行，临时）、`SLIMCODE_AI_CACHE=true|false`（环境
  变量）、`[ai] cache = true|false`（`config.toml`）按「命令行 > 环境变量 > 文件
  > 默认」的优先级解析；不配置即为默认开启。
- 运行结束与 TUI `/usage` 的 token 用量汇总行包含缓存命中数：
  `tokens: {prompt} prompt ({cached} cached, {pct}%) + {completion} completion = {total} total`。
  `{cached}` 为累计缓存命中 token 数、`{pct}` 为命中百分比（`cached / prompt`，保留一位小数）；
  端点未回传命中数（未命中、模型不支持或缓存已关闭）时显示 `0` / `0%`。
- 注意：创建缓存本身按 125% 输入价计费一次；多轮命中后由命中价回收成本。
  缓存前缀过短（< 1024 token）时可能不会实际命中，属端点运行行为。

## 使用方式

### 单次非交互模式

在目标目录内运行一条 prompt，完成后退出：

```bash
slimcode "为 README 补一段简介"
slimcode --cwd /path/to/repo "运行 cargo test 并修复失败用例"
slimcode --model qwen-max "为 README 补一段简介"
```

运行结束后打印 token 用量（含缓存命中数，如
`tokens: 3019 prompt (2048 cached, 67.8%) + 104 completion = 3123 total`）。
one-shot 模式不落盘会话：它没有交互式会话工作流（picker），与 TUI 的规则一致
（没有 assistant 消息的一轮不产生会话文件，ADR-0009 D5）。

one-shot 模式没有命令解析器：如果 prompt 以 `/skill:name` 开头，它会被自动改写为
`/{name}` 引用形式再交给模型（模型从系统提示词的 `## Skills` 索引得知
`/{name}` 是显式 skill 引用），避免 `/skill:` 前缀原样进入 LLM 消息。

### 交互式 TUI

不带参数启动（stdout 是终端）即进入全屏 TUI。会话以追加式 JSONL 日志逐条写入
`~/.slimcode/sessions/<project-key>/<id>.jsonl`（每个项目一个目录）：首个
assistant 消息出现时才创建文件，之后每条进入历史的消息（assistant 回复、每个工具
结果）各占一行，随 turn 进行实时追加（ADR-0009）：

```bash
slimcode
```

**布局**（pi 对齐，ADR-0006）：顶部启动头部 = bold accent `slimcode` + dim ` v<版本>` + 一行快捷键提示
（`/help for commands · /skills to run · ↑ history · Ctrl+O expand`）；下方为 transcript
滚动区；底部 dock = 输入框 + 两行 dim footer。具体显示元素：

- **用户消息**：整段背景色块（`userMessageBg`），内容按 markdown 渲染；
- **assistant 输出**：流式文本 / 思考分别渲染为 pi 风格的 markdown；思考为
  italic 灰色（`thinkingText`），与正文区分；流式片段按 delta 合并，换行只来自内容
  本身的 `\n`，超长行按面板宽度自动折行、不截断，随输出自动滚动到底部；
- **工具调用**：每个工具为一个状态色块，且**背景色带横贯整行宽度**（从第 1 列到
  最右列，pad 也带背景色，同 pi `Box` 的 `bgFn`）：状态色 pending 深灰 /
  success 暗绿 / error 暗红；内置工具头部显示**紧凑调用标题**（pi `format*Call` 风格，
  `read <path>[:<start[-end]>]`、`ls <path>`、`grep /pattern/ in <scope>`、
  `find <pattern> in <scope>`、`edit`/`write <path>`、`$ command`），不再铺开 JSON
  参数；未知工具保留 bold 名 + pretty JSON 兜底。标题下方为灰色输出，超 10 行折叠为
  `… (N more lines, Ctrl+O to expand)`；`Ctrl+O` 全局展开/折叠所有工具输出；
- **错误**红字、**notice** dim（`/usage` 汇总行即 dim notice，无独立色块）；
  不再显示 turn 开始标记、`done` 行或每轮用量行；
- **滚动**：transcript 滚动超出一屏时，右侧出现滚动条拇指（滚动后约 1 秒自动淡出），
  `PgUp`/`PgDn` 翻页，**鼠标滚轮**上/下滚动 transcript（3 行/格：上滚即停止跟随新输出、
  滚到底自动恢复跟随）；上滚后视图会停在原处，新流式输出**不会**把你拽回底部（所以在
  agent 跑一轮的中途也能回看历史）；滚轮是纯粹的「看内容」手势——**永不**进入输入历史 recall、不提交
  prompt、不跑命令、不改会话，指针停在哪里都一样（压在输入框或 footer 上也照样滚）；
  **一轮运行中也能滚**（滚轮不打断在途请求、也不取消这一轮）；
  `/` 补全弹框打开时滚轮仍然只滚 transcript（弹框用 `↑`/`↓`/`PgUp`/`PgDn` 导航）；
- **编辑器边框**：无左右竖线与圆角，只有上下两条全宽横线；语义色——闲置时蓝色（`border`），
  一轮运行中为青色（`borderAccent`）；运行中状态（`⠋ Working...`）直接嵌入上边框左侧；
- **Footer**（dock 底部两行 dim）：第一行 `~/cwd (branch) • session-id`（在 git 仓库内时
  显示 branch，来自 `git branch --show-current`，尽力而为）；第二行 token 统计
  `↑in ↓out Rcache WcacheWrite CH{pct}%`（零值省略，pi 紧凑数字格式，如 `↑1.2k`）
  后跟 context 占用段 `45.3%/200k`（= 估算 token / 200k 窗口，用与自动压缩同一估算器），
  再是右对齐的模型名；超宽时先截模型名、极端情况再连统计+context 一起截。context 段按
  等级着色：≤70% dim、>70% 黄、>90% 红（统计与模型名始终 dim）；每条 assistant 回复后更新，
  启动/`/new` 显示 `0%/200k`，切换会话后由 CLI 重新估算后补发（无上个会话残留）；
- **状态指示器**：不再占独立一行——一轮运行期间，`⠋ Working...`（braille 旋转帧，约 80ms
  一帧）嵌入输入框上边框左侧，整行用运行色（青色）渲染，空闲时上边框恢复为纯 `─` 横线；
- **终端标题**：进入 TUI、`/new` 及 picker 载入会话时设为 `slimcode - <session> - <cwd 目录名>`；
- **补全弹框**：pi SelectList 裸行样式（无边框、无标题）——顶部一条全宽 `─` 分隔线（border 色）
  把弹框与上方 transcript 隔开；选中行 `→` 前缀与名称 accent、
  无反色，描述 muted，超出 5 条时带 muted 滚动窗口标记 `(i/n)`；显示在**输入框上方**，
  弹框开合不会使输入框位置跳动；

**按键**：

| 按键 | 作用 |
| --- | --- |
| `Enter` | 提交输入框内容，作为用户消息运行一轮 agent 循环 |
| `Shift+Enter` | 在输入框中插入换行，支持多行 prompt |
| `↑` / `↓` | 输入框为空时进入输入历史 recall（从最新一条开始）；recall 中 `↑` 更早、`↓` 更新，`↓` 到最新再按退出到空输入；输入非空时移动光标 |
| `PgUp` / `PgDn` | transcript 上/下翻页（触发/维持滚动条显示）；`/` 补全弹框打开时改为翻页候选列表 |
| 鼠标滚轮 | 上/下滚动 transcript（3 行/格，触发/维持滚动条显示）；指针位置无关，`/` 补全弹框打开时仍只滚 transcript；**永不**进入输入历史 recall |
| `Tab` | 输入 `/` 前缀时把补全弹框中选中的候选**上屏**到输入框（尾部自动加空格、光标落在其后，不提交）；无候选时强制打开弹框 |
| `Esc` | 空闲时关闭 `/` 补全弹框（保留已输入文本）；**一轮运行中取消当前 turn**（在途 LLM 请求/工具调用/长 `bash` 都会在下一边界中止，已流式内容保留、不报错、输入框恢复可用） |
| `Ctrl+O` | 全局展开/折叠所有工具输出（展开时透出折叠截断的剩余行） |
| `Ctrl+C` / `Ctrl+D` | 空闲时退出 TUI（恢复终端）；一轮运行中则标记为运行结束后退出（本轮不被中断，期间其它按键忽略、输入框不可编辑） |

recall 状态下按 `Enter` 会把选中的历史 prompt 作为**新一轮**运行（不再写入历史）。

#### 鼠标与终端注意事项

滚动 transcript 需要 TUI 订阅鼠标事件，因此有几个终端侧的行为变化（都不是 bug）：

- **原生选区要按 Shift+拖拽**：订阅鼠标后，普通拖拽交给 TUI，不再触发终端原生选区；
  在 Ghostty 下按住 **Shift** 拖拽仍是原生选区（其 `mouse-shift-capture` 默认 `false`，
  Shift 不下发给 app）。想整体关掉 app 的鼠标捕获，可用 Ghostty 的
  `mouse-reporting = false` 或 `toggle_mouse_reporting` 键位——代价是滚轮也一起失效；
- **tmux 下需 `set -g mouse on`**：否则 tmux 截走滚轮，事件到不了 slimcode；
- **iTerm2 的 fast trackpad** 会丢滚轮增量（手感变差），建议关闭该选项；
- **点击不再起作用**：左键的按下/释放不会移动输入框光标、不展开/折叠工具块、不选择
  补全候选；
- 鼠标移动（motion）与水平滚轮未被订阅，不产生任何效果。

#### `/` 命令补全弹框

输入框以 `/` 开头（且未输入参数空格）时，TUI 自动在输入框**上方**打开**补全弹框**（SelectList
裸行、无边框，开合不移动输入框位置），
模糊匹配候选命令与已安装 skill 并按相关度排序（连续命中、词边界、精确匹配加分；
间隔与靠后位置减分）：

- `↑` / `↓` 在候选间循环移动；`PgUp` / `PgDn` 翻页；
- `Tab` 把选中项**上屏**到输入框（尾部自动补一个空格、光标落在空格后，便于继续输入参数），
  不提交；
- `Enter` 把选中项展开为完整命令名后**直接提交执行**（而不是提交你正在输入的部分文本）；
- `Esc` 取消弹框、保留已输入文本；继续输入字符实时过滤，输入空格（进入参数段）时弹框关闭；
- 候选值是命令的裸拼写（如 `/usage`、`/session`）或 skill 的规范触发 `/skill:name`，
  不含 `usage` 中的参数占位符；skill 匹配只看**名字部分**——`/skill:` 前缀不参与打分，
  所以输入 `s`/`k`/`i`/`l` 等会误中所有 skill 的前缀字母不会产生干扰，而 `/skill:name`
  这种带前缀的输入也会剥掉前缀后按名字匹配；
- 只要没用 `↑`/`↓`/`PgUp`/`PgDn` 手动移动过，预选高亮会随每次输入**自动跟随当前最匹配项**
  （即使上一轮的高亮项仍在候选里）；手动移动后，高亮粘住你选中的值，直到它被过滤掉或弹框
  关闭；
- 输入 `/` 后无候选时弹框不显示。

弹框只在前端 TUI 出现；候选池由 CLI 在启动时注入（`slimcode-commands` 的命令表 +
skills store），模糊匹配与候选合并仍是前端无关的 `slimcode-commands` /
`slimcode-app` 里的纯函数（见 ADR-0005、ADR-0014 D3），可独立单测。

**命令**（唯一命令集，由 CLI 解析并用注册表 `slimcode-commands` 校验拼写）：

| 命令 | 作用 |
| --- | --- |
| `/help` | 列出命令 |
| `/new` | 新建会话（清空消息、清空用量、清空屏幕） |
| `/session` | 打开 **session picker**：列出**当前项目**已保存的会话，`Enter` 载入所选（见下节） |
| `/usage` | 显示累计 token 用量 |
| `/compact` | 手动压缩上下文：把较旧的消息概括成一段结构化摘要（见「自动压缩」） |
| `/history` | 列出输入历史（最近 20 条、最新在前、带编号） |
| `/skills` | 列出已安装的 skill（含 user/project scope 与 manual-only 标记） |
| `/install-skill <path> --user\|--project` | 从路径安装一个 skill（目录含 `SKILL.md`，或单个 markdown 文件） |
| `/!!` | 重跑最近一条 prompt（作为新一轮，不重复写入历史） |
| `/!N` | 重跑编号 N 的 prompt（verbatim，多行原样） |
| `/exit` / `/quit` | 退出 |

#### Session picker（`/session`）

`/session` 打开一个**占满整屏**的会话选择器，列出**当前项目**磁盘上真实存在的会话
（刚 `/new` 出来、还没有日志文件的新会话不在其中）：

```
Sessions (this project)                                    3 saved
  * Fix the parser crash                12 msgs  2026-02-14 15:32
  › Ship the session picker              4 msgs  2026-02-14 15:40
    slimcode-1756-1234-0                 1 msg   2026-02-11 09:02
  (2/3)
  Esc cancel · ↑/↓ move · PgUp/PgDn page · Enter load
```

- 每行左侧是会话标题（没有标题记录时回退到 session id），右侧是**消息条数**
  （`1 msg` 单数）与日志文件的修改时间；列表按修改时间从新到旧排序；
- `*` 标出**当前会话**（你现在这个），`›` 标出光标所在行；
- 时间显示为 **UTC 时钟**（`YYYY-MM-DD HH:MM`，不做时区换算、不带 `Z` 后缀）；
- 行数超出列表区时，最后一行改作 `(i/n)` 溢出指示（`i` = 当前选中序号）；
- 当前项目一个会话都没有时，列表区显示空态 `no saved sessions in this project`，
  底部提示变为 `Esc close`。

**按键**：

| 按键 | 作用 |
| --- | --- |
| `↑` / `↓` | 上/下移动一行（两端 clamp） |
| `PgUp` / `PgDn` | 上/下翻页（10 行） |
| 鼠标滚轮 | 上/下移动选中行（3 行/格）——在 picker 里滚的是**列表**，不是 transcript |
| `Enter` | 载入所选会话并关闭 picker；选中当前会话那一行时什么都不发生 |
| `Esc` | 关闭 picker，原样回到刚才的聊天视图（不产生任何操作） |
| `Ctrl+C` / `Ctrl+D` | 退出程序 |

picker 打开时其它按键都不会进入输入框，也不会触发输入历史 recall。载入与 `/new`
都会清空 transcript、重新出现启动 Header，并更新 session id 与终端标题；载入一个需要
修补的会话时，「跳过 N 条记录 / 修补 N 个工具调用」的提示会留在清屏之后的屏幕上。

**用量从 0 起算**：token 用量属于**当前这个内存中的会话**，不落盘。`/new` 之后
footer 的统计归零，用 picker 恢复一个会话之后同样从 0 起算（恢复后看不到这个会话
历史累计的 token）——这是明确的设计取舍（ADR-0018 D4），不是 bug：统计只反映
「这个会话这次被用掉多少」。但 footer 的 **context 占用段**例外：它由消息历史估算，
不依赖不落盘的累计，所以载入会话后按恢复的历史重新估算（并补发一次），同一会话内
`/new` 则回到 `0%/200k`。

**非 TTY**：不带 prompt 且 stdout 不是终端时，slimcode 打印明确错误并以非零退出码结束，不会尝试打开 TUI。

#### 自动压缩（compaction）

长对话会持续消耗上下文窗口。每完成一轮（`Completed`）后，slimcode 估算消息历史的
token 数（`字符数 / 4` 的保守启发式，连同工具调用的参数一起算）；一旦只剩不到 **16k**
token 的剩余上下文（即估算总量 ≥ 200k 窗口 − 16k），就在后台自动压缩：

- 调用同一个 provider 生成一段**结构化摘要**（`## Goal` / `## Constraints & Preferences` /
  `## Progress` / `## Key Decisions` / `## Next Steps` / `## Critical Context`），把较旧的消息
  替换为一条会话内部的 **CompactSummary**，并保留最近约 16k token（窗口 8%）的历史原样（该尾部只在本进程内
  有效：重载后边界之前的记录会被丢弃，模型看到的是摘要 + 压缩之后的新消息）；
- 摘要**从不出现在发给模型的 wire 消息里**：下一轮组装上下文时，它被注入为一条 `user`
  消息（`<summary>…</summary>`），代表它之前被压缩掉的那段历史；
- 摘要写入会话日志（`compact_summary` 记录），重新载入会话时恢复；被它替代的旧记录仍留在
  追加式日志里，载入时以**最新一条 `compact_summary` 为边界**丢弃（日志字节不改写）；
- 连续压缩会**合并**上一条摘要（请求 LLM 更新而不是重写），因此上下文持续累积而不是丢失。

不想等阈值也可以手动触发 **`/compact`**：它跳过阈值判断，立即压缩并可读出
`context compacted: <before> → <after> tokens`。压缩失败（网络/模型错误）不会丢失当前
对话：历史保持完整，错误以红字显示，下一轮继续。

单次非交互模式（`-p`）没有持久会话，**从不压缩**。

#### `/` 命令预测提示

输入 `/` 时，TUI 用**实时补全弹框**做预测（见上文「`/` 命令补全弹框」）。此外，
如果弹框未打开而仍提交了未知的 `/` 命令，TUI 会显示**预测提示**（CLI 用前端无关的命令
注册表 `slimcode-commands` + 已安装 skill 生成，经 notice/error 行到达）：

- 按已输入前缀匹配命令名或其别名，例如 `/his` → `did you mean: /history`；
- 前缀仅为 `/` 时列出全部命令；
- 完全无法匹配时提示运行 `/help`。

`/help` 的命令列表、启动时的命令提示条也由同一注册表生成，保证单一事实来源；
其它前端可复用同一套命令定义、补全与上下文组装逻辑（GUI v1 只有 prompt 输入，未接这套 `/`
命令面）。**Skill** 也以 `/` 触发，
未知 `/` 命令的预测提示与补全弹框都会把内置命令与已安装 skill 合并展示（见下节 Skills）。

### 桌面 GUI

除 TUI 外还有一个 Tauri 桌面应用（`gui/`，ADR-0024）：原生窗口 + Web 技术界面，直接内嵌
`slimcode-sdk`，不依赖 `slimcode` 二进制。

前置：Rust 与 cargo、Node.js（Vite 8 要求 `^20.19` 或 `>=22.12`）、macOS 需要 Xcode
Command Line Tools。首次安装：

```bash
cd gui
npm install     # 会一并装好 gui/ui 的前端依赖
```

启动：

```bash
npm run dev     # 开发模式：vite 在 localhost:1420 + 原生窗口，前端热重载
npm run build   # 打包：macOS 产出 .app 与 .dmg 到 src-tauri/target/release/bundle/
```

GUI 以**启动进程的工作目录**作为项目目录（和 CLI 一样按项目分区），因此要在目标项目目录里
启动它才能看到该项目的会话列表——打包后：

```bash
cd /path/to/repo
"/path/to/gui/src-tauri/target/release/bundle/macos/slimcode GUI.app/Contents/MacOS/slimcode-gui"
```

（开发模式下宿主的工作目录是 `gui/src-tauri`，看到的是那个目录的项目空间。）

界面：左侧是当前项目的已保存会话（标题 + 时间，点击恢复、可删除），顶部显示会话标题与模型名，
右上角是常驻的 **Usage HUD**——`↑累计输入 ↓累计输出 CH最近一次请求的缓存命中率 上下文占比`
（如 `↑3.4k ↓101 CH98.2% 12.3%/200k`，四项恒定不跳动，context 段随阈值变色，悬停给出缓存读/写
计数与完整累计汇总），中间是转录（文本流式追加、推理可折叠、工具卡片
带运行中 / 成功 / 失败状态且可展开看结果、压缩提示），右侧是卡片区（见下节，可折叠），
底部是输入框（`Enter` 发送、
`Shift+Enter` 换行，运行中可中止当前回合）。输入框支持图片附件：直接粘贴剪贴板图片、用附件按钮
（"Attach images"）选文件、或把图片拖到输入框；每张附件在发送前显示为可移除的缩略图，发送时按
「文本在前、图片按添加顺序在后」组成多模态消息，用户消息里的图片在转录里同样以缩略图呈现
（仅 `data:image/` URL，其他 scheme 显示占位符，不会发起远程请求）。转录里不再出现逐条的
`tokens: … total` 用量行，用量都收进右上角 HUD（ADR-0029）。

assistant 的回答按 **markdown** 渲染（CommonMark + GFM，ADR-0028）：粗体/斜体、标题、列表、引用、
行内代码、代码块、表格各有对应排版。几处与直觉有关：

- **标题保留 `#` 标记**：`## 小节` 渲染后，可见文本前面仍有 `##`（灰色等宽前缀），层级以 `#` 个数为
  准，字号只分两档（一级/二级略大，三级及以下与正文同号）——所以别把字号当层级信号。
- **代码块带语言标签**：围栏标注了语言（info string，如 `rust`）时右上角显示该语言；超长代码行在块内横向滚动，
  表格过宽同理，都不会把整个转录区撑出横向滚动条。
- **两处降级为文本**：任务列表的勾选框显示为 `☐` / `☑`（不可点，是文字不是表单控件）；脚注显示为
  字面的 `[^id]`，不生成脚注区。

`http(s)` 链接点击用系统默认浏览器打开；相对路径与锚点不触发跳转（不会把应用导航走）。流式输出期间
按已到达内容即时排版，因此偶尔会短暂看到未闭合的 `**` 或正在增长的代码块，收尾时自动归位；末尾不再
显示 `▌` 光标（运行状态由转录底部的 `Working…` 表示）。

输入框以 `/` 开头会弹出与 TUI 同一来源的 **`/` 命令补全弹框**（ADR-0026）：随敲入实时刷新、
按相关性排序的候选（内置命令 + 已安装 skill），每行显示候选值与描述；`↑`/`↓` 选择（纯敲字时自动
跟随最佳项，手动移动后按值粘住），`Tab` 或弹框打开时的 `Enter` 把选中的拼写**提交到输入缓冲**（补一个
尾随空格、不发送），`Esc` 只关弹框不清空输入，弹框关闭后的 `Enter` 才发送。已提交且被识别的前导
token（命令或 `/skill:name`）在框上方渲染为一枚 **Command chip**（纯展示，底下仍是可编辑的普通文本）。
GUI 只收录有对应动作的命令——`/history`、`/install-skill`、`/!!`、`/!` 不出现在候选里。提交时
前端拦截并直接执行 `/new`（新会话）、`/compact`（压缩当前会话）、`/usage`（拉一次快照校准右上角
HUD 并让它闪一下，不写入转录）、`/exit`（关闭窗口）、`/help`（显示
命令列表），不触发起模型回合；其余提交都走宿主 `chat`，把消息作为 part 列表（文本 + 图片附件）
发给模型，文本部分经共享的 prompt preprocessing 展开，因此 `/skill:name` 把 skill 正文（而非斜杠
字面）交给模型（`/skills` 暂作普通 prompt 透传）；纯图片消息跳过文本预处理。

#### 卡片区（Card view）

转录右侧是一列**卡片区**（Card view，ADR-0030）：模型在每轮正常结束**之后**额外生成的结构化视图，
把这一轮的状态压成一眼能看懂的版面（进度、产出、指标），省得回头翻转录。它是旁路产物——
只有回合以 `completed` 结束才会生成；被取消或失败的回合不触发，已有卡片原样留着。

- **kind 即身份，最多三张**：每张卡有一个固定的 kind——`task-board`（在做的活与进度）、`result`
  （这一轮产出了什么）、`insight`（指标或观察）。重新生成同一 kind 是**替换**那张卡（整卡重建），
  不会变成第四张；超过三张时最久没更新的被淘汰。卡片按最近更新在前排列。
- **自己长出来**：卡片按元素逐个绘制（先标题，再状态、列表、进度条……），生成中会看到顶部
  `streaming` 细进度条和一点点变长的版面。写坏的单个元素只让那一块降级为占位提示，其余照常显示。
- **不占上下文、不算用量**：生成是一次旁路请求——不进转录、不进会话历史、不占上下文窗口，
  也不算进右上角 HUD 的 token 计数。它只是当前会话的一个只读视图（卡片本身不可点）。
- **只活在这次会话里**：卡片不落盘。新建 / 切换 / 删除会话会清空卡片区，重启应用也是空的，
  再跑一轮就又有。
- **头部两个按钮**：`Generate` 手动重生成（也是失败后的重试入口；生成中再点会提示已在生成）；
  `›` 折叠卡片区把宽度还给转录，折叠后仍显示卡片数量。
- **失败只在卡片区内说**：生成失败（网络问题、模型输出不成形）时保留该卡上一版内容，卡片上出现
  `Generation failed — retry`；不弹全局错误、不写进转录。

配置：与 CLI/TUI 共享会话仓库和配置的其余三层，但 GUI 的设置面板（右上角齿轮）只写
`slimcode_home/gui.toml`（默认 `~/.slimcode/gui.toml`，`SLIMCODE_HOME` 可覆盖目录），
**不碰**共享的 `config.toml`，因此 GUI 里改配置不影响 CLI/TUI：

```toml
model = "qwen-plus"                                               # 可选
base_url = "https://dashscope.aliyuncs.com/compatible-mode/v1"   # 可选
cache = true                                                     # 可选
api_key = "sk-..."                                               # 可选，明文（写入后自动 chmod 600）

system_prompt = "You are a helpful assistant."                   # 可选，宿主自带的基础系统提示
system_prompt_exact = true                                       # 可选，默认 false；true 时只发基础提示
thinking = false                                                 # 可选，三态：省略 = SDK 默认，true / false 强制开关
temperature = 0.7                                                # 可选，采样温度

[run_config]
parallel_tools = true     # 可选，默认 true
max_iterations = 10       # 可选，默认不设上限
timeout_ms = 5000         # 可选，默认无超时；单位是毫秒
```

未设置的字段沿用四层优先级（env / `config.toml` / 默认值）；API key 缺省同样取
`DASHSCOPE_API_KEY`。会话级设置（`system_prompt` / `system_prompt_exact` / `thinking` /
`temperature` / `[run_config]`）在下次提示时通过「重建并恢复当前会话」生效，历史保留；它们不写入
转录、不影响卡片生成，GUI 也没有单回合的系统提示覆盖入口。

### Skills（技能）

Skill 是一份可安装的 agent 指令：一个 `SKILL.md` 文件，开头为 YAML 风格
frontmatter，后接 markdown 正文。frontmatter 支持：

```markdown
---
name: my-skill
description: What this skill does and when to use it
disable-model-invocation: true   # 可选；省略 = false
---

# 正文（触发 /skill:my-skill 时作为指令交给 agent）
```

- `name`：触发名（`/skill:name`），只能是字母、数字、`_`、`-`，不能与内置命令重名；
- `description`：一句话说明（用于 `/skills` 列表与系统提示词）；
- `disable-model-invocation`：可选。设为 `true` 时该 skill 的**描述不会写入系统提示词**
  （agent 不会自动得知/调用它），只能通过显式 `/skill:name` 触发；省略或 `false` 时描述
  会以 `## Skills` markdown 索引的一行（`- name: description [Read from <file>]`，`file`
  是该 skill 的 `SKILL.md` 路径）进入系统提示词，agent 可按需用 `read` 工具读取。

#### 作用域（user / project）

- **user**：`~/.slimcode/skills/`（可用 `SLIMCODE_HOME` 覆盖家目录），跨项目共享；
- **project**：`<cwd>/.slimcode/skills/`，仅当前项目；同名 skill 时 project 优先。

发现是**递归深搜**：根目录下任意深度含 `SKILL.md` 的目录都是一个 skill，分类目录
（如 `skills/engineering/ask-matt/SKILL.md`）会被逐层穿透；一个 skill 目录自身不会被
继续下钻（其子目录/文件是它的附属资源，如 `references/`）。每个 skill 以
`<name>/SKILL.md` 存放；也可在根目录直接放 `<name>.md` 单文件。触发名一律取
frontmatter 的 `name`，与所在深度无关。同一 scope 内同名冲突时**最浅目录优先**
（根级的 `/install-skill` 安装胜过嵌套的 vendored 副本），路径排序保证确定性。

**默认状态**：slimcode 不内置任何 skill——两个 scope 目录默认不存在（视为空），
首次 `/install-skill` 时才创建；所有 skill 均需自行安装，无随包分发的默认集。
想确认当前已装 skill 用 `/skills`。

#### 安装与使用

在 TUI 输入框中直接输入命令（无提示符）：

```text
/install-skill ~/skills/tdd --user
/install-skill ./my-skill.md --project
/skills
/skill:tdd 为这个模块补测试
```

- `/install-skill <path> --user|--project`：把目录（含 `SKILL.md`）或单个 markdown
  文件复制到对应 scope，`--user` 与 `--project` 二选一；同名 skill 会被覆盖更新；
  与内置命令重名的 skill 会被拒绝安装；安装成功后立即生效——新 skill 无需重启即可
  出现在 `/` 补全弹框、未知 `/` 的预测提示中，也可直接 `/skill:name` 触发；
- `/skills`：列出已安装 skill（`/skill:name` 触发名、描述、manual-only 标记、scope）；
- `/skill:name [任务]`：触发一个 skill，把其正文（+ 可选任务）作为一轮 agent 指令
  执行，以 pi 风格的 `<skill name location>` XML 块注入本轮 user 消息，并附
  `References are relative to <skill 目录>.` 一行供正文里的相对路径解析；与其它 `/`
  命令一样，skill 触发**不**写入输入历史；`/skill:` 前缀只出现在命令输入中，注入到
  LLM 的消息里是 skill 正文本身（而非 `/skill:name` 文本）；
- 系统提示词：可自动调用的 skill 以 `## Skills` markdown 索引广告给模型（每 skill 一行
  `- name: description [Read from <file>]`，`file` 是 `SKILL.md` 路径），并说明模型可按
  名字/描述匹配即用，或按用户显式 `/{name}` 引用触发；
- 去重：同一会话中若该 skill 已在更早的 message 加载过，则本次注入只保留
  `<skill name location>` 外壳与 base-dir 说明行，正文替换为一段 “already loaded”
  提示，让模型去更早的 message 里找指令，避免重复加载；
- 预测提示：输入未知的 `/` 前缀时，候选同时包含内置命令与 skill（如 `/td` →
  `did you mean: /skill:tdd`）；裸 `/` 列出全部。


### AGENTS.md 上下文文件（始终注入的指令）

除了按需触发的 Skill，slimcode 还会把 `AGENTS.md` 上下文文件**自动注入系统提示词**
（对齐 pi 的 project context 加载）。每轮新会话首轮 system 消息里都会包含这些文件，
作为 agent 的常驻指令。发现规则：

- **全局**：`~/.slimcode/AGENTS.md`（可用 `SLIMCODE_HOME` 覆盖目录），对所有项目生效；
- **项目**：只判定两个位置——当前工作目录自身，以及 **git 仓库根**（最近的含
  `.git` 条目的祖先目录；`.git` 可以是目录，也可以是 `gitdir:` 文件标记，兼容
  worktree/submodule）；git 根在前、cwd 在后的顺序注入；同一路径只注入一次
  （在 `~` 下运行时全局文件不会重复出现）。

注入内容以 `## Project context` markdown 章节出现在 system 消息里，每个文件的内容
被一个 `<project_instructions path scope>` XML 块包裹并标注其作用域
（`scope="global"` 或 `scope="project"`），段首声明**项目要求可覆盖全局要求**
（当两者冲突时以项目为准）。用 XML 块包裹内容，文件内部的标题/列表不会与外层
markdown 结构冲突。与 Skill 的区别：Skill 按需触发（`/skill:name`），上下文文件则
始终加载、无需触发。

写法示例——全局 `~/.slimcode/AGENTS.md` 放跨项目习惯（如“所有代码注释只用英文”），
项目根 `AGENTS.md` 放本仓库约定（如“提交前先跑 `cargo fmt`”）与工程纪律；项目
要求声明在全局之上。

### 系统环境信息（`## Environment`）

每轮新会话首轮 system 消息还包含一个 `## Environment` 章节，把启动时的环境
告诉模型，让它无需探测文件系统就知道平台与目录根：

- **OS**：操作系统名（`macos` / `linux` / `windows`）；
- **global home**：slimcode home（`$SLIMCODE_HOME` 或 `~/.slimcode`），全局
  AGENTS.md 与 skills 所在；
- **project home**：当前工作目录向上找最近的含 `.git` 的祖先目录；不在任何
  git 仓库内时回退到 OS 用户主目录（`$HOME`）。

环境信息在会话首轮冻结：picker 载入的会话沿用首轮的值，不会因当前启动目录
不同而刷新（会话不记录工作目录）。

### 输入历史与多行 prompt

输入历史（`input history`，区别于会话的消息历史 `message history`）记录你提交过的
普通 prompt，存于 `~/.slimcode/history.json`（JSON 数组，上限 500 条，超出丢最旧），
跨运行保留；`/` 命令不记入。`/!N` 编号以 `1` = 最新，重跑沿用当前会话、保留消息历史。

多行 prompt：在 TUI 输入框中按 `Shift+Enter`（或 `Ctrl+J`）插入换行，按 `Enter`
提交整个多行 prompt 为**一条**用户消息；多行 prompt 中的 `/` 开头行是 prompt 内容
而非命令。输入框高度随内容（自动折行后）增长，上限为终端高度的 30%，超长内容在
框内滚动、光标始终可见（pi 风格编辑器）。
（ADR-0001 的 `\` 续行方案随行式 REPL 一并移除——raw mode 下 Shift+Enter 与 Enter
可区分，故 Shift+Enter 成为多行换行键，Enter 直接提交。）

### 会话文件

会话**按项目分区**存放：每个项目一个目录，目录名是该项目的 project home（git 仓库根，
非 git 时回退到 OS 用户家目录）的 basename 加路径 hash——所以同一项目每次启动都落到
同一目录，不同路径的同名仓库也不会混到一起。每个会话是一个追加式 JSONL 日志
（ADR-0009）：
`~/.slimcode/sessions/<project-key>/<id>.jsonl`，首行为日志头
（`type`/`v`/`id`/`created_at`/`project_home`），之后每条进入历史的消息（
assistant 回复、每个工具结果）各占一行、随 turn 进行实时追加；`title` 变更也会追加为
一条 `title` 记录。日志格式见 [ADR-0009](./adr/0009-appended-jsonl-session-log.md)。

写入侧不校验、不 fsync，崩溃最多留下一个残缺尾行；读取侧**宽容**：未知/损坏的记录行
会被跳过并计数，残缺尾行会被丢弃并补一个换行，悬空的工具调用批次会在内存中补上
`Error: interrupted` 结果（磁盘字节不会被改写）。载入（picker 的 `Enter`）若遇到跳过
记录或修补的工具调用，会给出相应 notice。**加载后**，该会话的历史消息会重放到 transcript
（用户 prompt 框、assistant 文本、成对的工具调用/结果块），屏幕重新显示这段对话而不是
停在 header；之后继续的新消息按常规追加。继续对话时，历史消息（含系统提示与
`## Environment` 环境信息）原样作为上下文传入，环境沿用首轮冻结值。
会话不记录工作目录——恢复后工具作用于当前启动目录。

`/session` 的列表**只作用于当前项目**：其他项目的会话不会被列出，也不会被加载。
升级前旧的整文件 `sessions/<id>.json` 会留在磁盘上但不可见（不列出、不加载、不被空
会话清理删除），只计入磁盘配额（见下）。

**磁盘清理**（避免会话文件堆满磁盘）：

- **启动时**：静默删除当前项目内**重放不到任何 assistant 消息**的 `.jsonl` 日志
  （0 字节、日志头损坏、或只有头的崩溃残留），无任何提示；
- **每次追加后**：统计整个 `sessions/` 目录（所有项目的 `.jsonl` 日志 + 遗留的旧
  扁平/`.json` 文件）的总字节数，超过配额（`config.toml` 的 `[sessions] max_mb`，默认
  500 MiB）时按文件 mtime **从最旧**删除，直到总占用降到配额的一半（默认 250 MiB）。
  当前正在使用的会话永不被删，删空的项目目录一并移除；清理失败不影响会话。

配额与旧文件清理的细节见 [configuration.md](./configuration.md) 的「会话存储配额」节与
[ADR-0008](./adr/0008-project-scoped-sessions-with-quota-eviction.md)。

### 工具集

agent 在启动目录内可用八种工具：`read`、`write`、`edit`、`bash`、`grep`、
`find`、`ls`、`todo`。一次响应内的多个工具调用默认**并行**执行（各自独立线程，事件按完成
顺序显示、结果按模型返回顺序写入会话历史）；模型也可对相互依赖的任务返回单个调用、
多轮串行完成。工具失败会以 `Error: …` 反馈给模型供其自行纠正。

`todo` 维护当前会话的一份 Todo list，用 `action` 区分 `add`（新增，需 `title`）、
`delete` / `update`（按 `id`）、`list`（可带 `query` 搜索）。每次调用都返回当前完整清单
与一行 `next:` 提示（`list` 带 `query` 时另有一行 `match: N of M`，但不裁剪清单）；条目
状态为 `pending` / `in_progress` / `completed`。清单由会话消息
历史推导，随会话恢复与上下文压缩存活。TUI 中它显示为输入框上方的面板（空清单隐藏，
`Ctrl+T` 折叠 / 展开，回合运行中也可用），GUI 中显示为右侧 Cards 上方的独立面板（点击折叠）。
勾选框只读，
不能手动编辑清单；详见 [ADR-0032](./adr/0032-session-todo-list-over-message-history-replay.md)。

`read` 除 `path` 外还接受可选参数 `offset`（1 起始的起始行）与 `limit`（最多返回
行数）：`offset` 不带 `limit` 读到文件末尾，`limit` 不带 `offset` 从第 1 行起读；
越界/零 `limit` 返回空窗。TUI 中 `read` 块的标题带行窗（如 `read a.txt:10-20`）。
