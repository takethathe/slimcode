//! slimcode-sdk: programmatic, session-centric access to slimcode's agent
//! loop (ADR-0021, spec `.scratch/sdk/spec.md`).
//!
//! One call [`create_agent_session`] builds a persistent [`AgentSession`];
//! [`AgentSession::prompt`] runs a whole agent turn on the calling thread,
//! driving the code preset hooks plus its own steering adapters and the app
//! layer's follow-up hook through the public Engine seam
//! ([`slimcode_app::engine::Engine`], as `Preset::Custom`) — no second turn
//! loop.
//! Events are delivered to listeners in subscription order over the session's
//! internal bounded message-bus ([`AgentSession::subscribe`]: streamed
//! `Display` items, per-message `Message` events, and a final `TurnFinished`),
//! drained on a dispatcher thread so a slow subscriber never stalls the turn;
//! `prompt` / `compact_now` flush the bus before returning, so a host sees its
//! whole ordered event stream by the time the call returns. The session
//! persists as the existing JSONL session log
//! (project-partitioned, `/session`-picker compatible), replayable through
//! [`slimcode_app::session::SessionStore`].
//! Hosts pick a persistence model from the crate's curated re-exports: the
//! project-partitioned [`SessionStore`] for code sessions or the slimbot-compatible
//! [`BotSessionStore`] (with memory-only [`BotSession::ephemeral`]) for bot runs
//! (ADR-0038 D4).
//!
//! The crate depends only on `slimcode-app` (→ `ai` / `core` / `commands`),
//! never on a terminal crate, so non-terminal hosts can embed it
//! (ADR-0011 D4, ADR-0021 D1).
//!
//! Synchronous by design (spec D4): a host that needs non-blocking behavior
//! runs `prompt` on its own thread and cancels the turn with
//! [`AgentSession::abort`], which touches only the shared cancel token and
//! never waits on the session lock; [`AgentSession::steer`] and
//! [`AgentSession::follow_up`] queue user text for the running turn over their
//! own shared queues, likewise without touching the session lock — a steer
//! enters the next provider request, a follow-up only the would-stop boundary.
//! Both queues are bounded (64 entries; a full queue is an explicit error, never
//! a silent drop) and drain-all per boundary; [`AgentSession::clear_pending`]
//! withdraws what is still undelivered and hands it back to the host, so text
//! only leaves the system undelivered through an explicit withdraw or disposal.
//! [`AgentSession::dispose`] clears both queues, rejects every later `steer` /
//! `follow_up` / `prompt`, cancels an in-flight turn, and silences subscribers.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};

mod bus;
pub mod catalog;
mod facade;

use slimcode_app::config as app_config;
use slimcode_app::config::Overrides;
use slimcode_app::context::Environment;
use slimcode_app::context_files::load_context_files;
use slimcode_app::engine;
use slimcode_app::preset;
use slimcode_app::session::{infer_title, new_session_id, now_rfc3339, project_key};
use slimcode_app::skills::SkillStore;
use slimcode_app::tools;

/// Re-exports of the `slimcode-app` / core types this crate's public API names
/// ([`Provider`] / [`Tool`] / [`Skill`] on [`AgentSessionOptions`],
/// [`AgentMessage`] / [`StopReason`] / [`TokenUsage`] / [`DisplayItem`] on the
/// event and accessor surface), plus the curated Engine construction/hook seam
/// so a host can depend on `slimcode-sdk` alone — no second direct
/// `slimcode-app` dependency. [`Context`] and [`Renderer`] are included because
/// [`Engine::run_turn`] names them; [`ensure_finite_temperature`] is shared with
/// hosts so every boundary reports the same error.
pub use slimcode_app::bot_session::{
    BotContent, BotContentBlock, BotMessage, BotMessageMeta, BotSession, BotSessionMeta,
    BotSessionStore, BotToolCall, DEFAULT_CHAR_PER_TOKEN_RATIO,
};
pub use slimcode_app::context::{Context, ContextBuilder};
/// Project-home resolution and keying, so a frontend can build the same
/// project-scoped store the SDK pins into its sessions (ADR-0039 D4).
pub use slimcode_app::context_files::resolve_project_home;
/// Bot-harness memory building blocks (ADR-0038 D5): the host supplies the
/// document paths/templates and may replace the backend; the SDK only curates
/// the exports and mounts the `memory_search` tool when the host asks for it.
pub use slimcode_app::memory::{
    DEFAULT_LIMIT, DocumentSnapshot, EditOutcome, HistoryEntry, HistoryStore, MAX_LIMIT,
    MEMORY_SEARCH_TOOL_NAME, MarkdownBackend, MemoryBackend, MemoryCategory, MemoryEntry,
    MemoryLayout, MemoryService, ScoredEntry, SnapshotRef, SnapshotStore, memory_search_tool,
};
pub use slimcode_app::render::{DisplayItem, Renderer};
pub use slimcode_app::session::SessionStore;
pub use slimcode_app::skills::Skill;
pub use slimcode_app::{
    AbortReason, AfterChat, AfterChatHook, AfterTool, AfterToolHook, AfterTurn, AfterTurnHook,
    AgentEvent, AgentMessage, BailianProvider, BeforeStop, CancelToken, Delta, Engine, Extensions,
    FinishReason, FollowUpQueue, GateHook, HookAction, Message, MessageStopReason, Part,
    PhaseHooks, PostIteration, PreChat, PreTool, PreToolHook, PreTurn, Preset, Provider,
    ProviderConfig, ProviderSettingsPatch, Role, RunConfig, RunSpec, RunState, Session,
    SpanRecorder, StopReason, TokenUsage, Tool, ToolCall, ToolDecision, ToolHookAction, ToolSpec,
    Tracer, USER_MESSAGE_QUEUE_CAPACITY, UserMessageQueue, drain_user_messages_before_stop,
    drain_user_messages_pre_chat, ensure_finite_temperature, follow_up_when_stopped,
};

/// The turn-end seam and the code preset's two helpers, exported so a host
/// that customizes compaction / consolidation needs only `slimcode-sdk`
/// (ADR-0039 D4). `SpanRecorder` above closes the same gap for a host's own
/// [`Tracer`].
pub use slimcode_app::preset::{TurnEndComponent, TurnEndCtx, compaction_turn_end, noop_turn_end};

/// Bot harness building blocks, curated so a bot host depends on `slimcode-sdk`
/// alone (ADR-0038 D3/D5). The implementations live in `slimcode-app`; this
/// crate only re-exports them alongside the Engine seam they plug into. The
/// modules stay reachable for the full type surface, and the entry points a
/// host mounts directly are named at the root.
pub use slimcode_app::bot_context::BotContextInput;
pub use slimcode_app::consolidation;
pub use slimcode_app::consolidation::{
    ConsolidationOutcome, ConsolidationPin, ConsolidationTurnEnd, HistorySink, PinRule,
    apply_consolidation, consolidate, consolidate_with_pin, should_consolidate,
};
pub use slimcode_app::governance;
pub use slimcode_app::governance::{
    PressureAnchor, PressureLimits, apply_tool_result_budget, backfill_missing_tool_results,
    drop_orphan_tool_results, govern, governance_pre_chat, microcompact, snip_messages,
};
pub use slimcode_app::preset::BotPreset;

/// Opt-in approval module (ADR-0038 D6): the host supplies the tool-name →
/// risk-level table and wraps a [`BotPreset`] with [`approval_bot_preset`].
/// The code preset never mounts it, so it never emits `ApprovalRedeemed`.
pub use slimcode_app::approval;
pub use slimcode_app::approval::{
    ApprovalAskAbort, ApprovalConfig, ApprovalRuntime, ApprovalStore, ControlLevel, GateDecision,
    GateEnv, LevelControls, LiveApprovals, PendingApproval, RedeemedApprovals, RiskLevel,
    RiskTable, UNREDEEMED_TEXT_PREFIX, VETOED_TEXT_PREFIX, approval_bot_preset,
    approval_phase_hooks, args_hash, denied_text, is_live_pin, merge_approval_rounds,
    pending_guidance_text, pin_approval_id_of, take_redeemed, unattended_denied_text,
    user_boundary_before, vetoed_text,
};

/// Small harness items (ADR-0038 D1): provider failure classification /
/// routing, tool-result post-processing, the workspace path sandbox and the
/// per-turn `TurnContext`. Implementations live in `slimcode-app`; the SDK
/// curates the surface so a bot host depends on `slimcode-sdk` alone. The
/// modules themselves are re-exported so the two `classify` helpers stay
/// namespaced (`provider_error::classify` / `path_sandbox::classify`).
pub use slimcode_app::path_sandbox;
pub use slimcode_app::path_sandbox::{
    MEMORY_DOCUMENT, ProtectedKind, WorkspaceSandbox, refusal_text,
};
pub use slimcode_app::provider_error;
pub use slimcode_app::provider_error::{
    ProviderError, ProviderErrorKind, ProviderFailureEffects, ProviderFailureRoute,
    ProviderFailureRouter, apply_provider_failure_route, classify_run_error, route_for,
};
pub use slimcode_app::tool_result;
pub use slimcode_app::tool_result::{
    TOOL_RESULTS_DIR, ToolResultPipeline, build_persisted_reference, ensure_nonempty_tool_result,
    format_tool_error, persist_tool_result, persist_tool_result_file, process_tool_result,
    truncate_text_head_tail,
};
pub use slimcode_app::turn_context;
pub use slimcode_app::turn_context::{
    TurnContext, clear_turn_context, current_turn, current_turn_origin, current_turn_target,
    install_turn_context, turn_context_phase_hooks, with_turn_context,
};

/// Subagent facility (ADR-0038 D7): the opt-in runtime, its `ToolCatalog`,
/// agent definitions and the `subagent` tool, curated so a bot host depends on
/// `slimcode-sdk` alone. The code preset never mounts any of it.
pub use slimcode_app::agent_definition::{
    AgentDefError, AgentDefinition, AgentRegistry, FORBIDDEN_AGENT_TOOLS, default_tool_set,
    load_registry, parse_agent, validate_tools,
};
pub use slimcode_app::subagent::{
    AcquireMode, CompletedRun, ProviderFactory, ResultSink, SUBAGENT_TOOL_NAME, StartReject,
    StartRequest, StartedRun, SubagentResult, SubagentRuntime, compose_result, mount_subagent,
    subagent_phase_hooks, subagent_tool,
};
pub use slimcode_app::tool_catalog::{ToolCatalog, ToolFactory, ToolOverrides};

/// The session catalog: list / snapshot / title / resume / delete over the
/// project-scoped session store, so frontends never open session files
/// themselves (ADR-0039 D4).
pub use catalog::SessionCatalog;

/// Four-layer config resolution and host overrides (ADR-0039 D4). The types
/// are the app layer's own vocabulary, re-exported verbatim — no second
/// config DTO.
pub mod config {
    pub use slimcode_app::config::{
        ApiKeySource, AppConfig, ConfigAnswers, DEFAULT_BASE_URL, DEFAULT_MAX_MB, DEFAULT_MODEL,
        ENV_API_KEY, ENV_BASE_URL, ENV_CACHE, ENV_HOME, ENV_MODEL, Overrides, load_app_config,
        max_mb_to_bytes, merge_config_toml, read_ai_fields, resolve_max_mb, slimcode_home,
    };
}

/// Skill discovery / installation, `/skill:name` prompt preprocessing and
/// the shared command-plus-skill completion candidates (ADR-0039 D4).
/// Re-exports only: one vocabulary for every frontend.
pub mod skills {
    pub use slimcode_app::skills::{
        CompletionItem, CompletionScope, PreparedPrompt, Skill, SkillScope, SkillStore, SkillView,
        combined_suggestions, complete, complete_in, find_skill, format_skills_for_prompt,
        is_builtin_command, parse_install_args, parse_skill_block, prepare_user_prompt,
        skill_for_read_args, skill_trigger, suggest_skills,
    };
}

/// The canonical `/` command registry and its prediction helpers (ADR-0026,
/// ADR-0039 D4). Frontends own command dispatch, but the names, aliases,
/// usage strings and `gui_applicable` flag have one shared source of truth.
pub mod commands {
    pub use slimcode_app::{COMMANDS, Command, CommandKind, find, suggest};
}

/// The persisted input-history store and its display helpers (ADR-0039 D4).
/// This is frontend input recall, deliberately distinct from Session message
/// history; the CLI and a host share the same file format and rendering.
pub mod history {
    pub use slimcode_app::history::{
        HISTORY_DISPLAY, HISTORY_LIMIT, HistoryStore, render_history, resolve_replay_index,
        trim_to_limit,
    };
}

/// The read-only Todo projection derived from a Session's Message history
/// (ADR-0032, ADR-0039 D4). The two Todo panels and any host derive the same
/// finished rows from the same history; nothing is cached or persisted here.
pub mod todo {
    pub use slimcode_app::todo::{
        Todo, TodoAction, TodoList, TodoProjection, TodoProjectionRow, TodoSnapshot, TodoStatus,
        project, replay, restore, save,
    };
}

/// Context-window occupancy and token estimation shared by the TUI footer,
/// the GUI Usage HUD and the compaction threshold (ADR-0039 D4). These are the
/// same helpers the code preset's turn-end compaction calls, so no frontend
/// reproduces the estimator or the window constant.
pub mod compaction {
    pub use slimcode_app::compaction::{
        DEFAULT_CONTEXT_WINDOW, estimate_message_tokens, estimate_total_tokens,
        estimated_context_window, should_compact,
    };
}

/// The frontend-agnostic event-to-display mapping and usage summary wording
/// (ADR-0004, ADR-0039 D4). Hosts consume the same `DisplayItem` vocabulary
/// the CLI renderer paints; no second display DTO is introduced.
pub mod render {
    pub use slimcode_app::render::{map_event, usage_summary};
}
/// The runtime-agnostic async facade over the synchronous kernel (ADR-0031 D3,
/// engine ticket 07): a [`PromptFuture`] for a turn driven on a dedicated OS
/// thread and an [`EventStream`] of the session's read-only events, reached
/// through [`AgentSession::prompt_async`] / [`AgentSession::event_stream`].
pub use facade::{EventStream, PromptFuture};

/// What an after-iteration hook asks the loop to do once its staged changes
/// have been applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterationAction {
    /// Flush the staged messages and run the next iteration.
    Continue,
    /// Flush the staged messages, then end the turn as an ordinary completion
    /// through the kernel's existing abort path.
    Stop,
}

/// The host callback fixed at session creation by
/// [`AgentSessionOptions::with_after_iteration`]. `Send + Sync` keeps an
/// [`AgentSession`] movable across threads (including the async facade's
/// dedicated kernel thread).
pub type AfterIterationHook =
    dyn Fn(&mut AfterIterationCtx) -> Result<IterationAction, String> + Send + Sync;

/// The provider policy fixed at session creation by
/// [`AgentSessionOptions::with_provider_policy`]. It is called before every
/// provider request with the upcoming 1-based iteration number and returns a
/// partial patch. `Send + Sync` keeps an [`AgentSession`] movable across
/// threads (including the async facade's dedicated kernel thread).
pub type ProviderPolicy = dyn Fn(usize) -> ProviderSettingsPatch + Send + Sync;

/// What an after-turn hook sees at the run-end boundary: the final stop
/// reason, the completed iteration count and a read-only history snapshot.
/// The SDK rebuilds session state from kernel-emitted message events, so no
/// mutable history is exposed here — a rewrite would never reach the session.
pub struct AfterTurnCtx {
    /// Why the run stopped (Completed, Cancelled, Abort, MaxIterations, Timeout).
    pub stop_reason: StopReason,
    /// Loop iterations completed in the run.
    pub iterations: usize,
    messages: Vec<AgentMessage>,
}

impl AfterTurnCtx {
    /// The final history at the run-end boundary, as a read-only snapshot.
    pub fn messages(&self) -> &[AgentMessage] {
        &self.messages
    }
}

/// The host callback fixed at session creation by
/// [`AgentSessionOptions::with_after_turn`]. It runs once at the kernel's
/// `after_turn` boundary on every stop path except a provider error, before
/// the terminal `TurnFinished` event and before SDK turn-end compaction. An
/// `Err` fails the whole turn. `Fn + Send + Sync + 'static` keeps an
/// [`AgentSession`] movable across threads.
pub type AfterTurnCallback = dyn Fn(&AfterTurnCtx) -> Result<(), String> + Send + Sync;

/// Adapt one SDK after-turn callback to the kernel's re-exported `AfterTurn`
/// phase. The context is a snapshot: the callback cannot mutate `RunState`,
/// and an `Err` propagates through the kernel's `?` so no `Stop` event is sent.
fn after_turn_adapter(hook: Arc<AfterTurnCallback>) -> AfterTurn<'static> {
    AfterTurn(Box::new(move |_spec, state, stop| {
        let ctx = AfterTurnCtx {
            stop_reason: stop.clone(),
            iterations: state.iterations,
            messages: state.messages.clone(),
        };
        hook(&ctx)
    }))
}

/// Adapt one SDK provider policy to the kernel's `pre_chat` phase. The kernel
/// clears the transient per-request patch at the top of every loop pass before
/// running `pre_chat`, so installing the patch here naturally scopes it to the
/// upcoming request; the sticky hook patch and the static loop config remain
/// the layers below it. `pre_chat` runs before the kernel increments
/// `RunState::iterations`, so the upcoming 1-based iteration is
/// `state.iterations + 1`.
fn provider_policy_adapter(policy: Arc<ProviderPolicy>) -> PreChat<'static> {
    PreChat(Box::new(move |_spec, state| {
        let iteration = state.iterations + 1;
        let patch = policy(iteration);
        // Validate before installing: an `Err` here makes the kernel fail the
        // turn ahead of the provider call, with no `after_turn` / `Stop` and
        // no configuration mutation, exactly like a provider error.
        if let Some(temperature) = patch.temperature {
            ensure_finite_temperature(temperature)?;
        }
        state.set_request_patch(patch);
        Ok(HookAction::Continue)
    }))
}

/// One buffered provider-setting change. The adapter applies these to
/// [`RunState`] only after the host closure returns `Ok`, so a hook error
/// leaves the run's settings untouched. `None` means "reset to the layer
/// below".
enum PendingSetting {
    Thinking(Option<bool>),
    Temperature(Option<f32>),
}

/// The read-only view and append-only staging surface handed to an
/// after-iteration hook. There is no way to rewrite, truncate or insert into
/// the existing history here: appended user messages go through the kernel's
/// staged-message path, the single emission point for `AgentEvent::Message`.
/// The set/reset pairs mirror [`RunState`]'s provider-override operations: the
/// host needs the same decisions at the hook boundary, and the context buffers
/// them so a hook error leaves the run atomic.
pub struct AfterIterationCtx {
    /// The 1-based iteration that just finished (the kernel's
    /// `RunState::iterations` at the `post_iteration` boundary).
    pub iteration: usize,
    messages: Vec<AgentMessage>,
    appended: Vec<String>,
    settings: Vec<PendingSetting>,
}

impl AfterIterationCtx {
    /// The 1-based iteration that just finished, including every tool result
    /// of its batch. Also available as the public [`Self::iteration`] field.
    pub fn iteration(&self) -> usize {
        self.iteration
    }

    /// The full history at this boundary, including the tool results that
    /// just landed, as a read-only snapshot.
    pub fn messages(&self) -> &[AgentMessage] {
        &self.messages
    }

    /// Stage one user message for the next iteration. Repeated calls are
    /// flushed in call order, after the hook returns `Ok`.
    pub fn append_user_message(&mut self, text: impl Into<String>) {
        self.appended.push(text.into());
    }

    /// Override the thinking flag for this and later iterations in the turn.
    pub fn set_thinking(&mut self, thinking: bool) {
        self.settings.push(PendingSetting::Thinking(Some(thinking)));
    }

    /// Drop the thinking override, falling back to the session's base layer.
    pub fn reset_thinking(&mut self) {
        self.settings.push(PendingSetting::Thinking(None));
    }

    /// Override the sampling temperature for this and later iterations. A
    /// non-finite value is rejected here and leaves every buffered setting and
    /// message untouched; the valid range remains the provider's concern.
    pub fn set_temperature(&mut self, temperature: f32) -> Result<(), String> {
        ensure_finite_temperature(temperature)?;
        self.settings
            .push(PendingSetting::Temperature(Some(temperature)));
        Ok(())
    }

    /// Drop the temperature override, falling back to the session's base layer.
    pub fn reset_temperature(&mut self) {
        self.settings.push(PendingSetting::Temperature(None));
    }
}

/// Adapt one SDK after-iteration hook to the kernel's `post_iteration` phase.
/// The kernel runs this boundary only after a tool batch has landed, never at
/// the would-stop final answer, after cancellation / pre-tool abort, or on a
/// provider error — so no second boundary is added here.
fn after_iteration_adapter(hook: Arc<AfterIterationHook>) -> PostIteration<'static> {
    PostIteration(Box::new(move |_spec, state| {
        let mut ctx = AfterIterationCtx {
            iteration: state.iterations,
            messages: state.messages.clone(),
            appended: Vec::new(),
            settings: Vec::new(),
        };
        let action = hook(&mut ctx)?;
        // Nothing above touched `state`: an `Err` returns with zero mutations,
        // so the kernel skips `after_turn`, `Stop`, and this phase's flush.
        for setting in ctx.settings {
            match setting {
                PendingSetting::Thinking(Some(thinking)) => state.set_thinking(thinking),
                PendingSetting::Thinking(None) => state.reset_thinking(),
                // The context already rejected non-finite values, so the
                // kernel's backstop cannot fire here.
                PendingSetting::Temperature(Some(temperature)) => {
                    let _ = state.set_temperature(temperature);
                }
                PendingSetting::Temperature(None) => state.reset_temperature(),
            }
        }
        for text in ctx.appended {
            state.stage_user_message(text);
        }
        match action {
            IterationAction::Continue => Ok(HookAction::Continue),
            IterationAction::Stop => Ok(HookAction::Abort {
                reason: "after-iteration hook stopped the turn".to_string(),
            }),
        }
    }))
}

/// Whether a run is driven by an attending user or an unattended host.
///
/// Carried on every semantic lifecycle event (ADR-0039 D1) and by the opt-in
/// approval module, which share this one type. Defined in `slimcode-app` and
/// re-exported here so both host surfaces name the same enum.
pub use slimcode_app::TurnKind;

/// The host-owned map carried verbatim on every lifecycle event.
///
/// Values are strings so the SDK stays serde-free and the FFI / GUI wire
/// encoders can forward them without a schema negotiation; a host puts an
/// owner id or an attachment descriptor here as a JSON string of its own.
pub type EventExtensions = BTreeMap<String, String>;

/// Generic metadata shared by every semantic lifecycle event.
///
/// `run_id` is generated per turn from the session id plus a monotonic counter
/// and is stable across all lifecycle events of that turn. `turn_kind` and
/// `extensions` are fixed at session creation by
/// [`AgentSessionOptions::with_turn_kind`] /
/// [`AgentSessionOptions::with_extensions`]. The same map is called
/// `extensions` on both the SDK option and the wire payload; only the type
/// name [`EventExtensions`] retains the "event" qualifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventMeta {
    /// Stable identity of the run this event belongs to.
    pub run_id: String,
    /// Whether the run is attended or unattended.
    pub turn_kind: TurnKind,
    /// Host-supplied data forwarded untouched.
    pub extensions: EventExtensions,
}

/// One event delivered to a subscriber during a turn, in subscription order.
///
/// Event order for one `prompt`: streamed `Display` items (text / reasoning /
/// tool start / tool result / per-message usage / stop) interleave with the
/// `Message` events for each message that enters history, and the last event
/// is always `TurnFinished { stop_reason }` for a `Completed` / `Cancelled`
/// turn. When turn-end auto-compaction replaced part of the history, one
/// `Compacted { before, after }` event follows that turn's `TurnFinished`
/// (spec §5 event order). Both turn-end events are emitted after the turn's
/// provider / tools / session state is put back, so a listener that reads the
/// session inside them (`messages()` / `usage()`) sees the turn's own result —
/// never the pre-turn snapshot the state was taken from.
///
/// The nine semantic lifecycle variants — [`Self::TaskStarted`],
/// [`Self::TaskCompleted`], [`Self::TaskFailed`], [`Self::PreIteration`],
/// [`Self::PostIteration`], [`Self::AssistantMessage`], [`Self::ToolCall`],
/// [`Self::ToolResult`] and [`Self::ApprovalRedeemed`] — all carry the same
/// [`EventMeta`]: a stable `run_id`, the [`TurnKind`] of the run and the host's
/// `extensions` map. The map is created once with
/// [`AgentSessionOptions::with_extensions`] and forwarded verbatim; the FFI and
/// GUI wire events keep their ABI-compatible `extensions` field name for the
/// same map (ADR-0039 D1/D2).
#[derive(Clone, Debug)]
pub enum SdkEvent {
    /// A streamed display unit (text fragment, thinking line, tool start /
    /// result, usage, stop marker).
    Display(DisplayItem),
    /// A message entered history: the user prompt and tool results carry
    /// `usage: None`; assistant replies carry the request's usage.
    Message {
        message: AgentMessage,
        usage: Option<TokenUsage>,
    },
    /// The authoritative end signal of one `prompt` — always the last event
    /// of a `Completed` / `Cancelled` turn.
    TurnFinished { stop_reason: StopReason },
    /// Turn-end auto-compaction replaced part of the history, or an explicit
    /// [`AgentSession::compact_now`] call did: `before` / `after` are the
    /// estimated history tokens before / after the replacement (ticket 06).
    /// Emitted after the `TurnFinished` of the turn that crossed the threshold,
    /// or synchronously by `compact_now`; never emitted when compaction fails.
    Compacted { before: usize, after: usize },
    /// The run began. First event of a turn, before the user prompt enters
    /// history; channel-facing status notices stay in the host.
    TaskStarted { meta: EventMeta },
    /// The run ended cleanly (`Completed` / `Cancelled` / a guardrail stop),
    /// emitted after the turn state is put back and before `TurnFinished`.
    TaskCompleted {
        meta: EventMeta,
        stop_reason: StopReason,
    },
    /// The run failed before reaching a clean stop; no `TurnFinished` follows.
    TaskFailed { meta: EventMeta, error: String },
    /// A provider request is about to start; `iteration` is 1-based.
    PreIteration { meta: EventMeta, iteration: usize },
    /// A tool batch has landed and the loop can start another iteration.
    PostIteration { meta: EventMeta, iteration: usize },
    /// An assistant message entered history (after any phase rewrite).
    AssistantMessage {
        meta: EventMeta,
        message: AgentMessage,
        usage: Option<TokenUsage>,
    },
    /// One call of a tool batch is about to dispatch.
    ToolCall {
        meta: EventMeta,
        tool_call_id: String,
        name: String,
        arguments: String,
    },
    /// One tool result is about to enter history.
    ToolResult {
        meta: EventMeta,
        tool_call_id: String,
        name: String,
        ok: bool,
        result: String,
    },
    /// The approval module redeemed an Ask at the turn-end boundary (opt-in;
    /// the code preset never mounts approval, so it never emits this).
    ApprovalRedeemed {
        meta: EventMeta,
        approval_id: String,
    },
}

/// Stop receiving events from a session. Dropping the returned value without
/// calling it keeps the listener subscribed.
pub type Unsubscribe = Box<dyn FnOnce() + Send + 'static>;

/// One subscribed listener, tagged with its subscription id (so an
/// [`Unsubscribe`] can remove exactly it). Stored behind an `Arc` so `emit`
/// can snapshot the handles under the lock and invoke each listener outside
/// it (a listener may call its own `Unsubscribe` from inside a callback —
/// the std mutex is not reentrant). `+ Send + Sync` keeps
/// `Arc<dyn Fn …>` (and therefore [`AgentSession`]) `Send + Sync`.
type Listener = (usize, Arc<dyn Fn(SdkEvent) + Send + Sync>);

/// The text [`AgentSession::clear_pending`] withdrew: the undelivered entries of
/// both queues, each in push order, so a host can refill its composer instead of
/// retyping them (ADR-0033 D5).
///
/// Text demoted from steering when a turn ended — it missed both the request
/// boundary and the would-stop boundary — is reported under `follow_up`, because
/// that is where it now waits (ADR-0033 D7). Nothing listed here was ever
/// delivered to the model, and nothing listed here will be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingMessages {
    /// Withdrawn **steering messages**, in push order.
    pub steering: Vec<String>,
    /// Withdrawn **follow-up messages**, in push order (including steering
    /// demoted at the end of an earlier turn).
    pub follow_up: Vec<String>,
}

/// Options for [`create_agent_session`]. Explicit fields override the four
/// layer config resolution (overrides > env > `config.toml` > defaults);
/// `None` fields fall through. Built with [`AgentSessionOptions::new`] plus
/// the `with_*` setters.
pub struct AgentSessionOptions {
    /// Working directory the tools and project resolution bind to. Defaults
    /// to the process's current directory.
    pub cwd: Option<PathBuf>,
    /// Persist the session as a JSONL session log. Defaults to `true`.
    pub persist: bool,
    /// Resume an existing session by its id: on creation, the session is
    /// replayed leniently from the session store (messages / title restored,
    /// usage from zero). Requires `persist: true` — loading needs the store.
    pub session_id: Option<String>,
    /// Override the provider base URL.
    pub base_url: Option<String>,
    /// Override the provider model.
    pub model: Option<String>,
    /// Override the provider API key.
    pub api_key: Option<String>,
    /// Override the explicit-cache flag.
    pub cache: Option<bool>,
    /// Pin the slimcode home directory (session store root, skills and
    /// context-file discovery, `Environment.global_home`). Defaults to
    /// `config::slimcode_home()`.
    pub home: Option<PathBuf>,
    /// The provider to drive; defaults to a `BailianProvider`.
    pub provider: Option<Box<dyn Provider + Send>>,
    /// The tools the turn may invoke; defaults to the eight tools bound to
    /// `cwd`, cancellable through the session's own token (an `abort` kills
    /// a running bash child).
    pub tools: Option<Vec<Tool>>,
    /// The skills advertised to the model; `None` discovers from the user
    /// and project scopes.
    pub skills: Option<Vec<Skill>>,
    /// Replace the base system prompt with host-owned text. Without
    /// [`Self::system_prompt_exact`], the usual Environment, project context
    /// and Skills sections are still appended.
    pub system_prompt: Option<String>,
    /// Send only [`Self::system_prompt`] (or the default base prompt when it
    /// is unset) as the system message: no Environment, project context or
    /// Skills sections. Defaults to `false`.
    pub system_prompt_exact: bool,
    /// Mount the shipped default bot preset (governance before every provider
    /// request, rollback on an interrupted turn, the default tool-result
    /// pipeline, and the context / approval / subagent / turn-context /
    /// turn-end modules configured on the preset) instead of the code preset's
    /// phase hooks. `None` keeps the code bundle; when the preset has no
    /// workspace the session cwd is pinned. Lifecycle events, steering and
    /// provider policy are layered on top either way, so a bot session emits
    /// the same event vocabulary as a code one.
    pub bot_preset: Option<BotPreset>,
    /// The turn-end component run once after a completed turn (auto-compaction)
    /// and by `compact_now`. `None` uses the code preset's default compaction
    /// ([`compaction_turn_end`]) for a code session, while a bot-preset session
    /// uses its preset's own turn-end component or none at all (never the code
    /// compaction). A host swaps in consolidation or disables the step with
    /// [`noop_turn_end`].
    pub turn_end: Option<Arc<preset::TurnEndComponent>>,
    /// Static default for the thinking flag on **loop iteration requests
    /// only**. `None` leaves today's behavior (thinking on, wire omits
    /// `enable_thinking`); turn-end compaction keeps its own fixed flag.
    /// This is creation-time session configuration: it is **not persisted**,
    /// so a host resuming a session supplies the same option again.
    pub thinking: Option<bool>,
    /// Static default sampling temperature for **loop iteration requests
    /// only**. `None` leaves the wire field omitted; turn-end compaction
    /// keeps its own fixed (unset) temperature. A non-finite value is
    /// rejected by [`create_agent_session`]. This is creation-time session
    /// configuration: it is **not persisted**, so a host resuming a session
    /// supplies the same option again.
    pub temperature: Option<f32>,
    /// Single after-iteration hook, fixed at session creation. It runs at the
    /// kernel's `post_iteration` boundary after every applied tool batch; a
    /// host needing several behaviors composes them in one closure. Creation
    /// time only: it is **not persisted**, so a resumed session supplies its
    /// hook again.
    pub after_iteration: Option<Arc<AfterIterationHook>>,
    /// Per-iteration provider policy, fixed at session creation and called
    /// before every provider request with the upcoming 1-based iteration
    /// number. A `Some` field of the returned patch is authoritative for that
    /// request; a `None` field inherits the after-iteration hook's sticky
    /// override and then the static option / base config. Creation time only:
    /// it is **not persisted**, so a resumed session supplies its policy again.
    pub provider_policy: Option<Arc<ProviderPolicy>>,
    /// Single after-turn hook, fixed at session creation. It runs once at the
    /// kernel's `after_turn` boundary on every stop path except a provider
    /// error, with a read-only final history and stop reason. Creation time
    /// only: it is **not persisted**, so a resumed session supplies it again.
    pub after_turn: Option<Arc<AfterTurnCallback>>,
    /// The loop's runtime guardrails, fixed at session creation. Defaults to
    /// an uncapped run; creation time only, never persisted, so a resumed
    /// session supplies the config again. Provider settings never belong here.
    pub run_config: RunConfig,
    /// The class of runs this session drives. Defaults to
    /// [`TurnKind::Attended`] and appears on every lifecycle event.
    pub turn_kind: TurnKind,
    /// Host data forwarded verbatim on every lifecycle event's `extensions`
    /// map. Defaults to empty; creation time only, never persisted. The same
    /// field name is used on the wire payloads for ABI readability.
    pub extensions: EventExtensions,
}

impl AgentSessionOptions {
    /// Start with a working directory (or `None` for the process's current
    /// directory); every other option defaults to the CLI startup behavior.
    pub fn new(cwd: Option<PathBuf>) -> Self {
        Self {
            cwd,
            persist: true,
            session_id: None,
            base_url: None,
            model: None,
            api_key: None,
            cache: None,
            home: None,
            provider: None,
            tools: None,
            skills: None,
            system_prompt: None,
            system_prompt_exact: false,
            bot_preset: None,
            turn_end: None,
            thinking: None,
            temperature: None,
            after_iteration: None,
            provider_policy: None,
            after_turn: None,
            run_config: RunConfig::default(),
            turn_kind: TurnKind::Attended,
            extensions: EventExtensions::new(),
        }
    }

    /// Choose persistence (defaults to `true`).
    pub fn with_persist(mut self, persist: bool) -> Self {
        self.persist = persist;
        self
    }

    /// Resume the session with the given id: [`create_agent_session`]
    /// replays the id's persisted log into the new session (messages / title
    /// restored, usage from zero) instead of starting fresh, and the session
    /// keeps appending to the same log. Loading requires the session store,
    /// so this forces `persist: true` (`with_persist(false)` errors).
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Override the provider base URL.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = Some(base_url.into());
        self
    }

    /// Override the provider model.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Override the provider API key.
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Override the explicit-cache flag.
    pub fn with_cache(mut self, cache: bool) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Pin the slimcode home directory. Without it, the process-level
    /// `SLIMCODE_HOME` (via `config::slimcode_home()`) is used.
    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Inject the provider (the test / FFI-host seam).
    pub fn with_provider(mut self, provider: Box<dyn Provider + Send>) -> Self {
        self.provider = Some(provider);
        self
    }

    /// Inject the tool set (defaults to the eight tools bound to `cwd`).
    pub fn with_tools(mut self, tools: Vec<Tool>) -> Self {
        self.tools = Some(tools);
        self
    }

    /// Inject the skill list (defaults to discovery from the user + project
    /// scopes).
    pub fn with_skills(mut self, skills: Vec<Skill>) -> Self {
        self.skills = Some(skills);
        self
    }

    /// Replace the base system prompt with host-owned text.
    pub fn with_system_prompt(mut self, system_prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(system_prompt.into());
        self
    }

    /// Suppress the SDK's Environment, project context and Skills sections so
    /// the provider receives only the configured system prompt. Callers set
    /// this together with [`Self::with_system_prompt`]; leaving that unset
    /// sends the default base prompt alone.
    pub fn with_system_exact(mut self, exact: bool) -> Self {
        self.system_prompt_exact = exact;
        self
    }

    /// Mount the shipped default bot preset instead of the code preset's
    /// phase hooks. Every other layer — lifecycle events, steering, provider
    /// policy and the host's after-turn hook — stays the same, so a bot run
    /// emits the same events and usage as a code run. A bot session's turn-end
    /// component is the preset's own or none, never the code compaction.
    pub fn with_bot_preset(mut self, preset: BotPreset) -> Self {
        self.bot_preset = Some(preset);
        self
    }

    /// Replace or disable the turn-end component. Passing
    /// [`noop_turn_end`] (as an `Arc<dyn TurnEndComponent>`) turns off
    /// auto-compaction and `compact_now` alike; a custom component runs in
    /// their place. `None` (the default) keeps the code preset's compaction
    /// for a code session and the preset's own turn-end (or none) for a bot
    /// session.
    pub fn with_turn_end(mut self, turn_end: Arc<preset::TurnEndComponent>) -> Self {
        self.turn_end = Some(turn_end);
        self
    }

    /// Static thinking default for loop iteration requests only (creation-time
    /// configuration, not persisted — re-supply on resume). Unset keeps
    /// today's behavior; compaction's own flag is unaffected.
    pub fn with_thinking(mut self, thinking: bool) -> Self {
        self.thinking = Some(thinking);
        self
    }

    /// Static sampling-temperature default for loop iteration requests only
    /// (creation-time configuration, not persisted — re-supply on resume).
    /// Unset keeps the wire field omitted; compaction keeps its unset
    /// temperature. Non-finite values make [`create_agent_session`] return
    /// `Err`; the valid range is the provider's to own, so no clamp is applied.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Register the single after-iteration hook for this session (creation-time
    /// configuration, not persisted — re-supply on resume). It sees each
    /// finished tool-call iteration's 1-based number and read-only history,
    /// may append user messages and adjust provider settings, and decides
    /// whether to continue or stop. Unset keeps the loop byte-identical.
    pub fn with_after_iteration(mut self, hook: Arc<AfterIterationHook>) -> Self {
        self.after_iteration = Some(hook);
        self
    }

    /// Register the per-iteration provider policy for this session
    /// (creation-time configuration, not persisted — re-supply on resume).
    /// The callback receives the upcoming request's 1-based iteration number
    /// — 1 for the first request of a turn, then every tool continuation and
    /// every iteration added by a follow-up — and returns a partial patch.
    /// Unset fields fall back to the hook override then the static default;
    /// a non-finite temperature fails the turn. Unset keeps the loop
    /// byte-identical.
    pub fn with_provider_policy(mut self, policy: Arc<ProviderPolicy>) -> Self {
        self.provider_policy = Some(policy);
        self
    }

    /// Register the single after-turn hook for this session (creation-time
    /// configuration, not persisted — re-supply on resume). It sees the final
    /// stop reason, iteration count and a read-only history snapshot at the
    /// kernel's run-end boundary, before `TurnFinished` and before turn-end
    /// compaction. An `Err` fails the turn. Unset keeps the loop byte-identical.
    pub fn with_after_turn(mut self, hook: Arc<AfterTurnCallback>) -> Self {
        self.after_turn = Some(hook);
        self
    }

    /// Set the loop's runtime guardrails (creation-time configuration, not
    /// persisted — re-supply on resume). Unset fields keep the uncapped code
    /// default. Provider settings stay in `ProviderConfig` (ADR-0016).
    pub fn with_run_config(mut self, run_config: RunConfig) -> Self {
        self.run_config = run_config;
        self
    }

    /// Set the class carried on every lifecycle event (defaults to
    /// [`TurnKind::Attended`]). Creation time only, never persisted.
    pub fn with_turn_kind(mut self, turn_kind: TurnKind) -> Self {
        self.turn_kind = turn_kind;
        self
    }

    /// Replace the host extension map carried on every lifecycle event.
    /// Creation time only, never persisted.
    pub fn with_extensions(mut self, extensions: EventExtensions) -> Self {
        self.extensions = extensions;
        self
    }
}

/// The per-session state behind the mutex, mirroring the TUI's take/put
/// pattern (ADR-0013 D2): `prompt` takes the provider/tools/session out for
/// the whole turn, so a concurrent `prompt` errors ("single-flight") and a
/// cross-thread `abort` never waits on this lock (the cancel token lives on
/// [`AgentSession`], outside the mutex).
struct Inner {
    session: Session,
    provider: Option<Box<dyn Provider + Send>>,
    tools: Vec<Tool>,
}

/// The error every entry point of a disposed session returns.
const DISPOSED: &str = "session is disposed";

/// A programmatic slimcode session: `prompt` one turn, `compact_now` the
/// history on demand, subscribe to events, and read the session's messages /
/// id / title / usage.
///
/// `Send + Sync`: the internals are `Arc`-shared; `prompt` and `compact_now`
/// are synchronous and share a single-flight seam (a second concurrent call
/// of either errors), events are delivered
/// synchronously on the calling thread in subscription order, and a
/// panicking listener is isolated (it is skipped; the turn and the other
/// listeners continue). A listener may call its own [`Unsubscribe`] from
/// inside a callback. `abort` / `steer` / `dispose` may be called from any
/// thread, including while a turn is running (`steer` / `follow_up` queue text
/// for that turn without waiting on the session lock).
pub struct AgentSession {
    /// Immutable session id (the shared `slimcode-<unix>-<pid>-<n>` scheme).
    id: String,
    inner: Arc<Mutex<Inner>>,
    /// The shared cancel token, deliberately outside [`Inner`] so `abort` /
    /// `dispose` cancel the in-flight turn without waiting on the session
    /// lock. `prompt` resets it at turn start (take) and hands clones into
    /// the runner / provider.
    cancel: CancelToken,
    /// The bounded **steering** queue, deliberately outside [`Inner`] so
    /// [`Self::steer`] — like `abort` — is callable from any thread without
    /// waiting on the turn's take/put lock. Cloned into the turn's `pre_chat`
    /// drain hook (next request boundary) and its `before_stop` drain hook (the
    /// would-stop boundary), so text pushed mid-turn reaches the model in the
    /// same run (ADR-0033 D3/D5/D6).
    steering: UserMessageQueue,
    /// The disposed flag, outside [`Inner`] so [`Self::steer`] /
    /// [`Self::follow_up`] can reject text on a dead handle without waiting on
    /// the turn's take/put lock. `dispose` sets it while holding that lock, so
    /// `prompt` — which checks it while holding the same lock — can never slip
    /// between the flag and the cancel that follows (ADR-0033 D5).
    disposed: AtomicBool,
    /// The bounded **follow-up** queue, beside [`Self::steering`] and for the
    /// same reason: [`Self::follow_up`] never waits on the session lock. The
    /// app layer's [`follow_up_when_stopped`] hook is appended to the turn's
    /// `before_stop` bundle *after* steering's adapter, so a boundary where both
    /// are pending delivers the steer first (ADR-0033 D4). It also receives
    /// leftover steering demoted when a turn ends (ADR-0033 D7).
    follow_up: FollowUpQueue,
    listeners: Arc<Mutex<Vec<Listener>>>,
    /// Publisher handle onto the session's bounded event bus (ticket 06): every
    /// [`Self::emit`] sends here and a dedicated dispatcher thread delivers to
    /// [`Self::listeners`]. A `SyncSender` blocks on a full buffer, which is the
    /// backpressure a sustained-slow subscriber applies; a burst is absorbed by
    /// the capacity. `Send + Sync`, so the session stays both.
    bus_tx: SyncSender<bus::BusMsg>,
    next_listener_id: AtomicUsize,
    /// Monotonic per-session run counter used to build each turn's `run_id`.
    run_seq: AtomicUsize,
    // Immutable per-session resources (never change; SessionStore methods
    // take &self), kept outside the mutex.
    config: ProviderConfig,
    /// The base config layered with the static thinking / temperature
    /// options, handed to the Engine for **loop iteration requests only**.
    /// Turn-end compaction keeps using [`Self::config`], so its fixed
    /// provider settings never inherit these static defaults. Derived once
    /// at creation from options that are not persisted — a resumed session
    /// gets the same values again from its host.
    loop_config: ProviderConfig,
    environment: Environment,
    context_files: Vec<slimcode_app::context_files::ContextFile>,
    skills: Vec<Skill>,
    /// Host-owned base system prompt, kept for the lifetime of the session.
    system_prompt: Option<String>,
    /// Whether to suppress Environment, project context and Skills sections.
    system_prompt_exact: bool,
    /// The default phase bundle to mount each turn: the bot preset when a bot
    /// host opted in, otherwise the code preset's hooks.
    bot_preset: Option<BotPreset>,
    store: Option<SessionStore>,
    cwd: PathBuf,
    /// The turn-end component (auto-compaction / `compact_now`), shared so it
    /// stays `Send + Sync`: the code preset's compaction by default for a code
    /// session, or the bot preset's component (none when unset) for a bot
    /// session; [`AgentSessionOptions::with_turn_end`] swaps it out either way.
    turn_end: Arc<preset::TurnEndComponent>,
    /// The host's after-iteration hook, fixed at creation and shared across
    /// threads (`prompt_async` moves an `Arc<Self>` to the kernel thread).
    after_iteration: Option<Arc<AfterIterationHook>>,
    /// The host's provider policy, fixed at creation for the same reason. Its
    /// patch is installed as a transient `RunState` overlay by a `pre_chat`
    /// adapter, so it is never persisted across turns or requests.
    provider_policy: Option<Arc<ProviderPolicy>>,
    /// The host's after-turn hook, fixed at creation for the same reason and
    /// adapted into the kernel's re-exported `AfterTurn` phase.
    after_turn: Option<Arc<AfterTurnCallback>>,
    /// Runtime guardrails for every turn, fixed at creation and never persisted.
    /// Substituted for the old hardcoded `RunConfig::default()` at turn assembly.
    run_config: RunConfig,
    /// Class of runs this session drives (ADR-0039 D1).
    turn_kind: TurnKind,
    /// Host data forwarded on every lifecycle event (ADR-0039 D1).
    extensions: EventExtensions,
}

/// Create an [`AgentSession`], assembling the services exactly like the CLI
/// startup path: four-layer config resolution, the slimcode home directory
/// (pinnable via [`AgentSessionOptions::with_home`]), the project home /
/// project key, and the project-scoped session store.
///
/// With [`AgentSessionOptions::with_session_id`], the session is instead
/// resumed from the store by id: the id's persisted log is replayed leniently
/// into the new session (messages / title restored, usage from zero) and the
/// session keeps appending to the same log. Resuming requires the store, so
/// `persist: false` errors.
///
/// Provider and tools are injectable (the test / FFI-host seam); the defaults
/// are a `BailianProvider` and the eight tools bound to `cwd` — cancellable
/// through the session's own token, so `abort` / `dispose` also terminate a
/// running bash child. AGENTS.md
/// context files are discovered from `cwd` (and the slimcode home for the
/// global file) and skills from the user + project scopes — both exactly like
/// the CLI — with explicit `options.skills` bypassing discovery. The default
/// code-preset phase-hook bundle is registered on the run: its `pre_tool`
/// interception serves a model `read` of a skill's own `SKILL.md` as the skill
/// activation block (ADR-0031 D5).
///
/// [`AgentSessionOptions::with_thinking`] and
/// [`AgentSessionOptions::with_temperature`] set static defaults for loop
/// iteration requests only; they are creation-time session configuration and
/// are **not persisted**. A host that resumes a session supplies the same
/// options again, just as it supplies its own system prompt. Turn-end
/// compaction keeps its own fixed provider settings. A non-finite temperature
/// is rejected here before a session is created.
pub fn create_agent_session(options: AgentSessionOptions) -> Result<AgentSession, String> {
    let cwd = options
        .cwd
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    // A bot preset without an explicit workspace pins the session cwd so
    // governance microcompact and the tool-result pipeline persist under a
    // real root instead of claiming paths that were never written.
    let bot_preset = options.bot_preset.map(|preset| {
        if preset.workspace().is_none() {
            preset.with_workspace(cwd.clone())
        } else {
            preset
        }
    });
    // A resume loads from the session store, so `persist: false` (no store)
    // is rejected up front — validated before the store is built.
    if let Some(id) = &options.session_id
        && !options.persist
    {
        return Err(format!(
            "cannot resume session {id:?}: loading requires the session store, so persist must be true"
        ));
    }
    // Four-layer config resolution with the explicit options on top
    // (overrides > env > config.toml > defaults).
    let app = app_config::load_app_config(Overrides {
        base_url: options.base_url,
        model: options.model,
        cache: options.cache,
        api_key: options.api_key,
    })?;
    // A non-finite static temperature can never become a valid JSON number
    // on the wire, so reject it before any session state is created. No range
    // clamp: the provider owns the valid range (ADR-0016).
    if let Some(temperature) = options.temperature {
        ensure_finite_temperature(temperature)?;
    }
    // Static defaults apply to loop iteration requests only. Layering them
    // onto a clone keeps the base `app.provider` intact for turn-end
    // compaction, whose provider settings stay fixed. Options are
    // creation-time only and are never persisted; a resumed session's host
    // supplies them again.
    let mut loop_config = app.provider.clone();
    if let Some(thinking) = options.thinking {
        loop_config.enable_thinking = thinking;
    }
    if let Some(temperature) = options.temperature {
        loop_config.temperature = Some(temperature);
    }
    // `with_home` pins the slimcode home (session store root, skills and
    // context-file discovery, `Environment.global_home`); without it the
    // process-level `SLIMCODE_HOME` (or the default user home) is used,
    // exactly like the CLI startup path.
    let home = match options.home {
        Some(home) => home,
        None => app_config::slimcode_home()
            .ok_or_else(|| "cannot determine home directory".to_string())?,
    };
    let user_home = std::env::var_os("HOME").map(PathBuf::from);
    let project_home = resolve_project_home(&cwd, user_home.as_deref());
    // The session store is scoped to the current project; startup empty-log
    // cleanup is best-effort and never blocks creation.
    let store = if options.persist {
        let store = SessionStore::new(
            home.join("sessions"),
            project_key(&project_home),
            project_home.clone(),
        )
        .with_max_bytes(app.sessions_max_bytes);
        let _ = store.cleanup_empty();
        Some(store)
    } else {
        None
    };
    let provider = match options.provider {
        Some(provider) => provider,
        None => Box::new(BailianProvider::new()?),
    };
    // The default tool set is cancellable and shares the session's own cancel
    // token (spec D1, ticket 01): the token is created before the tools so a
    // `bash` child can observe an `abort` / `dispose`; it is reset at prompt
    // start and set on abort / dispose, exactly like the TUI. Injected tools
    // are used as-is (the host owns their cancellation).
    let session_cancel = CancelToken::new();
    let tools = options
        .tools
        .unwrap_or_else(|| tools::build_tools_with_cancel(&cwd, &session_cancel));
    // Resource assembly mirrors the CLI startup path (spec D2): AGENTS.md
    // context files are discovered from the slimcode home (global) and the
    // working directory (project), and skills are discovered from the user
    // (`<home>/skills`) and project (`<cwd>/.slimcode/skills`) scopes. Skill
    // discovery failure must not block session creation (mirroring the CLI's
    // `unwrap_or_default`); context-file discovery is infallible. Explicit
    // `options.skills` bypasses discovery.
    let context_files = load_context_files(&home, &cwd);
    let skills = options
        .skills
        .unwrap_or_else(|| SkillStore::new(&home, &cwd).list().unwrap_or_default());
    let environment = Environment {
        os: std::env::consts::OS.to_string(),
        global_home: home.clone(),
        project_home: project_home.clone(),
    };
    let session = match &options.session_id {
        // Lenient replay (ADR-0009 D3): `SessionStore::load` skips malformed
        // or unknown records and repairs torn tails, and a compaction
        // checkpoint boundary is honored; a missing log is a loud error. The
        // restored session carries its persisted messages and title; usage is
        // never persisted, so it starts at zero (ADR-0018 D4).
        Some(id) => {
            // The persist check above guarantees the store exists; the guard
            // keeps this total if that invariant ever changes.
            let store = store.as_ref().ok_or_else(|| {
                format!("cannot resume session {id:?}: the session store is unavailable (persist disabled)")
            })?;
            store
                .load(id)
                .map_err(|e| format!("cannot resume session {id:?}: {e}"))?
                .session
        }
        None => Session {
            id: new_session_id(),
            created_at: now_rfc3339(),
            messages: Vec::new(),
            title: None,
            usage: TokenUsage::default(),
        },
    };
    // The bounded event bus (ticket 06): a `SyncSender`/`Receiver` pair over
    // `BusMsg` plus a dispatcher thread that drains it and delivers to the
    // shared subscriber list. Publishing never runs a subscriber on the turn's
    // own thread, so a slow one is absorbed by the buffer (backpressure only on
    // sustained overflow); `prompt` / `compact_now` flush before returning so
    // the host still observes a fully-delivered, ordered stream.
    let listeners: Arc<Mutex<Vec<Listener>>> = Arc::new(Mutex::new(Vec::new()));
    let (bus_tx, bus_rx) = mpsc::sync_channel(bus::EVENT_BUS_CAPACITY);
    std::thread::spawn({
        let listeners = Arc::clone(&listeners);
        move || bus::run(bus_rx, listeners)
    });
    // A bot session runs its preset's turn-end component or none at all — it
    // never falls back to the code preset's checkpoint compaction.
    let turn_end = match options.turn_end {
        Some(turn_end) => turn_end,
        None => match &bot_preset {
            Some(bot) => bot
                .turn_end()
                .unwrap_or_else(|| Arc::new(preset::noop_turn_end)),
            None => Arc::new(preset::compaction_turn_end),
        },
    };
    Ok(AgentSession {
        id: session.id.clone(),
        inner: Arc::new(Mutex::new(Inner {
            session,
            provider: Some(provider),
            tools,
        })),
        cancel: session_cancel,
        steering: UserMessageQueue::new(),
        follow_up: FollowUpQueue::new(),
        disposed: AtomicBool::new(false),
        listeners,
        bus_tx,
        next_listener_id: AtomicUsize::new(0),
        run_seq: AtomicUsize::new(0),
        config: app.provider,
        loop_config,
        environment,
        context_files,
        skills,
        system_prompt: options.system_prompt,
        system_prompt_exact: options.system_prompt_exact,
        bot_preset,
        store,
        cwd,
        turn_end,
        after_iteration: options.after_iteration,
        provider_policy: options.provider_policy,
        after_turn: options.after_turn,
        run_config: options.run_config,
        turn_kind: options.turn_kind,
        extensions: options.extensions,
    })
}

/// Internal bridge used by the SDK's lifecycle phase hooks. It carries the
/// turn's metadata and the bus publisher, so a hook can emit without holding
/// an `AgentSession` reference (phase hooks are `'static`).
#[derive(Clone)]
struct LifecycleEmitter {
    bus_tx: SyncSender<bus::BusMsg>,
    meta: Arc<EventMeta>,
    /// Tool names recorded at `pre_tool` so `after_tool` can pair a result
    /// message (which carries only the call id) with its name.
    tool_names: Arc<Mutex<BTreeMap<String, String>>>,
}

impl LifecycleEmitter {
    fn emit(&self, event: SdkEvent) {
        let _ = self.bus_tx.send(bus::BusMsg::Event(event));
    }

    fn meta(&self) -> EventMeta {
        (*self.meta).clone()
    }
}

/// What one turn produced, so `prompt` can put the taken state back even when
/// the turn failed — and, once it did, emit the turn's closing events
/// (`TurnFinished`, then `Compacted`) against the restored session.
struct TurnOutcome {
    provider: Box<dyn Provider + Send>,
    tools: Vec<Tool>,
    session: Session,
    result: Result<StopReason, String>,
    /// The turn-end auto-compaction's token change, if one ran: emitted as
    /// [`SdkEvent::Compacted`] right after this turn's `TurnFinished`.
    /// Always `None` on a failed turn (only the `Completed` arm compacts).
    compacted: Option<(usize, usize)>,
}

/// Concatenated text of the parts; Image parts contribute no text, matching
/// [`Message::text_content`]. Used only for pre-turn empty-text validation;
/// the parts themselves reach history and the provider unchanged (ADR-0035).
fn parts_text(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|part| match part {
            Part::Text { text } => text.as_str(),
            Part::Image { .. } => "",
        })
        .collect()
}

impl AgentSession {
    /// Run one whole agent turn from a list of content parts, returning the
    /// stop reason. The parts enter as one `user` message, in call order.
    ///
    /// Synchronous and single-flight: runs on the calling thread, drives the
    /// code preset hooks plus the steering adapters through the public turn
    /// seam ([`slimcode_app::engine::Engine`]) and
    /// mirrors the CLI's turn orchestration (prompt recording, title
    /// inference, best-effort persistence, closing messages on failure /
    /// cancellation). There is no role parameter and no message-list overload:
    /// multi-turn conversation stays the session's responsibility. An empty
    /// part list, or a list holding only empty text, is rejected before a turn
    /// lock is taken; a list with at least one image part is valid even when
    /// its text is empty. A concurrent `chat` / [`Self::prompt`] or
    /// [`Self::compact_now`] errors with `"a turn is already running"`.
    pub fn chat(&self, parts: Vec<Part>) -> Result<StopReason, String> {
        self.prompt_inner(parts, None)
    }

    /// Run one whole agent turn for `text`, returning the stop reason.
    ///
    /// Synchronous and single-flight: runs on the calling thread, drives the
    /// code preset hooks plus the steering adapters through the public turn
    /// seam ([`slimcode_app::engine::Engine`]) and
    /// mirrors the CLI's turn orchestration (prompt recording, title
    /// inference, best-effort persistence, closing messages on failure /
    /// cancellation). `text` is plain user input — `/` commands are a
    /// frontend concern and are not interpreted. Empty / whitespace-only
    /// prompts are rejected. A concurrent `prompt` or [`Self::compact_now`]
    /// errors with `"a turn is already running"`.
    pub fn prompt(&self, text: &str) -> Result<StopReason, String> {
        self.chat(vec![Part::Text {
            text: text.to_string(),
        }])
    }

    /// Run one turn with a system prompt that replaces the session's base for
    /// this turn only.
    ///
    /// Only exact-mode sessions accept the override: the caller takes full
    /// responsibility for the whole system message, so the SDK must not append
    /// Environment, project context or Skills to it. The override is used to
    /// build the provider request and is never written to stored session
    /// messages; the next [`Self::prompt`] goes back to the session's base.
    pub fn prompt_with_system(&self, text: &str, system: &str) -> Result<StopReason, String> {
        if !self.system_prompt_exact {
            return Err("a per-turn system override requires exact system mode".to_string());
        }
        self.prompt_inner(
            vec![Part::Text {
                text: text.to_string(),
            }],
            Some(system),
        )
    }

    fn prompt_inner(
        &self,
        parts: Vec<Part>,
        system_override: Option<&str>,
    ) -> Result<StopReason, String> {
        if parts.is_empty() {
            return Err("parts must not be empty".to_string());
        }
        let has_image = parts.iter().any(|part| matches!(part, Part::Image { .. }));
        let has_text = !parts_text(&parts).trim().is_empty();
        if !has_image && !has_text {
            return Err("prompt text must not be empty".to_string());
        }
        // Take the turn state out of the lock so the whole turn runs without
        // holding it (a concurrent `abort` must never wait here).
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        if self.disposed.load(Ordering::Acquire) {
            return Err(DISPOSED.to_string());
        }
        let Some(provider) = inner.provider.take() else {
            return Err("a turn is already running".to_string());
        };
        let tools = std::mem::take(&mut inner.tools);
        let session = inner.session.clone();
        // A fresh turn starts uncancelled. Reset while still holding the lock
        // so a concurrent `dispose` (which needs the lock to set its flag)
        // cannot have its cancel wiped by this turn's start.
        self.cancel.reset();
        let cancel = self.cancel.clone();
        drop(inner);

        // One run identity per turn, shared by every lifecycle event. A host
        // may read it from the first `TaskStarted` and correlate the rest.
        let seq = self.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let emitter = LifecycleEmitter {
            bus_tx: self.bus_tx.clone(),
            meta: Arc::new(EventMeta {
                run_id: format!("{}:{seq}", self.id),
                turn_kind: self.turn_kind,
                extensions: self.extensions.clone(),
            }),
            tool_names: Arc::new(Mutex::new(BTreeMap::new())),
        };
        emitter.emit(SdkEvent::TaskStarted {
            meta: emitter.meta(),
        });
        let outcome = self.run_turn(
            provider,
            tools,
            session,
            cancel,
            parts,
            system_override,
            &emitter,
        );
        // Guaranteed cleanup for a preset-installed TurnContext: the kernel's
        // extension guard already drops at run end (including provider
        // errors); this clears even if a host installed one around a custom
        // run path.
        slimcode_app::turn_context::clear_turn_context();
        // The turn is over on every outcome — `Completed`, `Cancelled` or a
        // provider error — so whatever steering never reached a provider request
        // is stale with respect to it (ADR-0033 D7). Push it, in order, into the
        // follow-up queue: the next turn answers it at its own would-stop
        // instead of presenting it as part of the next question.
        self.demote_leftover_steering();

        // Put everything back, whatever the outcome.
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        inner.provider = Some(outcome.provider);
        inner.tools = outcome.tools;
        inner.session = outcome.session;
        drop(inner);

        // The turn's closing events go out only once the state is back inside
        // the lock, so a listener that reads the session (`messages()` /
        // `usage()`) inside them sees the turn's own result — not the pre-turn
        // snapshot the state was taken from (the CLI's footer refresh on
        // `Compacted` depends on it). Order and the failure contract are
        // unchanged: `TurnFinished` only after a `Completed` / `Cancelled`
        // turn, and a turn-end `Compacted` right after it.
        match &outcome.result {
            Ok(stop_reason) => {
                emitter.emit(SdkEvent::TaskCompleted {
                    meta: emitter.meta(),
                    stop_reason: stop_reason.clone(),
                });
                self.emit(SdkEvent::TurnFinished {
                    stop_reason: stop_reason.clone(),
                });
                if let Some((before, after)) = outcome.compacted {
                    self.emit(SdkEvent::Compacted { before, after });
                }
            }
            Err(error) => {
                // Provider failures are routed on the SDK runtime path, not
                // only by hosts calling the pure router themselves. A bot
                // preset carries the host's effects; the code preset carries
                // none and stays fail-in-place.
                if let Some(bot) = &self.bot_preset
                    && let Some(router) = bot.failure_router()
                {
                    router.apply(&provider_error::classify_run_error(error));
                }
                emitter.emit(SdkEvent::TaskFailed {
                    meta: emitter.meta(),
                    error: error.clone(),
                });
            }
        }
        // Turn-end barrier: deliver this turn's whole stream (every event above
        // and the ones published during the loop) before returning, so a
        // subscriber reads a fully-drained, ordered sequence and — inside the
        // terminal events — the put-back session state, exactly as the old
        // synchronous `emit` gave on the calling thread.
        self.flush_events();
        outcome.result
    }

    /// The whole turn orchestration, mirroring the CLI's `TuiSession::run_turn`
    /// (context assembly → prompt recording + title inference → shared turn
    /// loop with an SDK renderer and a persisting message sink → closing
    /// messages on failure / cancellation). It does not emit the closing
    /// `TurnFinished` / `Compacted` events itself: they are the caller's, sent
    /// after this turn's state is put back so listeners read the restored
    /// session (see [`Self::prompt`]).
    #[allow(clippy::too_many_arguments)] // the lifecycle emitter joins the turn's existing inputs
    fn run_turn(
        &self,
        mut provider: Box<dyn Provider + Send>,
        tools: Vec<Tool>,
        mut session: Session,
        cancel: CancelToken,
        parts: Vec<Part>,
        system_override: Option<&str>,
        emitter: &LifecycleEmitter,
    ) -> TurnOutcome {
        // The part-based builder stages the user message verbatim; title
        // inference and compaction sizing still see only its text, since
        // Image parts contribute no text (ADR-0035 Consequences).
        let title_was_none = session.title.is_none();
        // A bot preset with configured context assembly replaces the code
        // preset's environment / context-file / skills prompt with its own
        // bootstrap / memory / runtime-context prompt for every turn (the
        // provider is called once per turn so runtime lines stay fresh).
        let bot_system = if system_override.is_none() {
            self.bot_preset
                .as_ref()
                .and_then(BotPreset::build_system_prompt)
        } else {
            None
        };
        let mut builder = ContextBuilder::new();
        if let Some(system) = system_override
            .or(bot_system.as_deref())
            .or(self.system_prompt.as_deref())
        {
            builder = builder.with_system(system.to_string());
        }
        // Exact mode sends the base prompt alone; the default path keeps the
        // CLI's Environment / project context / Skills assembly byte-for-byte.
        if !self.system_prompt_exact && bot_system.is_none() {
            builder = builder
                .with_environment(self.environment.clone())
                .with_context_files(&self.context_files)
                .with_skills(&self.skills);
        }
        let context = match builder
            .with_history(session.messages.clone())
            .with_user_parts(parts)
            .build()
        {
            Ok(context) => context,
            Err(e) => {
                return TurnOutcome {
                    provider,
                    tools,
                    session,
                    result: Err(e),
                    compacted: None,
                };
            }
        };
        // A turn adds exactly one message to history — the user prompt. The
        // system prompt is assembled per turn and never stored (ADR-0012 D3).
        let prompt_msg = context
            .messages
            .last()
            .expect("context always has a prompt message")
            .clone();
        session.messages.push(prompt_msg.clone());
        // The prompt is the first history entry of the turn, so it emits the
        // first `Message` event (usage `None`, like any non-assistant entry)
        // before any streamed display (spec §5 event order, User Story 5).
        self.emit(SdkEvent::Message {
            message: prompt_msg.clone(),
            usage: None,
        });
        self.append_best_effort(&session, &prompt_msg);
        // Title inference reads the raw history, not the assembled context: a
        // compaction checkpoint is not a prompt (ADR-0009 D1).
        if title_was_none {
            session.title = infer_title(&session.messages);
        }
        if title_was_none
            && let Some(title) = session.title.as_ref()
            && let Some(store) = &self.store
            && let Ok(path) = store.session_path(&session.id)
            && path.exists()
        {
            let _ = store.append_title(&session, title);
        }

        let cfg = self.run_config.clone();
        let mut appended = 0usize;
        // A turn that dies before producing anything must still close an
        // existing log on an assistant boundary; a turn with no log yet
        // leaves none (ADR-0009 D5).
        let log_exists = self
            .store
            .as_ref()
            .and_then(|s| s.session_path(&session.id).ok())
            .map(|path| path.exists())
            .unwrap_or(false);
        // Skill dedup history: the messages in play when the turn starts,
        // including this turn's prompt (the CLI's `history_for_skill_dedup`).
        // A frozen snapshot, handed to the default `pre_tool` interception so a
        // second activation of the same skill in one turn still reads as
        // already-loaded exactly as before the pipeline migration.
        let history_for_skill_dedup = session.messages.clone();
        // The turn bundle rides the public Engine seam (ADR-0031 D1/D5): the
        // SDK builds its turn the same way any external host would — through
        // [`slimcode_app::engine::Engine`], starting from the code default hook
        // bundle rather than a privileged internal path. The Engine borrows the
        // provider for the turn, so it lives in its own scope and hands the
        // provider back before the outcome is assembled.
        let result = {
            // The code preset plus steering's two drain adapters ride the same
            // public Engine seam: assemble the code default hooks, append the
            // `pre_chat` hook that stages the steering queue before every
            // provider request, append the `before_stop` hook that picks up a
            // steer typed during the final answer, and run the merged bundle as
            // a `Preset::Custom` — the bundle is no longer exactly the code
            // preset (ADR-0033 D6), and no privileged internals are involved.
            let mut phases = match &self.bot_preset {
                // A bot session mounts the shipped bot bundle instead of the
                // code hooks; the lifecycle / steering / policy adapters below
                // are layered on top of either bundle unchanged.
                Some(bot) => bot.phase_hooks(),
                None => preset::code_phase_hooks(&self.skills, &self.cwd, history_for_skill_dedup),
            };
            phases
                .pre_chat
                .push(drain_user_messages_pre_chat(self.steering.clone()));
            // The provider policy rides the same `pre_chat` phase, after
            // steering's drain adapter: an abort there ends the pass without
            // a pointless policy evaluation. The kernel clears its transient
            // request patch before these hooks run, so each evaluation is
            // scoped to the request that follows.
            if let Some(policy) = &self.provider_policy {
                phases
                    .pre_chat
                    .push(provider_policy_adapter(Arc::clone(policy)));
            }
            // Pre-iteration is the provider-request boundary itself. Appended
            // after steering / policy so an aborted request earns no event.
            let pre_iteration = emitter.clone();
            phases.pre_chat.push(PreChat(Box::new(move |_spec, state| {
                pre_iteration.emit(SdkEvent::PreIteration {
                    meta: pre_iteration.meta(),
                    iteration: state.iterations + 1,
                });
                Ok(HookAction::Continue)
            })));
            // Post-iteration rides the same phase the host's after-iteration
            // hook uses, but runs before it: a host stopping the loop does not
            // erase the fact that the tool batch landed.
            let post_iteration = emitter.clone();
            phases
                .post_iteration
                .push(PostIteration(Box::new(move |_spec, state| {
                    post_iteration.emit(SdkEvent::PostIteration {
                        meta: post_iteration.meta(),
                        iteration: state.iterations,
                    });
                    Ok(HookAction::Continue)
                })));
            // Pre-tool runs *before* the code preset's skill interception: the
            // kernel keeps the last hook's decision, so returning `Execute`
            // here must not override a later `Skip`. The event still describes
            // the call as emitted by the model.
            let pre_tool = emitter.clone();
            phases.pre_tool.insert(
                0,
                PreTool(Box::new(move |_spec, state, index| {
                    if let Some(call) = state
                        .messages
                        .last()
                        .and_then(|message| message.tool_calls().get(index))
                        .cloned()
                    {
                        pre_tool
                            .tool_names
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(call.id.clone(), call.name.clone());
                        pre_tool.emit(SdkEvent::ToolCall {
                            meta: pre_tool.meta(),
                            tool_call_id: call.id,
                            name: call.name,
                            arguments: call.arguments,
                        });
                    }
                    Ok(ToolHookAction::Execute)
                })),
            );
            // After-tool is the result's entry into history. The result message
            // carries only the call id, so the name comes from the pre-tool
            // map above.
            let after_tool = emitter.clone();
            phases
                .after_tool
                .push(AfterTool(Box::new(move |_spec, _state, message, ok| {
                    let tool_call_id = message.tool_call_id().unwrap_or("").to_string();
                    let name = after_tool
                        .tool_names
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&tool_call_id)
                        .unwrap_or_default();
                    after_tool.emit(SdkEvent::ToolResult {
                        meta: after_tool.meta(),
                        tool_call_id,
                        name,
                        ok,
                        result: message.text_content(),
                    });
                    Ok(())
                })));
            phases
                .before_stop
                .push(drain_user_messages_before_stop(self.steering.clone()));
            // The app layer's follow-up policy rides the same phase, *after*
            // steering's adapter: both queues pending at one stop boundary are
            // delivered there in one further request, steering first (ADR-0033
            // D4). The app owns the policy; the SDK only wires it.
            phases
                .before_stop
                .push(follow_up_when_stopped(self.follow_up.clone()));
            // The host's after-iteration hook rides the kernel's existing
            // `post_iteration` phase, after the code preset's hooks. The
            // adapter buffers everything and only mutates `RunState` on `Ok`,
            // so an error takes the provider-error path with zero changes.
            if let Some(hook) = &self.after_iteration {
                phases
                    .post_iteration
                    .push(after_iteration_adapter(Arc::clone(hook)));
            }
            // The host's after-turn hook rides the kernel's existing run-end
            // phase, after any preset hook. The adapter hands it a read-only
            // snapshot; an Err propagates before the terminal Stop event.
            if let Some(hook) = &self.after_turn {
                phases.after_turn.push(after_turn_adapter(Arc::clone(hook)));
            }
            // Drain any approval ids the opt-in approval module redeemed this
            // turn (recorded in `RunState::extensions` by its `pre_tool` hook)
            // and surface them as `ApprovalRedeemed`. This adapter is mounted
            // unconditionally but is inert for a code session and for a bot
            // session without approval — the extension is simply absent, so
            // no event is emitted and the equivalence baseline is untouched.
            let redeemed_emitter = emitter.clone();
            phases
                .after_turn
                .push(AfterTurn(Box::new(move |_spec, state, _stop| {
                    for approval_id in take_redeemed(state) {
                        redeemed_emitter.emit(SdkEvent::ApprovalRedeemed {
                            meta: redeemed_emitter.meta(),
                            approval_id,
                        });
                    }
                    Ok(())
                })));
            // The loop-only config carries the static thinking / temperature
            // defaults; turn-end compaction still uses `self.config`, so its
            // provider settings stay fixed (ticket 01).
            let mut engine = engine::Engine::new(&mut provider, &tools, &self.loop_config)
                .with_preset(Preset::Custom(phases))
                .with_run_config(cfg);
            engine.run_turn(
                context,
                &cancel,
                &mut SdkRenderer { session: self },
                &mut |msg: &AgentMessage, usage: Option<&TokenUsage>| {
                    // The message entered history: mirror it into the session and
                    // append it to the log. Persistence is best-effort — a
                    // storage hiccup must not abort the turn.
                    session.messages.push(msg.clone());
                    appended += 1;
                    // The request's usage (None on tool results) accumulates into
                    // the session (ADR-0018 D4).
                    if let Some(u) = usage {
                        session.usage = session.usage.saturating_add(u);
                    }
                    if msg.role() == &Role::Assistant {
                        emitter.emit(SdkEvent::AssistantMessage {
                            meta: emitter.meta(),
                            message: msg.clone(),
                            usage: usage.copied(),
                        });
                    }
                    self.emit(SdkEvent::Message {
                        message: msg.clone(),
                        usage: usage.copied(),
                    });
                    self.append_best_effort(&session, msg);
                    Ok(())
                },
            )
        };
        let stop_reason = match result {
            Ok((_, reason)) => reason,
            Err(e) => {
                // A failed turn still leaves the session persisted with its
                // prior messages intact; the failure closes the log on an
                // assistant boundary (or leaves no file at all if the turn was
                // the session's first and produced nothing, ADR-0009 D5).
                if appended > 0 || log_exists {
                    self.close_turn(&mut session, MessageStopReason::Error, Some(e.clone()));
                }
                return TurnOutcome {
                    provider,
                    tools,
                    session,
                    result: Err(e),
                    compacted: None,
                };
            }
        };
        // Turn-end auto-compaction, captured so the caller can deliver the
        // `Compacted` event after `TurnFinished` and after the taken session
        // state is restored (spec §5 event order). Only a completed turn can
        // reach it: the trigger sits inside the `Completed` arm, so cancelled
        // and failed turns never compact.
        let mut compacted: Option<(usize, usize)> = None;
        match &stop_reason {
            StopReason::Completed => {
                // Auto-compaction (ticket 06): a completed turn whose history
                // crossed the threshold replaces the old span with a summary
                // checkpoint; a failure keeps the full history silently.
                compacted = self
                    .apply_turn_end(&mut provider, &mut session, &cancel, false)
                    .unwrap_or_default();
            }
            // An interrupted turn adopts its partial history and closes the log
            // on an assistant boundary (never compacts). The guardrail stops
            // (ticket 08) join this arm for completeness: the code preset leaves
            // `max_iterations` / `timeout` unset, so only `Cancelled` arises on
            // this path (the equivalence gate).
            StopReason::Cancelled | StopReason::MaxIterations | StopReason::Timeout => {
                // Esc: the partial turn is adopted; the log is closed on an
                // assistant boundary so it never ends on a dangling tool batch
                // (ADR-0009 D3). A first turn that produced nothing has no log
                // to close and adds no closing message (ADR-0009 D5).
                if appended > 0 || log_exists {
                    self.close_turn(&mut session, MessageStopReason::Aborted, None);
                }
            }
        }
        TurnOutcome {
            provider,
            tools,
            session,
            result: Ok(stop_reason),
            compacted,
        }
    }

    /// Run the session's turn-end component over the finished history. This is
    /// the seam ADR-0031 lifts auto-compaction and `compact_now` onto: the
    /// component (default [`compaction_turn_end`], replaceable or disable-able
    /// via [`AgentSessionOptions::with_turn_end`]) does the work, and this
    /// method only assembles its [`TurnEndCtx`] — binding
    /// `persist` to the session's own best-effort log append.
    ///
    /// `force` is `false` on the auto path (threshold-gated) and `true` for
    /// `compact_now`. Returns the component's token change (`Ok(Some(..))`),
    /// `Ok(None)` when it ran but changed nothing, or `Err` on failure (auto
    /// swallows it, `compact_now` propagates it).
    fn apply_turn_end(
        &self,
        provider: &mut Box<dyn Provider + Send>,
        session: &mut Session,
        cancel: &CancelToken,
        force: bool,
    ) -> Result<Option<(usize, usize)>, String> {
        let mut persist = |session: &Session, message: &AgentMessage| {
            self.append_best_effort(session, message);
        };
        let mut ctx = preset::TurnEndCtx {
            provider,
            config: &self.config,
            cancel,
            session,
            force,
            persist: &mut persist,
        };
        (self.turn_end)(&mut ctx)
    }

    /// Force an on-demand compaction of the session's history, ignoring the
    /// auto-compaction threshold (`/compact` semantics). Single-flight with
    /// [`Self::prompt`] (take/put): a turn currently running rejects the call
    /// with `"a turn is already running"`, and a disposed session errors.
    ///
    /// On success the history is replaced by a `CompactSummary` checkpoint
    /// (persisted best-effort, ADR-0020 D2), the summary request's token cost
    /// folds into [`Self::usage`] (ADR-0018 D4), a synchronous
    /// [`SdkEvent::Compacted { before, after }`](SdkEvent::Compacted) is
    /// emitted, and `Ok((before, after))` reports the token change. A failure
    /// returns the provider error detail (or a clear "nothing to compact"
    /// error) with the history untouched and no event emitted.
    pub fn compact_now(&self) -> Result<(usize, usize), String> {
        // Take the turn state out of the lock so compaction runs without
        // holding it (the same take/put seam as `prompt`). The provider slot
        // is the single-flight marker: a running turn holds it, so a
        // concurrent `compact_now` errors and vice versa.
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        if self.disposed.load(Ordering::Acquire) {
            return Err(DISPOSED.to_string());
        }
        let Some(mut provider) = inner.provider.take() else {
            return Err("a turn is already running".to_string());
        };
        let mut session = inner.session.clone();
        // A fresh compaction starts uncancelled. Reset while still holding the
        // lock so a concurrent `dispose` (which needs the lock to set its flag)
        // cannot have its cancel wiped by this call's start.
        self.cancel.reset();
        let cancel = self.cancel.clone();
        drop(inner);

        let outcome = self.apply_turn_end(&mut provider, &mut session, &cancel, true);

        // Put everything back, whatever the outcome (a failure leaves the
        // history and this turn's result untouched).
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "session lock poisoned".to_string())?;
        inner.provider = Some(provider);
        inner.session = session;
        drop(inner);

        match outcome {
            Ok(Some((before, after))) => {
                self.emit(SdkEvent::Compacted { before, after });
                // Same turn-end barrier as `prompt`: the `Compacted` event has
                // reached every subscriber (the FFI queue holds it) by the time
                // this returns.
                self.flush_events();
                Ok((before, after))
            }
            // The default compaction component always changes something on a
            // forced call (or errors), so this only happens when a host swapped
            // in a component that no-ops (e.g. `preset::noop_turn_end`): report
            // the absence of change rather than emitting a hollow `Compacted`.
            Ok(None) => Err("turn-end component made no change".to_string()),
            Err(e) => Err(e),
        }
    }

    /// Request cancellation of the running turn from any thread.
    ///
    /// Cancellation only sets the shared [`CancelToken`], so it never waits
    /// on the session lock and returns immediately even while a turn is
    /// running with the turn state taken out (the take/put seam, ADR-0013
    /// D2). The running `prompt` ends at the next runner boundary (or the
    /// next interruptible provider read) with `StopReason::Cancelled`, and a
    /// later `prompt` starts from a fresh, uncancelled token. Calling `abort`
    /// with no turn running leaves the next turn uncancelled.
    pub fn abort(&self) {
        self.cancel.cancel();
    }

    /// Queue a **steering message**: text for the running turn, delivered as an
    /// ordinary user message before the model's next request (ADR-0033 D3).
    ///
    /// Like [`Self::abort`], this only touches a shared handle outside
    /// [`Inner`], so it may be called from any thread while a turn is running
    /// without waiting on the session lock. The current provider call is
    /// unaffected; the text enters history at the next `pre_chat` boundary, or
    /// at the would-stop boundary if the agent was already finishing, and is
    /// announced through the message sink like any other entry. Queued before a
    /// turn starts, it follows the prompt in that turn's first request.
    ///
    /// Returns an error when the bounded queue is full — naming its capacity —
    /// so no message is ever dropped silently — and the disposed error once the
    /// session is disposed, so a dead handle cannot swallow text either.
    pub fn steer(&self, text: impl Into<String>) -> Result<(), String> {
        self.enqueue(&self.steering, text)
    }

    /// Queue a **follow-up message**: text for the running turn that the agent
    /// should answer *after* it finishes what it is doing (ADR-0033 D3/D4).
    ///
    /// Like [`Self::steer`], this only touches a shared handle outside
    /// [`Inner`], so it is callable from any thread while a turn runs without
    /// waiting on the session lock, and it never interrupts the request in
    /// flight. The app layer's `before_stop` hook stages it at the boundary
    /// where the model would otherwise stop, so the same run takes exactly one
    /// more iteration — no new prompt and no second turn boundary. Queued before
    /// the prompt, it is answered after that turn's first answer.
    ///
    /// Returns an error when the bounded queue is full — naming its capacity —
    /// so no message is ever dropped silently — and the disposed error once the
    /// session is disposed, so a dead handle cannot swallow text either.
    pub fn follow_up(&self, text: impl Into<String>) -> Result<(), String> {
        self.enqueue(&self.follow_up, text)
    }

    /// Push one pending entry unless the session is disposed.
    ///
    /// The flag is re-checked after the push: a `dispose` that raced this call
    /// has already drained both queues, so an entry accepted in that window is
    /// withdrawn again and reported as the disposed error instead of being
    /// retained by a dead handle. A double drain cannot lose anything a caller
    /// still owns — the caller of the failed push keeps its own text.
    fn enqueue(&self, queue: &UserMessageQueue, text: impl Into<String>) -> Result<(), String> {
        if self.disposed.load(Ordering::Acquire) {
            return Err(DISPOSED.to_string());
        }
        queue.push(text)?;
        if self.disposed.load(Ordering::Acquire) {
            queue.drain();
            return Err(DISPOSED.to_string());
        }
        Ok(())
    }

    /// Withdraw every undelivered message and hand the text back (ADR-0033 D5).
    ///
    /// Drains both queues — steering and follow-up — in one shot and returns
    /// each queue's entries in push order. Like [`Self::steer`] /
    /// [`Self::follow_up`] it takes no session lock, so a host may withdraw
    /// while a turn runs: the provider request already in flight and the
    /// messages already delivered are untouched, and only text that had not
    /// reached a provider request yet is returned. Nothing withdrawn is ever
    /// delivered; an empty pair returns empty vectors.
    ///
    /// Steering demoted at the end of an earlier turn is reported under
    /// [`PendingMessages::follow_up`], since that is where it waits (ADR-0033
    /// D7).
    pub fn clear_pending(&self) -> PendingMessages {
        PendingMessages {
            steering: self.steering.drain(),
            follow_up: self.follow_up.drain(),
        }
    }

    /// Dispose the session: reject every later `prompt`, `steer` and
    /// `follow_up`, clear both pending queues, cancel an in-flight turn, and
    /// drop all subscribers (ADR-0033 D5).
    ///
    /// Sets the disposed flag first, while holding the session lock, so a
    /// `prompt` that is taking the turn state either sees the flag and errors or
    /// already holds the lock and gets cancelled by the token below — never both
    /// missed. Then clears both queues — disposal is the one exit that drops
    /// pending text rather than handing it back — and runs the existing
    /// teardown: drops every listener so a released turn can no longer race an
    /// event into a listener that dispose is meant to drop, and cancels the
    /// shared token so an in-flight turn ends `Cancelled` at its next boundary.
    /// Idempotent and callable from any thread.
    pub fn dispose(&self) {
        {
            let _inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.disposed.store(true, Ordering::Release);
        }
        // Both queues go first: the flag above already rejects new text, so
        // nothing can be queued behind these drains, and no drain thread owns
        // what they release.
        self.steering.drain();
        self.follow_up.drain();
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.cancel.cancel();
        // Stop the dispatcher. Clearing the subscribers above already silences
        // every later delivery; this additionally retires the thread so a
        // disposed-but-not-yet-dropped session (the FFI keeps its handle) does
        // not park forever on an empty bus. A turn still in flight finds the bus
        // gone: its later publishes fail (dropped) and its flush is a no-op, so
        // it unwinds cleanly rather than blocking.
        let _ = self.bus_tx.send(bus::BusMsg::Shutdown);
    }

    /// Demote steering that never reached a provider request into the
    /// follow-up queue (ADR-0033 D7). Called once per finished turn, on every
    /// outcome.
    ///
    /// A steer that missed both the request boundary and `before_stop` is stale
    /// with respect to the turn it was aimed at: keeping it as steering would
    /// deliver it *in front of* the next prompt's first request, presenting it as
    /// part of a question it never addressed. Degrading it to a follow-up means
    /// the next turn answers it after its own answer. Entries append behind
    /// whatever is already queued; what does not fit the follow-up queue's bound
    /// stays in the steering queue (delivered at the next `pre_chat`), so nothing
    /// is ever dropped. A `steer` issued with no turn running is untouched — no
    /// just-ended turn exists for it to be stale against.
    fn demote_leftover_steering(&self) {
        self.steering.move_front_into(&self.follow_up);
    }

    /// Persist one message, swallowing failures (best-effort, ADR-0009 D6).
    fn append_best_effort(&self, session: &Session, message: &AgentMessage) {
        if let Some(store) = &self.store {
            let _ = store.append(session, message);
        }
    }

    /// Close the session log after a failed/cancelled turn: an assistant
    /// message with a short, non-empty text enters memory and is appended, so
    /// the live session adopts the partial turn and the log ends on an
    /// assistant boundary (ADR-0009 D3). The turn's reason rides the record
    /// envelope (ADR-0012 D4), never the message payload.
    ///
    /// The caller only reaches this on a turn that produced a message or a
    /// log that already exists (ADR-0009 D5): a first turn that produced
    /// nothing must not create a log just to hold the closing message, exactly
    /// like the CLI's `TuiSession::close_turn`.
    fn close_turn(&self, session: &mut Session, reason: MessageStopReason, error: Option<String>) {
        let text = match &error {
            Some(e) => format!("The turn ended with an error: {e}"),
            None => "The turn was cancelled.".to_string(),
        };
        let message = AgentMessage::text(Role::Assistant, text);
        session.messages.push(message.clone());
        if let Some(store) = &self.store {
            let _ = store.append_closing(session, &message, &reason, error.as_deref());
        }
    }

    /// Publish one event onto the session's bounded bus (ticket 06). Delivery
    /// itself happens on the dispatcher thread, in subscription order, with each
    /// listener isolated by `catch_unwind` (see [`bus::run`]) — this call only
    /// hands the event over. A `SyncSender::send` blocks while the buffer is
    /// full, which is the backpressure a sustained-slow subscriber applies (a
    /// burst stays absorbed by the capacity); a send failure means the bus is
    /// gone (disposed / dropped), i.e. the silenced-subscriber case, never an
    /// error to surface to the turn.
    fn emit(&self, event: SdkEvent) {
        let _ = self.bus_tx.send(bus::BusMsg::Event(event));
    }

    /// Block until the dispatcher has delivered every event published so far on
    /// this thread. The turn-end barrier that keeps `prompt` / `compact_now`
    /// synchronous from the host's point of view even though delivery runs on
    /// the dispatcher thread: when the call returns, its whole ordered event
    /// stream has gone out (the FFI queue is populated, the equivalence baseline
    /// is complete). A dead bus (disposed / dropped) returns immediately.
    fn flush_events(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.bus_tx.send(bus::BusMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    /// Subscribe to this session's events. The listener is called on the bus's
    /// dispatcher thread, in subscription order, for every event of each
    /// subsequent `prompt` (delivered before the call returns, thanks to its
    /// turn-end flush). The returned [`Unsubscribe`]
    /// removes it when called (a listener may call it from inside its own
    /// callback: the current event has already been delivered, later ones
    /// stop). `+ Sync` is required so the listener can be shared across the
    /// `Arc`-backed snapshot the dispatcher delivers each event through.
    pub fn subscribe(&self, listener: impl Fn(SdkEvent) + Send + Sync + 'static) -> Unsubscribe {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        let listener: Arc<dyn Fn(SdkEvent) + Send + Sync + 'static> = Arc::new(listener);
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            let mut list = listeners.lock().unwrap_or_else(|e| e.into_inner());
            list.retain(|(existing, _)| *existing != id);
        })
    }

    /// The session's message history so far (a snapshot copy).
    pub fn messages(&self) -> Vec<AgentMessage> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .messages
            .clone()
    }

    /// The session id (`slimcode-<unix>-<pid>-<n>`).
    pub fn session_id(&self) -> &str {
        &self.id
    }

    /// The inferred session title, if the first prompt has produced one.
    pub fn title(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .title
            .clone()
    }

    /// The token usage accumulated across all turns of this session
    /// (in-memory only, ADR-0018 D4).
    pub fn usage(&self) -> TokenUsage {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session
            .usage
    }
}

impl Drop for AgentSession {
    /// Retire the dispatcher thread when the session goes away: a best-effort
    /// [`bus::BusMsg::Shutdown`] so it does not block forever on an empty bus.
    /// Pending events need not drain — the owner is dropping the session; and a
    /// not-yet-started `Shutdown` behind live subscribers is harmless.
    fn drop(&mut self) {
        let _ = self.bus_tx.send(bus::BusMsg::Shutdown);
    }
}

/// The SDK's renderer: forwards every [`DisplayItem`] to subscribers as
/// [`SdkEvent::Display`] and never fails (a display hiccup must not abort a
/// turn; the runner's renderer-error path stays unused).
struct SdkRenderer<'a> {
    session: &'a AgentSession,
}

impl Renderer for SdkRenderer<'_> {
    fn render(&mut self, item: &DisplayItem) -> Result<(), String> {
        self.session.emit(SdkEvent::Display(item.clone()));
        Ok(())
    }
}
