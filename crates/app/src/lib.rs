//! slimcode-app: frontend-agnostic application modules.
//!
//! Everything here is reusable by any frontend — the one-shot CLI, the TUI,
//! or a web UI — without depending on the terminal binary.
//!
//! Modules:
//! - [`config`]: four-layer config resolution (frontend overrides > env >
//!   `config.toml` > defaults), producing a [`slimcode_ai::ProviderConfig`].
//! - [`session`]: `SessionStore` + session metadata helpers.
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

pub mod compaction;
pub mod config;
pub mod context;
pub mod context_files;
pub mod engine;
pub mod follow_up;
pub mod history;
pub mod preset;
pub mod render;
pub mod runner;
pub mod session;
pub mod skills;
pub mod todo;
pub mod tools;

// The core/ai types the SDK (and other app consumers) name in their public
// APIs, re-exported so a downstream crate can depend on `slimcode-app` alone
// and still spell `slimcode_app::AgentMessage` / `slimcode_app::StopReason` / …
// without a direct `slimcode-core` / `slimcode-ai` dependency (ADR-0011 D4,
// ADR-0021 D1: sdk → app → ai/core/commands).
pub use slimcode_ai::BailianProvider;
pub use slimcode_core::agent::ToolSpec;
pub use slimcode_core::agent::{
    AbortReason, AfterChat, AfterChatHook, AfterTool, AfterToolHook, AfterTurn, AfterTurnHook,
    BeforeStop, CancelToken, Delta, Extensions, FinishReason, GateHook, HookAction, PhaseHooks,
    PostIteration, PreChat, PreTool, PreToolHook, PreTurn, Provider, ProviderConfig,
    ProviderSettingsPatch, RunConfig, RunSpec, RunState, SpanRecorder, StopReason, TokenUsage,
    Tool, ToolDecision, ToolHookAction, Tracer, USER_MESSAGE_QUEUE_CAPACITY, UserMessageQueue,
    drain_user_messages_before_stop, drain_user_messages_pre_chat, ensure_finite_temperature,
};
pub use slimcode_core::session::{AgentMessage, Message, MessageStopReason, Part, Role, Session};

pub use engine::{Engine, Preset};
pub use follow_up::{FollowUpQueue, follow_up_when_stopped};

#[doc(hidden)]
pub mod testutil;
