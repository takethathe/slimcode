//! Opt-in subagent runtime (ADR-0038 D7, ticket 10): a concurrency gate,
//! memory-only nested sessions, synchronous nested runs on the calling kernel
//! thread, and result delivery through a host callback seam.
//!
//! The runtime is a value a host mounts when it wants nested agents. The code
//! preset never sees it. The `subagent` tool is deliberately absent from every
//! agent definition's tool list ([`FORBIDDEN_AGENT_TOOLS`](crate::agent_definition::FORBIDDEN_AGENT_TOOLS)),
//! so a nested run cannot multiply the concurrency cap by starting another
//! nested run.
//!
//! No async runtime is involved: the nested run calls [`AgentRunner::run`]
//! inline on the thread that invoked the tool. This is the kernel thread, so
//! there is no block_on bridge and no tokio dependency in `app` / `core` /
//! `sdk`. A host that wants a fire-and-forget launch runs `start` on its own
//! thread; the SDK itself stays synchronous.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use slimcode_core::agent::{
    AgentEvent, AgentRunner, CancelToken, HookAction, PhaseHooks, PreTurn, Provider,
    ProviderConfig, RunConfig, StopReason, Tool,
};

use crate::agent_definition::{AgentDefinition, AgentRegistry, default_tool_set, validate_tools};
use crate::bot_session::{BotMessage, BotSession, BotSessionStore};
use crate::preset::BotPreset;
use crate::tool_catalog::{ToolCatalog, ToolOverrides};
use crate::{AgentMessage, Message, Role};

/// The tool name that launches a nested run. Never mountable inside a nested
/// run (see `FORBIDDEN_AGENT_TOOLS`).
pub const SUBAGENT_TOOL_NAME: &str = "subagent";

/// How a caller waits for a free concurrency slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireMode {
    /// Fail fast with [`StartReject::Busy`] — used by the `subagent` tool,
    /// whose caller (the model) can retry.
    RejectWhenFull,
    /// Block until a slot frees — used by host triggers with no caller to
    /// retry.
    WaitForSlot,
}

/// Why a run could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartReject {
    UnknownAgent { available: Vec<String> },
    MissingTools { missing: Vec<String> },
    Busy { current: usize, max: usize },
    Internal(String),
}

impl StartReject {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownAgent { .. } => "unknown_agent",
            Self::MissingTools { .. } => "missing_tools",
            Self::Busy { .. } => "busy",
            Self::Internal(_) => "internal",
        }
    }
}

impl std::fmt::Display for StartReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownAgent { available } => {
                write!(
                    f,
                    "no agent with that name; available: {}",
                    available.join(", ")
                )
            }
            Self::MissingTools { missing } => {
                write!(
                    f,
                    "agent declares unavailable tools: {}",
                    missing.join(", ")
                )
            }
            Self::Busy { current, max } => {
                write!(f, "{current} subagent run(s) already in flight (max {max})")
            }
            Self::Internal(message) => write!(f, "could not start subagent: {message}"),
        }
    }
}

/// Handle returned as soon as a run starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedRun {
    pub agent: String,
    pub run_id: String,
    /// Whether the run's result is addressed to an origin conversation.
    pub delivers: bool,
    pub timeout_secs: u64,
}

/// A run awaited inline, as `start_and_wait` and the `subagent` tool see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedRun {
    pub started: StartedRun,
    /// Whether the run ended cleanly (a timeout or cancel is not a success).
    pub ok: bool,
    /// The agent's final message, empty when it wrote none.
    pub body: String,
}

/// One finished run as the host callback seam sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentResult {
    pub agent: String,
    pub run_id: String,
    /// The origin session id the result should be routed to, when one was
    /// supplied at start.
    pub origin: Option<String>,
    pub ok: bool,
    pub elapsed_s: u64,
    pub body: String,
}

/// Host callback seam: every finished run is handed to this sink, which routes
/// the composed result back to its origin (or traces it) — the SDK never
/// reaches into a channel or a message bus itself.
pub type ResultSink = Arc<dyn Fn(SubagentResult) + Send + Sync>;

/// Factory for a fresh provider instance per nested run. The host closes over
/// its own configuration; the runtime keeps no provider state of its own.
pub type ProviderFactory = Arc<dyn Fn() -> Box<dyn Provider + Send> + Send + Sync>;

/// One launch request.
#[derive(Debug, Clone)]
pub struct StartRequest {
    pub agent: String,
    pub task: String,
    /// Owner session id the result is addressed to, when present.
    pub origin: Option<String>,
    /// Extra tools only this run mounts, on top of the definition's set.
    pub extra_tools: Vec<String>,
    /// Per-run factories that win over the catalog (and may name new tools).
    pub tool_overrides: ToolOverrides,
    /// Override the definition's `deliver` flag for this run.
    pub deliver: Option<bool>,
}

impl StartRequest {
    pub fn new(agent: impl Into<String>, task: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            task: task.into(),
            origin: None,
            extra_tools: Vec::new(),
            tool_overrides: ToolOverrides::new(),
            deliver: None,
        }
    }

    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = Some(origin.into());
        self
    }

    pub fn with_extra_tools(mut self, tools: Vec<String>) -> Self {
        self.extra_tools = tools;
        self
    }

    pub fn with_tool_overrides(mut self, overrides: ToolOverrides) -> Self {
        self.tool_overrides = overrides;
        self
    }
}

#[derive(Default)]
struct GateState {
    used: usize,
    max: usize,
}

/// A counting semaphore built from `std::sync` only: no tokio, no async. A
/// permit is released when its guard drops, including on a panic mid-run.
struct SlotGate {
    state: Mutex<GateState>,
    cv: Condvar,
}

impl SlotGate {
    fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                used: 0,
                max: max.max(1),
            }),
            cv: Condvar::new(),
        })
    }

    fn try_acquire(self: &Arc<Self>) -> Option<SlotPermit> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.used >= state.max {
            return None;
        }
        state.used += 1;
        Some(SlotPermit {
            gate: Arc::clone(self),
        })
    }

    fn acquire_wait(self: &Arc<Self>) -> SlotPermit {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.used >= state.max {
            state = self.cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.used += 1;
        SlotPermit {
            gate: Arc::clone(self),
        }
    }

    fn used(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).used
    }

    fn max(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).max
    }
}

struct SlotPermit {
    gate: Arc<SlotGate>,
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        state.used = state.used.saturating_sub(1);
        self.gate.cv.notify_all();
    }
}

/// Everything one run needs, cloned out of the runtime so the nested run does
/// not borrow it.
struct RunPlan {
    definition: AgentDefinition,
    tool_names: Vec<String>,
    tool_overrides: ToolOverrides,
    origin: Option<String>,
    task: String,
    run_id: String,
}

/// The opt-in nested-agent facility. Construct with [`Self::new`], layer on
/// host policy with the `with_*` setters, then mount the [`subagent_tool`] in
/// the host's tool set and the agent-list hooks with [`BotPreset::with_subagent`].
pub struct SubagentRuntime {
    registry: AgentRegistry,
    catalog: ToolCatalog,
    default_tools: Vec<String>,
    provider_factory: ProviderFactory,
    config: ProviderConfig,
    run_config: RunConfig,
    session_store: BotSessionStore,
    result_sink: ResultSink,
    slots: Arc<SlotGate>,
    next_run: AtomicUsize,
}

impl SubagentRuntime {
    /// A runtime with no default tools and a no-op result sink. Every policy
    /// is set through the `with_*` builders; nothing here opens a network
    /// connection or starts a thread.
    pub fn new(
        registry: AgentRegistry,
        catalog: ToolCatalog,
        provider_factory: ProviderFactory,
        session_store: BotSessionStore,
    ) -> Self {
        Self {
            registry,
            catalog,
            default_tools: Vec::new(),
            provider_factory,
            config: ProviderConfig::new("", "", ""),
            run_config: RunConfig::default(),
            session_store,
            result_sink: Arc::new(|_| {}),
            slots: SlotGate::new(1),
            next_run: AtomicUsize::new(0),
        }
    }

    pub fn with_default_tools(mut self, tools: Vec<String>) -> Self {
        self.default_tools = tools;
        self
    }

    pub fn with_config(mut self, config: ProviderConfig) -> Self {
        self.config = config;
        self
    }

    pub fn with_run_config(mut self, run_config: RunConfig) -> Self {
        self.run_config = run_config;
        self
    }

    pub fn with_max_concurrent(mut self, max: usize) -> Self {
        self.slots = SlotGate::new(max);
        self
    }

    pub fn with_result_sink(mut self, sink: ResultSink) -> Self {
        self.result_sink = sink;
        self
    }

    pub fn max_concurrent(&self) -> usize {
        self.slots.max()
    }

    pub fn running_count(&self) -> usize {
        self.slots.used()
    }

    pub fn registry(&self) -> &AgentRegistry {
        &self.registry
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    /// The tool names a definition of this runtime may select from.
    pub fn known_tool_names(&self) -> Vec<String> {
        let mut known = self.catalog.names();
        known.extend(self.default_tools.iter().cloned());
        default_tool_set(&known)
    }

    /// Validate the definition, resolve delivery, take a slot and assemble the
    /// plan — everything `start` and `start_and_wait` share.
    fn prepare(
        &self,
        req: StartRequest,
        mode: AcquireMode,
    ) -> Result<(RunPlan, StartedRun, SlotPermit), StartReject> {
        let definition =
            self.registry
                .get(&req.agent)
                .cloned()
                .ok_or_else(|| StartReject::UnknownAgent {
                    available: self.registry.names(),
                })?;

        let known = self.known_tool_names();
        if let Err(err) = validate_tools(&definition, &known) {
            let missing = match err {
                crate::agent_definition::AgentDefError::UnknownTool(name)
                | crate::agent_definition::AgentDefError::ForbiddenTool(name) => vec![name],
                _ => definition
                    .tools
                    .iter()
                    .filter(|t| !known.iter().any(|k| k == *t))
                    .cloned()
                    .collect(),
            };
            return Err(StartReject::MissingTools { missing });
        }

        let deliver = req.deliver.unwrap_or(definition.deliver);
        let delivers = deliver && req.origin.is_some();
        let permit = match mode {
            AcquireMode::RejectWhenFull => {
                self.slots.try_acquire().ok_or_else(|| StartReject::Busy {
                    current: self.slots.used(),
                    max: self.slots.max(),
                })?
            }
            AcquireMode::WaitForSlot => self.slots.acquire_wait(),
        };

        let mut tool_names = definition.tool_names(&self.known_tool_names());
        tool_names.extend(req.extra_tools.iter().cloned());
        tool_names.sort();
        tool_names.dedup();

        let run_id = self.new_run_id();
        let plan = RunPlan {
            definition,
            tool_names,
            tool_overrides: req.tool_overrides,
            origin: req.origin,
            task: req.task,
            run_id: run_id.clone(),
        };
        let started = StartedRun {
            agent: plan.definition.name.clone(),
            run_id,
            delivers,
            timeout_secs: plan.definition.timeout_secs,
        };
        Ok((plan, started, permit))
    }

    /// Run inline and return only once the nested agent has finished. The run
    /// occupies the calling (kernel) thread for its duration; the permit is
    /// held across the whole run and released on every path.
    pub fn start_and_wait(
        &self,
        req: StartRequest,
        mode: AcquireMode,
    ) -> Result<CompletedRun, StartReject> {
        let (plan, started, permit) = self.prepare(req, mode)?;
        let (ok, body) = self.execute(plan);
        drop(permit);
        Ok(CompletedRun { started, ok, body })
    }

    /// Launch a run whose result is delivered through the host seam only. The
    /// nested run is still synchronous — a host wanting fire-and-forget calls
    /// this on its own thread.
    pub fn start(&self, req: StartRequest, mode: AcquireMode) -> Result<StartedRun, StartReject> {
        let (plan, started, permit) = self.prepare(req, mode)?;
        let _ = self.execute(plan);
        drop(permit);
        Ok(started)
    }

    fn execute(&self, plan: RunPlan) -> (bool, String) {
        let began = Instant::now();
        let session_id = format!("subagent:{}:{}", plan.definition.name, plan.run_id);

        // One-shot session: memory only, no log and no meta sidecar. The task
        // enters its in-memory history through the ticket-06 store, whose
        // ephemeral path is a no-op on disk.
        let mut session = BotSession::ephemeral(&session_id);
        if self
            .session_store
            .append(&mut session, BotMessage::user(&plan.task))
            .is_err()
        {
            return (false, String::new());
        }

        let tools = self
            .catalog
            .build_with_overrides(&plan.tool_names, &plan.tool_overrides);
        let mut provider = (self.provider_factory)();
        let mut config = self.config.clone();
        if let Some(thinking) = plan.definition.thinking {
            config.enable_thinking = thinking;
        }
        let mut run_config = self.run_config.clone();
        run_config.timeout = Some(Duration::from_secs(plan.definition.timeout_secs.max(1)));

        let system = Message::text(Role::System, &plan.definition.system_prompt);
        let history = vec![AgentMessage::text(Role::User, &plan.task)];
        let cancel = CancelToken::new();
        let mut sink = |_event: AgentEvent| Ok(());
        let mut runner = AgentRunner::new(&tools, run_config, &config, &cancel, &mut sink);
        let run = runner.run(&mut provider, &system, history);

        let (messages, stop, succeeded) = match run {
            Ok((messages, stop)) => (messages, stop, true),
            Err(_) => (Vec::new(), StopReason::Completed, false),
        };
        let ok = succeeded && stop == StopReason::Completed;
        let body = messages
            .iter()
            .rev()
            .find(|message| message.role() == &Role::Assistant)
            .map(|message| message.text_content())
            .unwrap_or_default();

        session.finish();

        let result = SubagentResult {
            agent: plan.definition.name.clone(),
            run_id: plan.run_id.clone(),
            origin: plan.origin,
            ok,
            elapsed_s: began.elapsed().as_secs(),
            body: body.clone(),
        };
        (self.result_sink)(result);
        (ok, body)
    }

    fn new_run_id(&self) -> String {
        let n = self.next_run.fetch_add(1, Ordering::Relaxed);
        format!("r-{}-{n:08x}", std::process::id())
    }
}

/// Compose the text a host delivers back to the origin conversation. The
/// trailing instruction asks the owner to summarize rather than paste, so a
/// nested result is never mistaken for something the user said.
pub fn compose_result(agent: &str, run_id: &str, ok: bool, elapsed_s: u64, body: &str) -> String {
    let instruction = if ok {
        "Summarize this for the user: what was done, what was found, and anything that needs their decision."
    } else {
        "Explain to the user what failed and give them a concrete next step."
    };
    format!(
        "[Subagent result] agent={agent} run_id={run_id} ok={ok} elapsed={elapsed_s}s\n\n{}\n\n{instruction}",
        body.trim()
    )
}

fn reject_json(reject: &StartReject) -> String {
    match reject {
        StartReject::Busy { current, max } => json!({
            "status": "rejected",
            "reason": "busy",
            "running": current,
            "max": max,
            "message": format!("{current} subagent run(s) are already in flight (max {max}). Mention it to the user or try again later.")
        }),
        StartReject::UnknownAgent { available } => json!({
            "status": "rejected",
            "reason": "unknown_agent",
            "available": available,
            "message": "No agent with that name. Pick one from `# Available Agents`."
        }),
        StartReject::MissingTools { missing } => json!({
            "status": "rejected",
            "reason": "missing_tools",
            "missing": missing,
            "message": format!("The agent definition declares tools that are not available: {}.", missing.join(", "))
        }),
        StartReject::Internal(message) => json!({
            "status": "rejected",
            "reason": "internal",
            "message": format!("Could not start the subagent: {message}")
        }),
    }
    .to_string()
}

/// Build the `subagent` tool over a shared runtime. The model calls it with an
/// `agent` name and a self-contained `task`; the nested run is synchronous on
/// the calling kernel thread and the JSON reply reports its start or reject.
pub fn subagent_tool(runtime: Arc<SubagentRuntime>) -> Tool {
    Tool::new(
        SUBAGENT_TOOL_NAME,
        "Start a subagent that runs one task in its own session with its own tools. Returns a run_id; the result is delivered through the host seam.",
        json!({
            "type": "object",
            "properties": {
                "agent": {
                    "type": "string",
                    "description": "Name of an agent listed in `# Available Agents`"
                },
                "task": {
                    "type": "string",
                    "description": "The full self-contained task for the subagent."
                }
            },
            "required": ["agent", "task"]
        }),
        move |args| {
            let agent = args
                .get("agent")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let task = args
                .get("task")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if agent.is_empty() || task.is_empty() {
                return Ok(json!({
                    "status": "rejected",
                    "reason": "invalid_args",
                    "message": "Both `agent` and `task` are required."
                })
                .to_string());
            }
            match runtime.start(StartRequest::new(agent, task), AcquireMode::RejectWhenFull) {
                Ok(started) => Ok(json!({
                    "status": "started",
                    "agent": started.agent,
                    "run_id": started.run_id,
                    "delivers": started.delivers,
                    "timeout_secs": started.timeout_secs,
                    "message": "The subagent ran; its result will arrive through the host seam."
                })
                .to_string()),
                Err(reject) => Ok(reject_json(&reject)),
            }
        },
    )
}

/// The hook bundle the subagent module mounts: a `pre_turn` hook that stages
/// [`AgentRegistry::prompt_section`] into context once per turn. Empty — a
/// no-op bundle — when the registry has no agents, so mounting on an empty
/// registry leaves the loop byte-identical.
pub fn subagent_phase_hooks(registry: AgentRegistry) -> PhaseHooks<'static> {
    let mut hooks = PhaseHooks::default();
    if let Some(section) = registry.prompt_section() {
        hooks.pre_turn.push(PreTurn(Box::new(move |_spec, state| {
            state.stage_user_message(section.clone());
            Ok(HookAction::Continue)
        })));
    }
    hooks
}

/// Convenience mount: a default preset carrying the agent-list hook and the
/// `subagent` tool together. The host adds `tool` to its tool set and uses
/// `preset` as its `Preset::Bot`; mounting onto an existing preset uses
/// [`BotPreset::with_subagent`].
pub fn mount_subagent(runtime: Arc<SubagentRuntime>, registry: AgentRegistry) -> (BotPreset, Tool) {
    (
        BotPreset::default().with_subagent(registry),
        subagent_tool(runtime),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_reject_codes_are_stable() {
        assert_eq!(
            StartReject::UnknownAgent { available: vec![] }.code(),
            "unknown_agent"
        );
        assert_eq!(
            StartReject::MissingTools { missing: vec![] }.code(),
            "missing_tools"
        );
        assert_eq!(StartReject::Busy { current: 1, max: 1 }.code(), "busy");
        assert_eq!(StartReject::Internal("x".into()).code(), "internal");
    }

    #[test]
    fn compose_result_marks_success_and_failure() {
        let ok = compose_result("a", "r", true, 3, " done ");
        assert!(ok.contains("ok=true"));
        assert!(ok.contains("elapsed=3s"));
        let fail = compose_result("a", "r", false, 0, "boom");
        assert!(fail.contains("ok=false"));
    }

    #[test]
    fn reject_json_reports_busy_counts() {
        let text = reject_json(&StartReject::Busy { current: 2, max: 3 });
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["reason"], "busy");
        assert_eq!(value["running"], 2);
        assert_eq!(value["max"], 3);
    }
}
