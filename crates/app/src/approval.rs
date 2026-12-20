//! Opt-in approval module: risk levels, control levels, the pending store,
//! the gate decision, Ask turn-end redemption, pending-round history merging
//! and pin protection (ADR-0038 D6).
//!
//! The host supplies the tool-name → [`RiskLevel`] table; the core `Tool`
//! trait carries no risk metadata, so the code preset and its equivalence
//! baseline are untouched. Approval is mounted into a [`BotPreset`] through
//! its `with_extra_hooks` seam — never by editing the default bundle — and
//! the code preset never mounts it.
//!
//! Three separated layers live here, mirroring slimbot's proven semantics:
//! 1. [`RiskLevel`] — the class of a tool, read from the host's risk table.
//! 2. [`ApprovalConfig`] — the control knobs (per-level and per-tool).
//! 3. [`ApprovalStore`] — the in-memory pending list plus the decisions that
//!    need no store (allow / deny / unattended Ask). Pending is deliberately
//!    never persisted: a restart fails closed.
//!
//! The single enforcement point is [`approval_phase_hooks`]'s `pre_tool` hook;
//! on redemption it records the approval id into [`RedeemedApprovals`] in
//! [`RunState::extensions`], which the SDK drains to emit `ApprovalRedeemed`.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use slimcode_core::agent::{
    AfterTurn, HookAction, PhaseHooks, PreChat, PreTool, PreTurn, RunState, ToolHookAction,
};

use crate::preset::BotPreset;
use crate::{AgentMessage, Role, ToolCall};

/// The five risk classes. Declared by the host's risk table, not configurable:
/// configuration only picks a control level per class or tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RiskLevel {
    /// Reads state the agent already owns; no side effects.
    ReadOnly,
    /// Writes inside the workspace (files, memory, sessions).
    WorkspaceWrite,
    /// Runs arbitrary code/commands on the host.
    Exec,
    /// Leaves the machine to fetch data.
    NetworkEgress,
    /// Sends something to a third party (message, external write).
    ExternalSend,
}

impl RiskLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            RiskLevel::ReadOnly => "read_only",
            RiskLevel::WorkspaceWrite => "workspace_write",
            RiskLevel::Exec => "exec",
            RiskLevel::NetworkEgress => "network_egress",
            RiskLevel::ExternalSend => "external_send",
        }
    }
}

impl std::fmt::Display for RiskLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The three control levels the owner chooses from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlLevel {
    /// Execute without asking.
    Allow,
    /// Execute only after the owner confirms on the next turn.
    Ask,
    /// Never execute.
    Deny,
}

impl ControlLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            ControlLevel::Allow => "allow",
            ControlLevel::Ask => "ask",
            ControlLevel::Deny => "deny",
        }
    }
}

impl std::fmt::Display for ControlLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a run has a user present to redeem an Ask. An unattended run
/// denies Ask in place and writes no pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnKind {
    Attended,
    Unattended,
}

impl TurnKind {
    pub fn is_attended(self) -> bool {
        matches!(self, TurnKind::Attended)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TurnKind::Attended => "attended",
            TurnKind::Unattended => "unattended",
        }
    }
}

/// Default approval TTL: 30 minutes.
pub const DEFAULT_APPROVAL_TIMEOUT_SECONDS: u64 = 30 * 60;
/// Hard upper bound on the TTL; configuration is clamped to it.
pub const MAX_APPROVAL_TIMEOUT_SECONDS: u64 = 24 * 60 * 60;

/// Per-risk-level fallback controls (exec / external_send default to Ask,
/// the rest to Allow). `ApprovalConfig::tools` wins over these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelControls {
    pub read_only: ControlLevel,
    pub workspace_write: ControlLevel,
    pub exec: ControlLevel,
    pub network_egress: ControlLevel,
    pub external_send: ControlLevel,
}

impl Default for LevelControls {
    fn default() -> Self {
        Self {
            read_only: ControlLevel::Allow,
            workspace_write: ControlLevel::Allow,
            exec: ControlLevel::Ask,
            network_egress: ControlLevel::Allow,
            external_send: ControlLevel::Ask,
        }
    }
}

impl LevelControls {
    pub fn control(&self, risk: RiskLevel) -> ControlLevel {
        match risk {
            RiskLevel::ReadOnly => self.read_only,
            RiskLevel::WorkspaceWrite => self.workspace_write,
            RiskLevel::Exec => self.exec,
            RiskLevel::NetworkEgress => self.network_egress,
            RiskLevel::ExternalSend => self.external_send,
        }
    }
}

/// The owner's approval policy: level fallbacks, per-tool overrides, and the
/// pending TTL. Read once and snapshotted into the store; editing it later
/// does not change the in-effect policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalConfig {
    pub levels: LevelControls,
    pub tools: HashMap<String, ControlLevel>,
    pub timeout_seconds: u64,
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            levels: LevelControls::default(),
            tools: HashMap::new(),
            timeout_seconds: DEFAULT_APPROVAL_TIMEOUT_SECONDS,
        }
    }
}

impl ApprovalConfig {
    /// Clamp the TTL into the code-enforced bound so a config mistake cannot
    /// make a pending record live forever.
    pub fn clamp(&mut self) {
        if self.timeout_seconds == 0 {
            self.timeout_seconds = DEFAULT_APPROVAL_TIMEOUT_SECONDS;
        }
        self.timeout_seconds = self.timeout_seconds.min(MAX_APPROVAL_TIMEOUT_SECONDS);
    }

    /// The control in effect for `tool` at `risk`: a per-tool override beats
    /// the level default.
    pub fn control_for(&self, tool: &str, risk: RiskLevel) -> ControlLevel {
        self.tools
            .get(tool)
            .copied()
            .unwrap_or_else(|| self.levels.control(risk))
    }

    pub fn ttl_ms(&self) -> u64 {
        self.timeout_seconds.saturating_mul(1000)
    }
}

/// One pending approval record. It lives only in memory and dies with the
/// process, so it is never serialized into the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub approval_id: String,
    pub session_id: String,
    pub run_id: String,
    pub tool: String,
    pub args: Value,
    pub args_hash: String,
    pub risk: RiskLevel,
    pub created_ms: u64,
}

impl PendingApproval {
    pub fn args_text(&self) -> String {
        serde_json::to_string(&self.args).unwrap_or_else(|_| "{}".to_string())
    }
}

/// Hash of the argument JSON. Pending records never outlive the process, so
/// a process-local stable hash is enough to bind a replay to its proposal.
pub fn args_hash(args: &Value) -> String {
    let canonical = serde_json::to_string(args).unwrap_or_default();
    let mut hasher = DefaultHasher::new();
    canonical.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

type Clock = dyn Fn() -> u64 + Send + Sync;

#[derive(Default)]
struct SessionState {
    pending: HashMap<String, PendingApproval>,
    /// Ids that were already pending when this turn started — the only ones
    /// redeemable now. Anything surviving the turn is cleared at its end.
    carried: HashSet<String>,
}

impl SessionState {
    fn drop_if_empty(&self) -> bool {
        self.pending.is_empty() && self.carried.is_empty()
    }
}

/// In-memory pending approvals, keyed by session. Deliberately not persisted:
/// a restart loses the records, turning every Ask back into "propose again"
/// (fail closed).
pub struct ApprovalStore {
    config: ApprovalConfig,
    clock: Arc<Clock>,
    next_id: AtomicU64,
    inner: Mutex<HashMap<String, SessionState>>,
}

impl std::fmt::Debug for ApprovalStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalStore")
            .field("config", &self.config)
            .field("sessions", &self.inner.lock().map_or(0, |m| m.len()))
            .finish()
    }
}

impl Default for ApprovalStore {
    fn default() -> Self {
        Self::new(ApprovalConfig::default())
    }
}

impl ApprovalStore {
    pub fn new(mut config: ApprovalConfig) -> Self {
        config.clamp();
        Self::with_clock(config, Arc::new(now_ms))
    }

    /// Test seam: run the lifecycle against a controllable clock.
    pub fn with_clock(config: ApprovalConfig, clock: Arc<Clock>) -> Self {
        Self {
            config,
            clock,
            next_id: AtomicU64::new(1),
            inner: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &ApprovalConfig {
        &self.config
    }

    pub fn control_for(&self, tool: &str, risk: RiskLevel) -> ControlLevel {
        self.config.control_for(tool, risk)
    }

    pub fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    fn new_id(&self, control: ControlLevel) -> String {
        let n = self.next_id.fetch_add(1, Ordering::SeqCst);
        format!("appr-{}-{n}", control.as_str())
    }

    /// Start a policy turn: expire records past the TTL, then mark the rest as
    /// carried (the only records redeemable during this turn).
    pub fn begin_turn(&self, session_id: &str) -> Vec<PendingApproval> {
        let now = self.now_ms();
        let ttl_ms = self.config.ttl_ms();
        let mut inner = self.lock();
        let state = inner.entry(session_id.to_string()).or_default();
        let expired: Vec<PendingApproval> = state
            .pending
            .values()
            .filter(|record| now.saturating_sub(record.created_ms) > ttl_ms)
            .cloned()
            .collect();
        for record in &expired {
            state.pending.remove(&record.approval_id);
        }
        state.carried = state.pending.keys().cloned().collect();
        expired
    }

    /// End a policy turn: every record that was still pending from earlier
    /// turns is dropped. Records proposed during this turn are next turn's.
    pub fn end_turn(&self, session_id: &str) -> Vec<PendingApproval> {
        let mut inner = self.lock();
        let Some(state) = inner.get_mut(session_id) else {
            return Vec::new();
        };
        let carried = std::mem::take(&mut state.carried);
        let cleared: Vec<PendingApproval> = carried
            .iter()
            .filter_map(|id| state.pending.remove(id))
            .collect();
        if state.drop_if_empty() {
            inner.remove(session_id);
        }
        cleared
    }

    /// Record a proposal. Duplicate (tool, args_hash) proposals are collapsed
    /// onto the first record, so a replayed call does not create two entries.
    pub fn propose(&self, mut record: PendingApproval) -> PendingApproval {
        if record.approval_id.is_empty() {
            record.approval_id = self.new_id(ControlLevel::Ask);
        }
        let mut inner = self.lock();
        let state = inner.entry(record.session_id.clone()).or_default();
        if let Some(existing) = state
            .pending
            .values()
            .find(|e| e.tool == record.tool && e.args_hash == record.args_hash)
        {
            return existing.clone();
        }
        state
            .pending
            .insert(record.approval_id.clone(), record.clone());
        record
    }

    /// The record a replay redeems: same tool + same args hash, and carried
    /// into this turn (proposed on an earlier turn). A record proposed during
    /// this turn is never redeemable in it.
    pub fn matching(&self, session_id: &str, tool: &str, hash: &str) -> Option<PendingApproval> {
        let inner = self.lock();
        let state = inner.get(session_id)?;
        state.pending.values().find_map(|record| {
            (state.carried.contains(&record.approval_id)
                && record.tool == tool
                && record.args_hash == hash)
                .then(|| record.clone())
        })
    }

    /// Remove one record (redemption or veto).
    pub fn take(&self, session_id: &str, approval_id: &str) -> Option<PendingApproval> {
        let mut inner = self.lock();
        let state = inner.get_mut(session_id)?;
        let taken = state.pending.remove(approval_id);
        state.carried.remove(approval_id);
        if state.drop_if_empty() {
            inner.remove(session_id);
        }
        taken
    }

    /// Carried proposals for `tool` with a different args hash: a replay that
    /// does not match the proposal, i.e. a veto.
    pub fn mismatching(&self, session_id: &str, tool: &str, hash: &str) -> Vec<PendingApproval> {
        let inner = self.lock();
        let Some(state) = inner.get(session_id) else {
            return Vec::new();
        };
        state
            .pending
            .values()
            .filter(|record| {
                state.carried.contains(&record.approval_id)
                    && record.tool == tool
                    && record.args_hash != hash
            })
            .cloned()
            .collect()
    }

    /// Pending records for a session, oldest first.
    pub fn pending_for(&self, session_id: &str) -> Vec<PendingApproval> {
        let inner = self.lock();
        let mut records: Vec<PendingApproval> = inner
            .get(session_id)
            .map(|state| state.pending.values().cloned().collect())
            .unwrap_or_default();
        records.sort_by(|a, b| {
            a.created_ms
                .cmp(&b.created_ms)
                .then_with(|| a.approval_id.cmp(&b.approval_id))
        });
        records
    }

    /// Ids still pending; used to decide which guidance results stay live.
    pub fn live_ids(&self, session_id: &str) -> HashSet<String> {
        let inner = self.lock();
        inner
            .get(session_id)
            .map(|state| state.pending.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn has_pending(&self, session_id: &str) -> bool {
        let inner = self.lock();
        inner
            .get(session_id)
            .is_some_and(|state| !state.pending.is_empty())
    }

    /// The plain-text pending list shown to the owner at turn end.
    pub fn pending_list_text(&self, session_id: &str) -> String {
        format_pending_list(&self.pending_for(session_id))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, SessionState>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Owner-facing pending list. Plain text: no buttons, one line per action plus
/// the exact args.
pub fn format_pending_list(records: &[PendingApproval]) -> String {
    let mut text = String::from("Pending approval — nothing was executed:\n");
    for (index, record) in records.iter().enumerate() {
        text.push_str(&format!(
            "\n{}. {} (risk: {}, approval: {})\n   args: {}\n",
            index + 1,
            record.tool,
            record.risk,
            record.approval_id,
            record.args_text()
        ));
    }
    text.push_str(
        "\nReply to approve: the same call is replayed next turn and executed. \
         Approvals expire; nothing runs in the background.",
    );
    text
}

/// Marker embedded in guidance tool results so history merging and pin
/// protection can recognise a pending proposal without changing the core
/// `Message` shape.
const MARK_PREFIX: &str = "[approval_id:";
const MARK_SUFFIX: &str = "]";

fn guidance_mark(id: &str) -> String {
    format!("{MARK_PREFIX}{id}{MARK_SUFFIX}")
}

fn approval_id_in_text(text: &str) -> Option<String> {
    let start = text.find(MARK_PREFIX)? + MARK_PREFIX.len();
    let end = start + text[start..].find(MARK_SUFFIX)?;
    Some(text[start..end].to_string())
}

/// The approval id carried by an approval-marked tool result, if any.
pub fn approval_id_of(message: &AgentMessage) -> Option<String> {
    if message.role() != &Role::Tool {
        return None;
    }
    approval_id_in_text(&message.text_content())
}

/// The approval id used for pin protection. An Ask ends its turn with a
/// staged owner-facing message rather than a tool result, so the same marker
/// is recognized on that message too. History merging still uses the narrower
/// tool-result-only predicate above.
pub fn pin_approval_id_of(message: &AgentMessage) -> Option<String> {
    approval_id_in_text(&message.text_content())
}

/// Text for a guidance tool result (same turn). The model must not treat the
/// call as executed and must not rephrase it away.
pub fn pending_guidance_text(record: &PendingApproval) -> String {
    format!(
        "NOT EXECUTED: {tool} needs an owner approval before it can run. \
         Proposed args: {args}. Approval id: {id}. \
         The owner sees this as a pending item; the same call replays next turn. \
         Do not try to route around the approval with other tools.\n\n{mark}",
        tool = record.tool,
        args = record.args_text(),
        id = record.approval_id,
        mark = guidance_mark(&record.approval_id),
    )
}

/// Text an unredeemed guidance result is rewritten to at run end, so the
/// history never claims the call is still waiting and no `tool_call` dangles.
pub fn unredeemed_text(approval_id: &str, tool: &str) -> String {
    format!(
        "NOT EXECUTED: the approval for `{tool}` ({approval_id}) was not redeemed; \
         it expired or was cleared. Nothing ran. Propose the action again if it is still needed."
    )
}

/// Fixed refusal text for a `Deny` control level.
pub fn denied_text(tool: &str, risk: RiskLevel) -> String {
    format!(
        "DENIED: `{tool}` (risk: {risk}) is not allowed by the current approval policy. \
         Do not retry it with different phrasing or another tool; continue without it and \
         tell the owner which action was refused."
    )
}

/// Unattended variant of [`denied_text`]: nobody can approve right now.
pub fn unattended_denied_text(tool: &str, risk: RiskLevel, kind: TurnKind) -> String {
    format!(
        "DENIED: `{tool}` (risk: {risk}) needs owner authorization, and this run is \
         unattended ({kind}); nothing was executed and no confirmation was queued. \
         Return `needs owner authorization` as the result instead of retrying.",
        kind = kind.as_str()
    )
}

/// Text for a replay that does not match the proposal (veto).
pub const VETOED_TEXT_PREFIX: &str = "DENIED:";
/// Text for a guidance result that was never redeemed.
pub const UNREDEEMED_TEXT_PREFIX: &str = "NOT EXECUTED: the approval for";

pub fn vetoed_text(tool: &str, approval_id: &str) -> String {
    format!(
        "DENIED: `{tool}` does not match the pending approval {approval_id}; that approval was \
         withdrawn and nothing was executed. Do not retry this call — if the action is still \
         needed, propose it again so the owner sees the exact arguments."
    )
}

/// Everything the gate needs about one run, independent of the loop's
/// collaborators so a host can reach the same decision outside the loop.
#[derive(Clone, Copy, Debug)]
pub struct GateEnv<'a> {
    pub session_id: &'a str,
    pub run_id: &'a str,
    pub turn_kind: TurnKind,
}

/// The gate's verdict for one tool call, with all store mutations (redemption,
/// veto, proposal) already applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    /// Execute now: allowed outright, or a redeemed replay.
    Execute,
    /// Do not execute; answer the call with this text and continue.
    Refuse { result: String },
    /// An attended Ask recorded a pending; answer with guidance and end the
    /// turn so the owner can redeem on the next one.
    Pending { result: String, approval_id: String },
}

/// The single decision point. `redeemed` collects approval ids consumed by a
/// matching replay so the caller can surface `ApprovalRedeemed`.
pub fn decide(
    store: &ApprovalStore,
    risk_table: &HashMap<String, RiskLevel>,
    env: &GateEnv<'_>,
    call: &ToolCall,
    redeemed: &mut Vec<String>,
) -> GateDecision {
    // A tool absent from the host risk table is ungated.
    let Some(&risk) = risk_table.get(&call.name) else {
        return GateDecision::Execute;
    };
    let control = store.control_for(&call.name, risk);
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
    let hash = args_hash(&args);

    // 1. Redemption: a replayed call with the same tool + args hash is the
    //    approval the owner gave on the previous turn.
    if let Some(record) = store.matching(env.session_id, &call.name, &hash) {
        return redeem(store, env, record, risk, &hash, redeemed);
    }

    // 2. Veto: a carried proposal for this tool with different args means the
    //    model replays something else than what was approved. Fail closed.
    let mismatched = store.mismatching(env.session_id, &call.name, &hash);
    if !mismatched.is_empty() {
        for record in &mismatched {
            store.take(env.session_id, &record.approval_id);
        }
        return GateDecision::Refuse {
            result: vetoed_text(&call.name, &mismatched[0].approval_id),
        };
    }

    match control {
        ControlLevel::Allow => GateDecision::Execute,
        ControlLevel::Deny => GateDecision::Refuse {
            result: denied_text(&call.name, risk),
        },
        ControlLevel::Ask => {
            // Nobody is online to redeem an unattended run, so Ask is a
            // refusal there: fail closed and never write a pending record.
            if !env.turn_kind.is_attended() {
                return GateDecision::Refuse {
                    result: unattended_denied_text(&call.name, risk, env.turn_kind),
                };
            }
            let record = store.propose(PendingApproval {
                approval_id: store.new_id(ControlLevel::Ask),
                session_id: env.session_id.to_string(),
                run_id: env.run_id.to_string(),
                tool: call.name.clone(),
                args,
                args_hash: hash,
                risk,
                created_ms: store.now_ms(),
            });
            GateDecision::Pending {
                result: pending_guidance_text(&record),
                approval_id: record.approval_id,
            }
        }
    }
}

fn redeem(
    store: &ApprovalStore,
    env: &GateEnv<'_>,
    record: PendingApproval,
    risk: RiskLevel,
    hash: &str,
    redeemed: &mut Vec<String>,
) -> GateDecision {
    // Pre-execution re-validation of the risk class and args hash.
    if record.risk != risk || record.args_hash != hash {
        store.take(env.session_id, &record.approval_id);
        return GateDecision::Refuse {
            result: vetoed_text(&record.tool, &record.approval_id),
        };
    }
    // Consume first, then announce: a redeemed approval is never redeemable twice.
    store.take(env.session_id, &record.approval_id);
    redeemed.push(record.approval_id);
    GateDecision::Execute
}

/// Whether a message is pinned by an approval still live (ADR-0038 D6). This
/// is the one predicate behind trimming, summary clamping and the build-time
/// fold, so all protection points agree on what "pinned" means.
pub fn is_live_pin(message: &AgentMessage, live: &HashSet<String>) -> bool {
    pin_approval_id_of(message).is_some_and(|id| live.contains(&id))
}

fn is_user_turn(message: &AgentMessage) -> bool {
    message.role() == &Role::User && !message.is_compact_summary()
}

/// Walk back from `pin` to the nearest user-turn boundary, never below
/// `floor`, so a protected region always starts on a user message.
pub fn user_boundary_before(messages: &[AgentMessage], floor: usize, pin: usize) -> Option<usize> {
    (floor..=pin)
        .rev()
        .find(|&index| is_user_turn(&messages[index]))
}

/// A build-time transform over the provider-bound message list.
///
/// - A guidance result whose record is still live stays: the owner is being
///   asked right now and the model must see what it waits for.
/// - A guidance result whose record is gone but whose call was replayed with
///   the same `(tool, args_hash)` and a real result is folded: the real output
///   takes the original slot, and the confirmation + replay round is dropped.
/// - A guidance result whose record is gone and was never redeemed is
///   rewritten to a failure text, never deleted (no dangling `tool_call`).
pub fn merge_approval_rounds(
    messages: &[AgentMessage],
    live: &HashSet<String>,
) -> Vec<AgentMessage> {
    let results = result_indices(messages);
    let mut remove: HashSet<usize> = HashSet::new();
    let mut replaced: HashMap<usize, String> = HashMap::new();
    let mut dropped_calls: HashMap<usize, HashSet<String>> = HashMap::new();

    for (index, message) in messages.iter().enumerate() {
        let Some(approval_id) = approval_id_of(message) else {
            continue;
        };
        if live.contains(&approval_id) {
            continue;
        }
        let tool_call_id = message.tool_call_id().unwrap_or("");
        let tool_name = original_call(messages, tool_call_id)
            .map(|(_, call)| call.name.clone())
            .unwrap_or_else(|| "tool".to_string());

        let Some((anchor, replay)) = find_replay(messages, &results, index, tool_call_id) else {
            replaced.insert(index, unredeemed_text(&approval_id, &tool_name));
            continue;
        };
        let real = messages[replay].text_content();
        replaced.insert(index, real);
        remove.insert(anchor);
        remove.insert(replay);
        dropped_calls
            .entry(replay_assistant(messages, replay))
            .or_default()
            .insert(replay_call_id(messages, replay));
    }

    let mut merged = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        if remove.contains(&index) {
            continue;
        }
        let mut message = message.clone();
        if let Some(content) = replaced.get(&index)
            && let Some(llm) = message.llm_mut()
            && llm.tool_call_id.is_some()
        {
            llm.parts = vec![crate::Part::Text {
                text: content.clone(),
            }];
        }
        if let Some(dropped) = dropped_calls.get(&index)
            && let Some(llm) = message.llm_mut()
        {
            llm.tool_calls.retain(|call| !dropped.contains(&call.id));
            if llm.tool_calls.is_empty() && message.text_content().is_empty() {
                continue;
            }
        }
        merged.push(message);
    }
    merged
}

fn result_indices(messages: &[AgentMessage]) -> HashMap<String, usize> {
    let mut results = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if let Some(id) = message.tool_call_id() {
            results.entry(id.to_string()).or_insert(index);
        }
    }
    results
}

fn original_call<'a>(messages: &'a [AgentMessage], call_id: &str) -> Option<(usize, &'a ToolCall)> {
    messages.iter().enumerate().find_map(|(index, message)| {
        message
            .tool_calls()
            .iter()
            .find(|call| call.id == call_id)
            .map(|call| (index, call))
    })
}

/// Find the replay of the proposal at `guidance`: the first assistant turn
/// after the owner's next message that calls the same tool with the same
/// arguments and got a real (non-guidance) result.
fn find_replay(
    messages: &[AgentMessage],
    results: &HashMap<String, usize>,
    guidance: usize,
    original_call_id: &str,
) -> Option<(usize, usize)> {
    let (_, original) = original_call(messages, original_call_id)?;
    let original_args: Value = serde_json::from_str(&original.arguments).unwrap_or(Value::Null);
    let wanted = args_hash(&original_args);
    let anchor = messages
        .iter()
        .enumerate()
        .skip(guidance + 1)
        .find_map(|(index, message)| is_user_turn(message).then_some(index))?;
    for message in messages.iter().skip(anchor + 1) {
        if message.tool_calls().is_empty() {
            if is_user_turn(message) {
                break; // the owner moved on: no replay happened
            }
            continue;
        }
        for call in message.tool_calls() {
            let args: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
            if call.name != original.name || args_hash(&args) != wanted {
                continue;
            }
            let Some(&result) = results.get(call.id.as_str()) else {
                continue;
            };
            // A guidance result means the call was proposed again, not redeemed.
            if approval_id_of(&messages[result]).is_some() {
                continue;
            }
            return Some((anchor, result));
        }
    }
    None
}

fn replay_assistant(messages: &[AgentMessage], result_index: usize) -> usize {
    let call_id = messages[result_index].tool_call_id().unwrap_or("");
    original_call(messages, call_id)
        .map(|(i, _)| i)
        .unwrap_or(result_index)
}

fn replay_call_id(messages: &[AgentMessage], result_index: usize) -> String {
    messages[result_index]
        .tool_call_id()
        .unwrap_or("")
        .to_string()
}

/// One snapshot of the live approvals for a session — the single query behind
/// every protection point. It is a value: the pending records stay owned by
/// the store.
#[derive(Debug, Clone)]
pub struct LiveApprovals(HashSet<String>);

impl LiveApprovals {
    pub fn collect(approvals: &ApprovalStore, session_id: &str) -> Self {
        Self(approvals.live_ids(session_id))
    }

    pub fn empty() -> Self {
        Self(HashSet::new())
    }

    /// Build from an explicit set (hosts and pin-rule tests).
    pub fn from_ids(ids: impl IntoIterator<Item = String>) -> Self {
        Self(ids.into_iter().collect())
    }

    pub fn ids(&self) -> &HashSet<String> {
        &self.0
    }

    /// Whole-history trim: the earliest legal boundary of any live pin.
    pub fn protect_start(&self, messages: &[AgentMessage]) -> Option<usize> {
        let mut start: Option<usize> = None;
        for (index, message) in messages.iter().enumerate() {
            if !is_live_pin(message, &self.0) {
                continue;
            }
            let from = user_boundary_before(messages, 0, index).unwrap_or(index);
            start = Some(start.map_or(from, |current| current.min(from)));
        }
        start
    }

    /// Summary chunk: clamp its end before the first live pin inside it.
    /// `None` means the whole chunk is pinned and the round should be skipped.
    pub fn clamp_boundary(
        &self,
        messages: &[AgentMessage],
        start_idx: usize,
        end_idx: usize,
    ) -> Option<usize> {
        if self.0.is_empty() {
            return Some(end_idx);
        }
        let Some(pinned) = messages[start_idx..end_idx]
            .iter()
            .position(|message| is_live_pin(message, &self.0))
        else {
            return Some(end_idx);
        };
        let cut =
            user_boundary_before(messages, start_idx, start_idx + pinned).unwrap_or(start_idx);
        (cut > start_idx).then_some(cut)
    }
}

/// Marker for an Ask-initiated abort. The bot preset's rollback hook treats a
/// normal phase abort as an interrupted turn, but an Ask deliberately keeps
/// its staged pending round, so the marker exempts it from truncation.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApprovalAskAbort;

/// Redeemed approval ids collected by the `pre_tool` hook in a turn, drained
/// by the SDK to emit `SdkEvent::ApprovalRedeemed` (the code preset never
/// mounts approval, so it never sees this extension).
#[derive(Debug, Clone, Default)]
pub struct RedeemedApprovals(pub Vec<String>);

/// Drain the redeemed ids from a run's state. Called by the SDK at the
/// `after_turn` boundary; also usable by a host driving the Engine directly.
pub fn take_redeemed(state: &mut RunState) -> Vec<String> {
    state
        .extensions
        .remove::<RedeemedApprovals>()
        .map(|r| r.0)
        .unwrap_or_default()
}

/// The host-supplied tool-name → risk-level table.
pub type RiskTable = HashMap<String, RiskLevel>;

/// Everything the approval hooks need for one session. The host owns the
/// `ApprovalStore` handle so it can inspect pending across turns; the runtime
/// captures the config and identity the phase hooks close over.
#[derive(Clone)]
pub struct ApprovalRuntime {
    store: Arc<ApprovalStore>,
    risk_table: Arc<RiskTable>,
    session_id: String,
    turn_kind: TurnKind,
    epoch: Arc<AtomicU64>,
}

impl ApprovalRuntime {
    pub fn new(
        config: ApprovalConfig,
        risk_table: RiskTable,
        session_id: impl Into<String>,
        turn_kind: TurnKind,
    ) -> Self {
        Self::from_store(
            Arc::new(ApprovalStore::new(config)),
            risk_table,
            session_id,
            turn_kind,
        )
    }

    pub fn from_store(
        store: Arc<ApprovalStore>,
        risk_table: RiskTable,
        session_id: impl Into<String>,
        turn_kind: TurnKind,
    ) -> Self {
        Self {
            store,
            risk_table: Arc::new(risk_table),
            session_id: session_id.into(),
            turn_kind,
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn store(&self) -> &Arc<ApprovalStore> {
        &self.store
    }
}

/// The eight-phase bundle the approval module mounts. `pre_turn` opens the
/// policy turn (expire + carry), `pre_chat` merges redeemed rounds into the
/// provider-bound history, `pre_tool` is the single gate, and `after_turn`
/// clears unredeemed carried records.
pub fn approval_phase_hooks(runtime: ApprovalRuntime) -> PhaseHooks<'static> {
    let ApprovalRuntime {
        store,
        risk_table,
        session_id,
        turn_kind,
        epoch,
    } = runtime;
    let mut hooks = PhaseHooks::default();

    // pre_turn: begin the policy turn (expire + carry), advance the run epoch.
    {
        let store = Arc::clone(&store);
        let session_id = session_id.clone();
        let epoch = Arc::clone(&epoch);
        hooks.pre_turn.push(PreTurn(Box::new(move |_spec, _state| {
            epoch.fetch_add(1, Ordering::SeqCst);
            let _ = store.begin_turn(&session_id);
            Ok(HookAction::Continue)
        })));
    }

    // pre_chat: fold redeemed rounds and rewrite unredeemed guidance on the
    // provider-bound copy of history (prompt injection).
    {
        let store = Arc::clone(&store);
        let session_id = session_id.clone();
        hooks.pre_chat.push(PreChat(Box::new(move |_spec, state| {
            let live = LiveApprovals::collect(&store, &session_id);
            state.messages = merge_approval_rounds(&state.messages, live.ids());
            Ok(HookAction::Continue)
        })));
    }

    // pre_tool: the single gate. The last decision wins (the SDK's own
    // ToolCall emitter runs first and returns Execute).
    {
        let store = Arc::clone(&store);
        let risk_table = Arc::clone(&risk_table);
        let session_id = session_id.clone();
        hooks
            .pre_tool
            .push(PreTool(Box::new(move |_spec, state, index| {
                let Some(call) = state
                    .messages
                    .last()
                    .and_then(|m| m.tool_calls().get(index))
                    .cloned()
                else {
                    return Ok(ToolHookAction::Execute);
                };
                let run_id = format!("{}:{}", session_id, epoch.load(Ordering::SeqCst));
                let env = GateEnv {
                    session_id: &session_id,
                    run_id: &run_id,
                    turn_kind,
                };
                let mut redeemed = Vec::new();
                let decision = decide(&store, &risk_table, &env, &call, &mut redeemed);
                if !redeemed.is_empty() {
                    let mut acc = state
                        .extensions
                        .remove::<RedeemedApprovals>()
                        .unwrap_or_default();
                    acc.0.extend(redeemed);
                    state.extensions.insert(acc);
                }
                match decision {
                    GateDecision::Execute => Ok(ToolHookAction::Execute),
                    GateDecision::Refuse { result } => {
                        Ok(ToolHookAction::Skip { result: Ok(result) })
                    }
                    GateDecision::Pending { result, .. } => {
                        // An Ask ends the turn immediately. Stage the
                        // human-readable explanation plus the owner-facing
                        // pending list as one user message; its approval marker
                        // keeps the round pin-protected. Abort before the batch
                        // dispatches or another provider request can start.
                        // The kernel strips the unanswered tool call on abort,
                        // so history stays call/result-paired.
                        let explanation =
                            format!("{result}\n\n{}", store.pending_list_text(&session_id));
                        state.stage_user_message(explanation);
                        state.extensions.insert(ApprovalAskAbort);
                        Ok(ToolHookAction::Abort { reason: result })
                    }
                }
            })));
    }

    // after_turn: clear carried records that were never redeemed.
    {
        let store = Arc::clone(&store);
        let session_id = session_id.clone();
        hooks
            .after_turn
            .push(AfterTurn(Box::new(move |_spec, _state, _stop| {
                let _ = store.end_turn(&session_id);
                Ok(())
            })));
    }

    hooks
}

/// Mount approval on a [`BotPreset`] through its typed builder. The default
/// bundle (governance, rollback, pipeline) is untouched; code presets never
/// call this builder.
pub fn approval_bot_preset(base: BotPreset, runtime: ApprovalRuntime) -> BotPreset {
    base.with_approval(runtime)
}
