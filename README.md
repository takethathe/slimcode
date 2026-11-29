# slimcode

English | [简体中文](README_zh.md)

An AI coding agent CLI written in Rust. Give it a prompt and the agent loops over eight tools —
`read` / `write` / `edit` / `bash` / `grep` / `find` / `ls` / `todo` — inside the target
directory until the task is done. The `todo` tool maintains a session-level Todo list that the
TUI and GUI show as a read-only panel. It supports streaming output, token usage accounting and
resumable sessions (an
append-only JSONL session log, ADR-0009). Besides the command line (one-shot / full-screen TUI)
there is a desktop GUI (Tauri + React); both share the same session log and configuration. The same
agent core is also embeddable by other frontends as `slimcode-sdk` or through a C ABI (FFI).

## Features

- One-shot, non-interactive mode: `slimcode "add an intro paragraph to the README"`
- Interactive full-screen TUI with `/help`, `/new`, `/session`, `/usage`, `/history`, and
  predictive hints (prefix matching) for unknown `/` commands
- Desktop GUI (Tauri v2 + React/Vite/Tailwind): streaming transcript, collapsible reasoning, tool
  cards (running / success / failure), session list with resume and delete, settings panel and `gui.toml`
- Streaming rendering of agent output; sessions are appended message by message
- Built on the DashScope (Bailian) OpenAI-compatible API, defaulting to the `qwen-plus` model
- Multi-line prompts (`Shift+Enter` inserts a newline in the TUI) and input history across runs
- Frontend-agnostic command registry and prediction logic (`slimcode-commands`) plus a shared
  application layer (`slimcode-app`), both reusable by other frontends

## Architecture

A cargo workspace with eight crates and a single binary, `slimcode`. Dependencies flow one way and
are asserted by a test (`crates/cli/tests/architecture.rs`, see ADR-0011):

| crate | package | responsibility |
| --- | --- | --- |
| `crates/ai` | `slimcode-ai` | LLM layer: wire `Message` / `Provider` / `ToolSpec` / `Delta` / `TokenUsage` (no slimcode dependencies) |
| `crates/core` | `slimcode-core` | agent runtime: `AgentEvent` / runner loop / `AgentMessage` / `Tool{spec,run}` (→ ai) |
| `crates/commands` | `slimcode-commands` | pure command registry + fuzzy prediction (no dependencies) |
| `crates/app` | `slimcode-app` | frontend-agnostic application layer: `DisplayItem`/`map_event`/`Renderer`/`run_turn`, context assembly, session and input-history persistence, skills, the eight tools (→ ai, core, commands) |
| `crates/tui` | `slimcode-tui` | terminal widget library: `App` reducer + frame loop + `RenderItem`/`UiHandler` seam (no slimcode dependencies) |
| `crates/cli` | `slimcode` | the only binary = entry point: argv / mode selection (one-shot text vs interactive TUI) / config / service construction / command semantics / session persistence / the two display adapters |
| `crates/sdk` | `slimcode-sdk` | embeddable SDK: `create_agent_session` → `AgentSession` (prompt / steer / follow_up / clear_pending / compact_now / abort / dispose / subscribe / messages / session_id / title / usage) + `SdkEvent` (Display / Message / TurnFinished / Compacted); sessions reuse the existing JSONL log (→ app) |
| `crates/ffi` | `slimcode-ffi` | FFI module: plain C ABI (cdylib + rlib), per-handle event queues (instead of callbacks), flat JSON wire contract (ADR-0023) |

Outside the workspace there is a frontend directory `gui/` with its own Cargo.toml / package.json.
It is not part of the dependency matrix above (see ADR-0024):

| directory | responsibility |
| --- | --- |
| `gui/src-tauri` | Tauri host `slimcode-gui`: embeds `slimcode-sdk` directly (no FFI, no spawned binary), `AppController` state machine (one active session + worker thread), Tauri command surface and `Channel` event bridge, `gui.toml` settings |
| `gui/ui` | React + Vite + Tailwind frontend: transcript (text / reasoning / tool cards / usage / compaction notice), session list, top bar, settings panel |

## Installation

Build the cargo workspace from source:

```bash
cargo build --release
```

The artifact is `target/release/slimcode`. Rust (edition 2024) and cargo are required.

### Desktop GUI

The GUI lives outside the workspace (`gui/`). Besides Rust it needs Node.js (Vite 8 requires
`^20.19` or `>=22.12`) and, on macOS, the Xcode Command Line Tools (to link the webview):

```bash
cd gui
npm install     # also installs the gui/ui frontend dependencies
```

The host (Rust side) does not need to be built separately — `npm run dev` / `npm run build` drive
the Tauri CLI, which builds it.

## Configuration

Configuration has four layers, highest priority first: command-line flags > environment variables >
`config.toml` > defaults.

- **API key (required)**: resolved as `--api-key` > `DASHSCOPE_API_KEY` > `[ai] api_key`.
  `slimcode config` writes it interactively into `~/.slimcode/config.toml` (plaintext key, `chmod 600`
  applied on write; startup reminds you with `chmod 600` if permissions are too open):

  ```bash
  export DASHSCOPE_API_KEY=sk-...   # or
  slimcode config                   # interactively write model / base_url / api_key into config.toml
  ```

- **Command-line flags (optional, temporary)**: `--model <model>` overrides the model id,
  `--base-url <url>` overrides the endpoint base URL, `--api-key <key>` temporarily overrides the
  API key:

  ```bash
  slimcode --model qwen-max "add an intro paragraph to the README"
  ```

- **config.toml (optional)**: located at `~/.slimcode/config.toml` (the directory can be overridden
  with `SLIMCODE_HOME`). Under `[ai]`, `base_url` / `model` / `cache` / `api_key` are all optional
  (`api_key` is a plaintext secret; `chmod 600` is recommended after writing):

  ```toml
  [ai]
  base_url = "https://dashscope.aliyuncs.com/compatible-mode/v1"
  model = "qwen-plus"
  api_key = "sk-..."   # optional: plaintext key; startup reminds you to chmod 600 if too open
  ```

- **Environment variables**:

  | variable | effect | default |
  | --- | --- | --- |
  | `DASHSCOPE_API_KEY` | Bailian API key (required; `--api-key` > env > `[ai] api_key`) | — |
  | `SLIMCODE_AI_BASE_URL` | endpoint base URL | `https://dashscope.aliyuncs.com/compatible-mode/v1` |
  | `SLIMCODE_AI_MODEL` | model id | `qwen-plus` |
  | `SLIMCODE_HOME` | slimcode home directory (holds `config.toml` and `sessions/`) | `~/.slimcode` |

## Usage

### One-shot, non-interactive mode

Run a single prompt in the target directory and exit:

```bash
slimcode "add an intro paragraph to the README"
slimcode --cwd /path/to/repo "run cargo test and fix the failing cases"
slimcode --model qwen-max "add an intro paragraph to the README"
```

Token usage is printed at the end (the one-shot CLI does not persist a session).

### Interactive TUI

Starting without arguments enters the full-screen TUI. Sessions are appended line by line to
`~/.slimcode/sessions/<project-key>/<id>.jsonl` (the file is created when the first assistant
message appears; after that every message entering history occupies one line):

```bash
slimcode
```

| command | effect |
| --- | --- |
| `<prompt>` | run one agent loop turn with the text as a user message (`Shift+Enter` for a newline) |
| `/help` | list commands |
| `/new` | start a new session (clears messages, usage and the screen) |
| `/session` | open the full-screen session picker: lists saved sessions of the **current project**, move with `↑`/`↓`/`PgUp`/`PgDn` (or the mouse wheel), `Enter` loads, `Esc` closes |
| `/usage` | show cumulative token usage |
| `/history` | list input history (last 20 entries, newest first, numbered) |
| `/!!` | rerun the most recent prompt |
| `/!N` | rerun prompt number N |
| `/exit` / `/quit` | quit |

Typing an unknown `/` command produces a **predictive hint**: the typed prefix is matched against
command names and their aliases (e.g. `/his` → `did you mean: /history`); a bare `/` lists all
commands, and a prefix that matches nothing suggests running `/help`. These hints come from the
frontend-agnostic `slimcode-commands` registry, so other frontends can reuse the same command
definitions and completion logic (currently used by the TUI; GUI v1 only has prompt input and does
not expose this `/` command surface).

### Desktop GUI

Besides the command line (one-shot / TUI) there is a Tauri desktop app (`gui/`, ADR-0024): a native
window with a web-technology UI that embeds `slimcode-sdk` directly, so no `slimcode` binary is
needed.

Prerequisites: Rust and cargo, Node.js (Vite 8 requires `^20.19` or `>=22.12`), and the Xcode
Command Line Tools on macOS. First-time setup:

```bash
cd gui
npm install     # also installs the gui/ui frontend dependencies
```

Start it:

```bash
npm run dev     # dev mode: vite on localhost:1420 + native window, frontend hot reload
npm run build   # package: on macOS produces .app and .dmg in src-tauri/target/release/bundle/
```

The GUI uses the **working directory of the launching process** as the project directory (sessions
are partitioned per project, just like the CLI), so launch it from the target project directory to
see that project's sessions — once packaged:

```bash
cd /path/to/repo
"/path/to/gui/src-tauri/target/release/bundle/macos/slimcode GUI.app/Contents/MacOS/slimcode-gui"
```

(In dev mode the host's working directory is `gui/src-tauri`, so you see that directory's project
space.)

| feature | description |
| --- | --- |
| Input box | `Enter` sends, `Shift+Enter` inserts a newline; the running turn can be aborted |
| Transcript | streaming text, collapsible reasoning, tool cards (running / success / failure, expandable to see the result), token usage row, compaction notice |
| Top bar | session title, model name, context occupancy (e.g. `45.3%/200k`, changing colour by threshold) |
| Sidebar | saved sessions of the current project (title + time), click to resume, can be deleted |

It shares the session store with the CLI/TUI (the same `~/.slimcode/sessions/<project-key>/`:
sessions created by the CLI/TUI can be resumed in the GUI and vice versa), the remaining three
configuration layers, and the eight tools / skills / AGENTS.md context. The settings panel (gear
icon, top right) writes `~/.slimcode/gui.toml` (the directory can be overridden with
`SLIMCODE_HOME`) and overrides `model` / `base_url` / `cache` / optional `api_key` (plaintext,
`chmod 600` applied on write) with the highest priority. It does **not** touch the shared
`config.toml`, so changing settings in the GUI does not affect the CLI/TUI:

```toml
model = "qwen-plus"                                               # optional
base_url = "https://dashscope.aliyuncs.com/compatible-mode/v1"   # optional
cache = true                                                     # optional
api_key = "sk-..."                                               # optional
```

Unset fields fall back to the four-layer priority (env / `config.toml` / defaults); a missing API
key is likewise taken from `DASHSCOPE_API_KEY`.

## Documentation

- [User manual](docs/user-manual.md): installation, configuration and usage
- [Configuration reference](docs/configuration.md): the four configuration sources, config.toml, environment variables and command-line flags
- [Development guide](docs/development.md): architecture, design decisions, build and test workflows
- [Explanation](docs/explanation.md): background, concepts and design rationale
- [ADR index](docs/adr/): architecture decision records

## License

[MIT](LICENSE)
