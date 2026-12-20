//! slimcode-app: frontend-agnostic application modules.
//!
//! Everything here is reusable by any frontend — the one-shot CLI, the TUI,
//! or a web UI — without depending on the terminal binary.
//!
//! Modules:
//! - [`config`]: four-layer config resolution (frontend overrides > env >
//!   `config.toml` > defaults), producing a [`slimcode_ai::ProviderConfig`].
//! - [`session`]: `SessionStore` + session metadata helpers.
//! - [`bot_session`]: slimbot-compatible bot session logs, meta sidecars and
//!   memory-only ephemeral sessions (ADR-0038 D4).
//! - [`consolidation`]: the bot turn-end component — summarize the old span
//!   into the history store, evict it and record a cursor in session meta.
//! - [`bot_context`]: per-turn bot system-prompt assembly — bootstrap,
//!   effective memory, the last consolidation summary and runtime context.
//! - [`history`]: `HistoryStore` for input history persistence.
//! - [`skills`]: `Skill` model + `SkillStore` for user/project-scoped skill
//!   discovery, installation, and `/`-trigger prediction.
//! - [`context`]: `ContextBuilder` assembling one turn's message list from a
//!   system prompt, context files, skills, history, and a user prompt / skill
//!   trigger.
//! - [`compaction`]: token estimation, the auto-compaction threshold, and the
//!   LLM-backed summarization that replaces an old history span with a
//!   `CompactSummary`.
//! - [`context_files`]: `AGENTS.md` discovery (global home file + project
//!   cwd/git-root files) and its `## Project context` system-prompt rendering.
//! - [`tools`]: the eight-tool set bound to a working directory.
//! - [`render`]: the frontend-agnostic renderer seam — `DisplayItem`,
//!   `map_event`, and the `Renderer` trait (ADR-0004).
//! - [`runner`]: the shared turn loop that streams every `AgentEvent` to a
//!   `Renderer` live (ADR-0004).
//! - [`preset`]: the code-type preset's built-in default phase hooks
//!   (ADR-0031 D5) — today the `pre_tool` skill-read interception.
//! - [`follow_up`]: the follow-up-message policy — a bounded queue plus the
//!   `before_stop` hook that answers it when the agent would otherwise stop
//!   (ADR-0033 D3/D4).
//! - [`memory`]: category-scoped long-term memory with a pluggable backend,
//!   host-supplied documents/templates, keyword search, pre-write snapshots,
//!   a history cursor and the `memory_search` tool (ADR-0038 D5).
//! - [`governance`]: pre-request loop maintenance derived from one window
//!   anchor — orphan drop, missing-result backfill, microcompact, snip and
//!   tool-result budget (ADR-0038 D1).
//! - [`approval`]: opt-in risk gate — risk / control levels, the pending
//!   store, the gate decision, Ask turn-end redemption, pending-round history
//!   merging and pin protection (ADR-0038 D6); mounted via `BotPreset`'s
//!   extra-hooks seam, never on the code preset.
//! - [`provider_error`]: provider failure classification and the alert /
//!   pressure-relief / fail-in-place routing derived from the kind (ADR-0038 D1).
//! - [`tool_result`]: tool-result post-processing — non-empty guarantee, error
//!   formatting, long-result persistence and head/tail truncation (ADR-0038 D1).
//! - [`path_sandbox`]: workspace path resolution and protected-document refusal
//!   seam (ADR-0038 D1).
//! - [`turn_context`]: per-turn channel / chat / origin context readable by
//!   tools without an explicit parameter (ADR-0038 D1).
//! - [`agent_definition`]: `agents/*.md` frontmatter parsing and a validated
//!   registry whose prompt section is injectable into context.
//! - [`tool_catalog`]: tool name → factory catalog, separating which tools
//!   exist from which tools a run mounts, with per-run overrides.
//! - [`subagent`]: the opt-in runtime — concurrency gate, ephemeral nested
//!   sessions, synchronous nested runs and the host callback seam.

pub mod agent_definition;
pub mod approval;
pub mod bot_context;
pub mod bot_session;
pub mod compaction;
pub mod config;
pub mod consolidation;
pub mod context;
pub mod context_files;
pub mod engine;
pub mod follow_up;
pub mod governance;
pub mod history;
pub mod memory;
pub mod path_sandbox;
pub mod preset;
pub mod provider_error;
pub mod render;
pub mod runner;
pub mod session;
pub mod skills;
pub mod subagent;
pub mod todo;
pub mod tool_catalog;
pub mod tool_result;
pub mod tools;
pub mod turn_context;

// The core/ai types the SDK (and other app consumers) name in their public
// APIs, re-exported so a downstream crate can depend on `slimcode-app` alone
// and still spell `slimcode_app::AgentMessage` / `slimcode_app::StopReason` / …
// without a direct `slimcode-core` / `slimcode-ai` dependency (ADR-0011 D4,
// ADR-0021 D1: sdk → app → ai/core/commands).
pub use slimcode_ai::BailianProvider;
pub use slimcode_core::agent::ToolSpec;
pub use slimcode_core::agent::{
    AbortReason, AfterChat, AfterChatHook, AfterTool, AfterToolHook, AfterTurn, AfterTurnHook,
    AgentEvent, BeforeStop, CancelToken, Delta, Extensions, FinishReason, GateHook, HookAction,
    PhaseHooks, PostIteration, PreChat, PreTool, PreToolHook, PreTurn, Provider, ProviderConfig,
    ProviderSettingsPatch, RunConfig, RunSpec, RunState, SpanRecorder, StopReason, TokenUsage,
    Tool, ToolDecision, ToolHookAction, Tracer, USER_MESSAGE_QUEUE_CAPACITY, UserMessageQueue,
    drain_user_messages_before_stop, drain_user_messages_pre_chat, ensure_finite_temperature,
};
pub use slimcode_core::session::{
    AgentMessage, Message, MessageStopReason, Part, Role, Session, ToolCall,
};

pub use approval::TurnKind;
pub use engine::{Engine, Preset};
pub use follow_up::{FollowUpQueue, follow_up_when_stopped};
// Opt-in subagent facility (ADR-0038 D7). The SDK re-exports these verbatim so
// a bot host depends on `slimcode-sdk` alone; the code preset never mounts it.
pub use agent_definition::{
    AgentDefError, AgentDefinition, AgentRegistry, FORBIDDEN_AGENT_TOOLS, default_tool_set,
    load_registry, parse_agent, validate_tools,
};
pub use subagent::{
    AcquireMode, CompletedRun, ProviderFactory, ResultSink, SUBAGENT_TOOL_NAME, StartReject,
    StartRequest, StartedRun, SubagentResult, SubagentRuntime, compose_result, mount_subagent,
    subagent_phase_hooks, subagent_tool,
};
pub use tool_catalog::{ToolCatalog, ToolFactory, ToolOverrides};
// The canonical `/` command vocabulary, so a host consuming `slimcode-app`
// (or the SDK re-export) never needs a second `slimcode-commands` dependency
// (ADR-0039 D4). `slimcode-app::skills::complete_in` already reads this same
// registry, including its `gui_applicable` flag.
pub use slimcode_commands::{COMMANDS, Command, CommandKind, find, suggest};

#[doc(hidden)]
pub mod testutil;
