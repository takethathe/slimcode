//! Built-in default hooks for the **code-type preset** (ADR-0031 D5, engine
//! ticket 03).
//!
//! The product behaviors slimcode ships with — context assembly, JSONL
//! persistence, title inference, turn-end compaction, the skill-read
//! interception — used to be welded inline into `AgentSession::prompt`. ADR-0031
//! demotes them to *default hooks a host can replace or disable* that enjoy no
//! privileged internals: a host's custom hook and slimcode's default are the
//! same kind of thing.
//!
//! This module holds the pieces that express naturally as **eight-phase
//! [`PhaseHooks`]**. Today that is the skill-read interception, which rides the
//! `pre_tool` phase (ADR-0031 D2: "the skill-read interception moves onto
//! `pre_tool`'s `Skip`"). The remaining code behaviors stay wired at the SDK's
//! turn seam — context assembly is the input the loop runs over, persistence is
//! driven by the message-event sink (the only boundary that keeps the emitted
//! event order stable, and thus the equivalence gate), and compaction / closing
//! run after the loop. [`code_phase_hooks`] is the bundle [`AgentSession`]
//! registers, so swapping in an empty bundle disables the interception without
//! touching the kernel.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use slimcode_core::agent::{
    AbortReason, AfterTurn, CancelToken, PhaseHooks, PreTool, Provider, ProviderConfig, RunSpec,
    RunState, StopReason, ToolHookAction,
};

use crate::agent_definition::AgentRegistry;
use crate::approval::{ApprovalAskAbort, ApprovalRuntime, approval_phase_hooks};
use crate::bot_context::BotContextInput;
use crate::governance::{GovernancePersist, PressureAnchor, governance_pre_chat};
use crate::provider_error::ProviderFailureRouter;
use crate::subagent::subagent_phase_hooks;
use crate::tool_result::{TOOL_RESULTS_DIR, ToolResultPipeline, persist_tool_result_file};
use crate::turn_context::{TurnContext, turn_context_phase_hooks};

use crate::AgentMessage;
use crate::Session;
use crate::compaction;
use crate::context::skill_loaded_in;
use crate::skills::{Skill, skill_for_read_args, skill_prompt};

/// The `pre_tool` phase hook that intercepts a model `read` of a skill's own
/// `SKILL.md` and serves it as the skill activation block instead of the raw
/// file (ticket 05's discovery, now a default phase hook).
///
/// It decides per call (called once per `tool_call` in model order, the whole
/// batch before anything dispatches): a `read` whose `path` argument matches an
/// installed skill's `SKILL.md` returns [`ToolHookAction::Skip`] carrying the
/// activation text (so the tool never runs yet still yields a paired tool
/// result); anything else returns [`ToolHookAction::Execute`].
///
/// `history` is the message list in play **at the turn's start** (the CLI's
/// `history_for_skill_dedup`), used for the already-loaded dedup. It is a
/// frozen snapshot rather than the live [`RunState::messages`] so a second read
/// of the same skill within one turn still reports `already_loaded` exactly as
/// the pre-pipeline `before_tool` did — the equivalence gate.
pub fn skill_read_intercept(
    skills: Vec<Skill>,
    cwd: PathBuf,
    history: Vec<AgentMessage>,
) -> PreTool<'static> {
    PreTool(Box::new(
        move |_spec: &RunSpec, state: &mut RunState, index: usize| {
            // The batch's assistant message is the last history entry at
            // `pre_tool` time (no results pushed yet). Clone its calls so the
            // read does not hold a borrow of `state` while deciding.
            let calls = state
                .messages
                .last()
                .map(|m| m.tool_calls().to_vec())
                .unwrap_or_default();
            let Some(call) = calls.get(index) else {
                return Ok(ToolHookAction::Execute);
            };
            if call.name != "read" {
                return Ok(ToolHookAction::Execute);
            }
            let Some(skill) = skill_for_read_args(&skills, cwd.as_path(), &call.arguments) else {
                return Ok(ToolHookAction::Execute);
            };
            let already_loaded = skill_loaded_in(&history, skill);
            Ok(ToolHookAction::Skip {
                result: Ok(skill_prompt(skill, None, already_loaded)),
            })
        },
    ))
}

/// The code preset's default [`PhaseHooks`] bundle (ADR-0031 D5): today only
/// the `pre_tool` skill-read interception. A host that wants different behavior
/// passes its own bundle (or an empty one, `PhaseHooks::default()`, to disable
/// it) instead. Inert with an empty skill list, exactly as the old inline
/// `before_tool` was.
pub fn code_phase_hooks(
    skills: &[Skill],
    cwd: &Path,
    history: Vec<AgentMessage>,
) -> PhaseHooks<'static> {
    let skills = skills.to_vec();
    let cwd = cwd.to_path_buf();
    PhaseHooks {
        pre_tool: vec![skill_read_intercept(skills, cwd, history)],
        ..PhaseHooks::default()
    }
}

/// The `after_turn` rollback hook a bot-type preset registers (ADR-0031 D5,
/// engine ticket 08): when a turn is interrupted — the caller cancelled
/// ([`StopReason::Cancelled`]), a loop guardrail fired ([`StopReason::MaxIterations`]
/// / [`StopReason::Timeout`]), or a phase aborted (an [`AbortReason`] stashed in
/// [`RunState::extensions`], except a deliberate approval Ask, which keeps its
/// staged pending round) — the history is truncated back to the run's
/// [`RunState::initial_message_count`] cursor, so a half-applied turn leaves the
/// session exactly where it started. A clean [`StopReason::Completed`] keeps the
/// full history.
///
/// The kernel never rolls back on its own (see [`RunState::initial_message_count`]),
/// so a preset that does not register this hook (the code preset) is unaffected
/// — the equivalence gate.
pub fn rollback_after_turn() -> AfterTurn<'static> {
    AfterTurn(Box::new(
        |_spec: &RunSpec, state: &mut RunState, stop: &StopReason| {
            let interrupted = matches!(
                stop,
                StopReason::Cancelled | StopReason::MaxIterations | StopReason::Timeout
            ) || (state.extensions.get::<AbortReason>().is_some()
                && state.extensions.get::<ApprovalAskAbort>().is_none());
            if interrupted {
                state.messages.truncate(state.initial_message_count);
            }
            Ok(())
        },
    ))
}

/// The **bot-type** default [`PhaseHooks`] bundle (ADR-0031 D5, engine ticket
/// 08): the governance `pre_chat` hook and the rollback-on-interrupt
/// `after_turn` hook. A host picks it through
/// `Engine::with_preset(Preset::Custom(bot_phase_hooks()))` or the richer
/// [`BotPreset`] / [`Preset::Bot`](crate::Preset::Bot) seam; the loop guardrails
/// that pair with rollback live on [`RunConfig`] (`max_iterations` /
/// `timeout`), which a bot run sets while the code run leaves unset.
///
/// An empty bundle (or the code preset's [`code_phase_hooks`]) never governs
/// or truncates history, so the code path is byte-identical to before these
/// hooks existed.
pub fn bot_phase_hooks() -> PhaseHooks<'static> {
    BotPreset::default().phase_hooks()
}

/// The **shipped default bot preset**: the hook-bundle skeleton every bot-type
/// host starts from, with each default replaceable or disable-able.
///
/// It owns the components the loop expresses as phase hooks — `governance`
/// before every provider request, rollback at run end, the tool-result
/// pipeline (`after_tool`), and the configured context / approval / subagent /
/// turn-context modules — plus the [`PressureAnchor`] their limits derive
/// from, and an optional turn-end component (`with_turn_end`). Host-owned
/// inputs (bootstrap text, memory documents, runtime context lines, the risk
/// table, the agent registry, the workspace) enter through the typed builders;
/// every default can still be disabled or extended with `with_extra_hooks`.
#[derive(Clone)]
pub struct BotPreset {
    anchor: PressureAnchor,
    governance: bool,
    rollback: bool,
    tool_pipeline: bool,
    workspace: Option<PathBuf>,
    context: Option<Arc<dyn Fn() -> BotContextInput + Send + Sync>>,
    approval: Option<ApprovalRuntime>,
    subagent: Option<AgentRegistry>,
    turn_context: Option<Arc<TurnContext>>,
    turn_end: Option<Arc<TurnEndComponent>>,
    extra: Vec<Arc<dyn Fn() -> PhaseHooks<'static> + Send + Sync>>,
    failure_router: Option<Arc<ProviderFailureRouter>>,
}

impl Default for BotPreset {
    fn default() -> Self {
        Self::new(32_000)
    }
}

impl BotPreset {
    /// A bot preset anchored at `window_tokens` with governance and rollback
    /// enabled. 32k is slimbot's default window anchor.
    pub fn new(window_tokens: usize) -> Self {
        Self {
            anchor: PressureAnchor::new(window_tokens),
            governance: true,
            rollback: true,
            tool_pipeline: true,
            workspace: None,
            context: None,
            approval: None,
            subagent: None,
            turn_context: None,
            turn_end: None,
            extra: Vec::new(),
            failure_router: None,
        }
    }

    /// Replace the window anchor all governance limits derive from.
    pub fn with_anchor(mut self, anchor: PressureAnchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// Pin the workspace: governance microcompact persists stale tool results
    /// under `<workspace>/tool-results/<call_id>.txt` and the tool-result
    /// pipeline persists oversized results there. Without a workspace the
    /// preset never writes files and leaves stale results untouched.
    pub fn with_workspace(mut self, workspace: impl Into<PathBuf>) -> Self {
        self.workspace = Some(workspace.into());
        self
    }

    /// The pinned workspace, if any.
    pub fn workspace(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    /// Mount host-supplied context assembly: the SDK builds the turn's system
    /// prompt from this [`BotContextInput`] (bootstrap templates, memory
    /// documents, last summary, runtime context) instead of the code preset's
    /// environment / context-file / skills assembly.
    pub fn with_context(mut self, input: BotContextInput) -> Self {
        self.context = Some(Arc::new(move || input.clone()));
        self
    }

    /// Mount a per-turn context provider: called once per turn so the host can
    /// compute fresh runtime context (time, channel, chat origin) each time.
    pub fn with_context_provider<F>(mut self, provider: F) -> Self
    where
        F: Fn() -> BotContextInput + Send + Sync + 'static,
    {
        self.context = Some(Arc::new(provider));
        self
    }

    /// The assembled system prompt for one turn when context assembly is
    /// configured; `None` leaves the SDK's default assembly in charge.
    pub fn build_system_prompt(&self) -> Option<String> {
        self.context
            .as_ref()
            .map(|provider| provider().system_prompt())
    }

    /// Mount the opt-in approval module's hooks.
    pub fn with_approval(mut self, runtime: ApprovalRuntime) -> Self {
        self.approval = Some(runtime);
        self
    }

    /// Mount the subagent agent-list hook for this registry.
    pub fn with_subagent(mut self, registry: AgentRegistry) -> Self {
        self.subagent = Some(registry);
        self
    }

    /// Install a per-turn `TurnContext` for the whole run (installed on
    /// `pre_turn`, cleared when the run ends on every exit path).
    pub fn with_turn_context(mut self, ctx: TurnContext) -> Self {
        self.turn_context = Some(Arc::new(ctx));
        self
    }

    /// Set the turn-end component the SDK session runs after a completed turn
    /// instead of the code preset's checkpoint compaction. A bot session with
    /// no turn-end component runs none (never the code compaction).
    pub fn with_turn_end(mut self, turn_end: Arc<TurnEndComponent>) -> Self {
        self.turn_end = Some(turn_end);
        self
    }

    /// The mounted turn-end component, if any.
    pub fn turn_end(&self) -> Option<Arc<TurnEndComponent>> {
        self.turn_end.clone()
    }

    /// Disable governance: no repair/trim hook is mounted before requests.
    pub fn without_governance(mut self) -> Self {
        self.governance = false;
        self
    }

    /// Disable rollback: an interrupted turn keeps its partial history.
    pub fn without_rollback(mut self) -> Self {
        self.rollback = false;
        self
    }

    /// Disable the default tool-result pipeline (`after_tool` hook).
    pub fn without_tool_result_pipeline(mut self) -> Self {
        self.tool_pipeline = false;
        self
    }

    /// Append a host-supplied hook bundle. Called once per turn so the factory
    /// can build fresh closures; this is the seam additional modules use to
    /// mount their own phases without touching this default bundle. Repeated
    /// calls compose in call order instead of replacing the earlier bundle.
    pub fn with_extra_hooks<F>(mut self, factory: F) -> Self
    where
        F: Fn() -> PhaseHooks<'static> + Send + Sync + 'static,
    {
        self.extra.push(Arc::new(factory));
        self
    }

    /// Mount the host's provider failure router on this preset. The SDK
    /// runtime classifies a failed turn and applies this router after the
    /// session state is restored, so auth/quota alerts and context-length
    /// pressure relief are reached on the normal `prompt` path.
    pub fn with_failure_router(mut self, router: ProviderFailureRouter) -> Self {
        self.failure_router = Some(Arc::new(router));
        self
    }

    /// The mounted failure router, if any.
    pub fn failure_router(&self) -> Option<&ProviderFailureRouter> {
        self.failure_router.as_deref()
    }

    /// The anchor governing this preset's limits.
    pub fn anchor(&self) -> PressureAnchor {
        self.anchor
    }

    /// Whether the governance hook is mounted.
    pub fn governance_enabled(&self) -> bool {
        self.governance
    }

    /// Whether the rollback hook is mounted.
    pub fn rollback_enabled(&self) -> bool {
        self.rollback
    }

    /// Assemble the eight-phase bundle for one turn.
    pub fn phase_hooks(&self) -> PhaseHooks<'static> {
        let mut hooks = PhaseHooks::default();
        if self.governance {
            hooks
                .pre_chat
                .push(governance_pre_chat(self.anchor, self.governance_persist()));
        }
        if let Some(approval) = &self.approval {
            extend_hooks(&mut hooks, approval_phase_hooks(approval.clone()));
        }
        if let Some(registry) = &self.subagent {
            extend_hooks(&mut hooks, subagent_phase_hooks(registry.clone()));
        }
        if let Some(ctx) = &self.turn_context {
            extend_hooks(&mut hooks, turn_context_phase_hooks(Arc::clone(ctx)));
        }
        if self.tool_pipeline {
            let pipeline = match &self.workspace {
                Some(workspace) => ToolResultPipeline::new(workspace, &self.anchor),
                None => ToolResultPipeline::new("", &self.anchor).without_persist(),
            };
            extend_hooks(&mut hooks, pipeline.phase_hooks());
        }
        if self.rollback {
            hooks.after_turn.push(rollback_after_turn());
        }
        // Every extra bundle is appended in the order it was mounted, in the
        // same phase order as any built-in hook, never as privileged
        // internals. A later module cannot silently evict an earlier one.
        for extra in &self.extra {
            extend_hooks(&mut hooks, extra());
        }
        hooks
    }

    /// Governance microcompact persistence: write the full stale result under
    /// `tool-results/<call_id>.txt` when a workspace is pinned, otherwise leave
    /// the result in place (never claim a path that was not written).
    fn governance_persist(&self) -> GovernancePersist {
        match self.workspace.clone() {
            Some(workspace) => Arc::new(move |call_id: &str, content: &str| {
                if call_id.is_empty() {
                    return None;
                }
                persist_tool_result_file(&workspace, call_id, content).ok()?;
                Some(format!("{TOOL_RESULTS_DIR}/{call_id}.txt"))
            }),
            None => Arc::new(|_call_id: &str, _content: &str| None),
        }
    }
}

/// Append every phase's hooks from `src` onto `dst`, preserving order.
fn extend_hooks(dst: &mut PhaseHooks<'static>, src: PhaseHooks<'static>) {
    dst.pre_turn.extend(src.pre_turn);
    dst.pre_chat.extend(src.pre_chat);
    dst.after_chat.extend(src.after_chat);
    dst.pre_tool.extend(src.pre_tool);
    dst.after_tool.extend(src.after_tool);
    dst.post_iteration.extend(src.post_iteration);
    dst.before_stop.extend(src.before_stop);
    dst.after_turn.extend(src.after_turn);
}

/// Everything a turn-end component needs to work over the finished history:
/// the provider operand (a consolidation spends its own request), the session
/// it rewrites in place, the run's [`ProviderConfig`] and [`CancelToken`],
/// whether the call is forced (`compact_now`) or threshold-gated (auto), and a
/// best-effort `persist` the host wires to its own storage (the component must
/// not reach into session internals to write the log).
pub struct TurnEndCtx<'a> {
    pub provider: &'a mut Box<dyn Provider + Send>,
    pub config: &'a ProviderConfig,
    pub cancel: &'a CancelToken,
    pub session: &'a mut Session,
    pub force: bool,
    pub persist: &'a mut dyn FnMut(&Session, &AgentMessage),
}

/// The orchestration-layer step that runs once after a completed turn — auto
/// (threshold-gated) or forced (`compact_now`). It returns
/// `Ok(Some((before, after)))` when it replaced history (the token counts before
/// / after), `Ok(None)` when it ran but changed nothing, or `Err` to surface a
/// failure (auto swallows it, `compact_now` propagates it).
///
/// The code preset's default is [`compaction_turn_end`]; a host swaps in its own
/// consolidation, or disables the step with [`noop_turn_end`]. This is
/// deliberately **not** a core `after_turn` phase hook: compaction needs the
/// provider operand and the host's storage, neither of which a loop-phase hook
/// carries (ADR-0031 D5, engine ticket 04).
pub type TurnEndComponent =
    dyn Fn(&mut TurnEndCtx) -> Result<Option<(usize, usize)>, String> + Send + Sync;

/// The code preset's default [`TurnEndComponent`]: threshold-gated (or forced)
/// history compaction. Byte-for-byte the behavior the SDK carried inline before
/// ADR-0031 (the equivalence gate) — summarize the old span, replace it, persist
/// the checkpoint best-effort, fold the summary request's own cost into
/// `session.usage` (ADR-0018 D4), and report the token change.
pub fn compaction_turn_end(ctx: &mut TurnEndCtx) -> Result<Option<(usize, usize)>, String> {
    if !ctx.force && !compaction::should_compact(&ctx.session.messages) {
        return Ok(None);
    }
    let before = compaction::estimate_total_tokens(&ctx.session.messages);
    // The summary request spends tokens too (ADR-0018 D4): snapshot the
    // provider total so the compaction's own cost lands in `session.usage`.
    let usage_before = ctx.provider.total_usage();
    let compacted =
        compaction::compact_messages(ctx.provider, ctx.config, ctx.cancel, &ctx.session.messages)?;
    ctx.session.messages = compacted;
    // Persist the checkpoint as the boundary it is: the log is append-only and
    // keeps the records it replaced, but the load path drops everything before
    // the newest checkpoint, so a reload feeds the model the same compacted
    // view (ADR-0020 D2). Best-effort, like every other append.
    if let Some(checkpoint) = ctx.session.messages.first() {
        (ctx.persist)(ctx.session, checkpoint);
    }
    ctx.session.usage = ctx
        .session
        .usage
        .saturating_add(&ctx.provider.total_usage().saturating_sub(&usage_before));
    let after = compaction::estimate_total_tokens(&ctx.session.messages);
    Ok(Some((before, after)))
}

/// A [`TurnEndComponent`] that does nothing: wiring it in disables the turn-end
/// step (auto-compaction never fires and `compact_now` reports no change) while
/// leaving the loop and history handling untouched.
pub fn noop_turn_end(ctx: &mut TurnEndCtx) -> Result<Option<(usize, usize)>, String> {
    let _ = ctx;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::SkillScope;
    use serde_json::json;
    use slimcode_core::agent::{
        AgentRunner, CancelToken, Delta, FinishReason, Provider, ProviderConfig, RunConfig,
        TokenUsage, Tool, ToolSpec,
    };
    use slimcode_core::session::{Message, Role};

    fn skill(name: &str, file: PathBuf) -> Skill {
        Skill {
            name: name.to_string(),
            description: "a probe skill".to_string(),
            disable_model_invocation: false,
            body: "PROBE BODY".to_string(),
            scope: SkillScope::User,
            dir: file.parent().unwrap().to_path_buf(),
            file,
        }
    }

    /// Scripted provider: emits one `read` tool call (with `read_arguments` as
    /// its JSON args) on the first request, then a final answer.
    struct Scripted {
        calls: usize,
        read_arguments: String,
    }
    impl Scripted {
        fn new(read_arguments: String) -> Self {
            Self {
                calls: 0,
                read_arguments,
            }
        }
    }
    impl Provider for Scripted {
        fn chat(
            &mut self,
            _messages: &[Message],
            _tools: &[ToolSpec],
            _config: &ProviderConfig,
            _cancel: &CancelToken,
            on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
        ) -> Result<Option<TokenUsage>, String> {
            self.calls += 1;
            if self.calls == 1 {
                on_delta(Delta::ToolCallStart {
                    index: 0,
                    id: "call_1".to_string(),
                    name: "read".to_string(),
                })?;
                on_delta(Delta::ToolCallArgs {
                    index: 0,
                    fragment: self.read_arguments.clone(),
                })?;
                on_delta(Delta::Done(FinishReason::ToolCalls))?;
            } else {
                on_delta(Delta::Text("loaded".to_string()))?;
                on_delta(Delta::Done(FinishReason::Stop))?;
            }
            Ok(None)
        }
    }

    /// A `read` tool that echoes `RAW:<path>` — so if the interception fails to
    /// `Skip`, the history shows the tool ran instead of the activation block.
    fn read_tool() -> Tool {
        Tool::new(
            "read",
            "read a file",
            json!({"type": "object"}),
            |args: serde_json::Value| {
                let path = args.get("path").and_then(|p| p.as_str()).unwrap_or("");
                Ok(format!("RAW:{path}"))
            },
        )
    }

    fn run_once(skills: Vec<Skill>, cwd: PathBuf, read_path: &str) -> Vec<AgentMessage> {
        let history = vec![AgentMessage::text(Role::User, "activate the skill")];
        let phases = code_phase_hooks(&skills, &cwd, history.clone());
        let tools = [read_tool()];
        let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
        let cancel = CancelToken::new();
        let mut sink = |_e| Ok(());
        let mut runner =
            AgentRunner::new(&tools, RunConfig::default(), &config, &cancel, &mut sink);
        runner.phases = phases;
        let system = Message::text(Role::System, "be helpful");
        let mut provider = Scripted::new(json!({ "path": read_path }).to_string());
        runner.run(&mut provider, &system, history).unwrap().0
    }

    /// Write a real `SKILL.md` under a fresh temp dir and return (dir, file).
    fn temp_skill(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("slimcode-preset-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SKILL.md");
        std::fs::write(&file, "---\nname: probe\n---\nbody").unwrap();
        (dir, file)
    }

    #[test]
    fn read_of_a_skill_file_is_served_as_the_activation_block() {
        let (dir, file) = temp_skill("skill-hit");
        let path = file.to_string_lossy().to_string();
        let messages = run_once(vec![skill("probe", file.clone())], dir.clone(), &path);
        let tool_result = messages
            .iter()
            .find(|m| m.role() == &Role::Tool)
            .expect("a paired tool result entered history");
        let text = tool_result.text_content();
        assert!(
            text.contains("<skill name=\"probe\""),
            "activation block expected, got: {text}"
        );
        assert!(
            !text.contains("RAW:"),
            "the read tool must not have run: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_that_is_not_a_skill_executes_normally() {
        let (dir, file) = temp_skill("skill-miss");
        // Read an unrelated path: no skill matches, so the tool runs.
        let messages = run_once(
            vec![skill("probe", file.clone())],
            dir.clone(),
            "/other.txt",
        );
        let tool_result = messages
            .iter()
            .find(|m| m.role() == &Role::Tool)
            .expect("a tool result entered history");
        assert!(
            tool_result.text_content().contains("RAW:/other.txt"),
            "the read tool should have run, got: {}",
            tool_result.text_content()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
