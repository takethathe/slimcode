//! Behavioral tests for the opt-in approval module (ADR-0038 D6).
//!
//! Everything is observed through the module's public API: the store's
//! pending lifecycle, the gate's decisions, the history merge / pin rules,
//! and the hooks a host mounts through `BotPreset::with_extra_hooks`. The
//! `Tool` trait carries no risk metadata — the host supplies the risk table
//! here, exactly as a real host would.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use slimcode_app::approval::{
    ApprovalConfig, ApprovalRuntime, ApprovalStore, ControlLevel, GateDecision, GateEnv,
    LevelControls, LiveApprovals, PendingApproval, RiskLevel, RiskTable, TurnKind,
    UNREDEEMED_TEXT_PREFIX, VETOED_TEXT_PREFIX, approval_bot_preset, approval_phase_hooks,
    args_hash, denied_text, is_live_pin, merge_approval_rounds, pending_guidance_text,
    take_redeemed, unattended_denied_text, user_boundary_before, vetoed_text,
};
use slimcode_app::preset::BotPreset;
use slimcode_app::{
    AfterTurn, AgentEvent, AgentMessage, CancelToken, Delta, FinishReason, PhaseHooks, Provider,
    ProviderConfig, Role, RunConfig, StopReason, TokenUsage, Tool, ToolCall, ToolHookAction,
};
use slimcode_core::agent::AgentRunner;

// ---- config / store lifecycle ------------------------------------------------

#[test]
fn level_defaults_ask_only_exec_and_external_send() {
    let levels = LevelControls::default();
    assert_eq!(levels.control(RiskLevel::ReadOnly), ControlLevel::Allow);
    assert_eq!(
        levels.control(RiskLevel::WorkspaceWrite),
        ControlLevel::Allow
    );
    assert_eq!(levels.control(RiskLevel::Exec), ControlLevel::Ask);
    assert_eq!(
        levels.control(RiskLevel::NetworkEgress),
        ControlLevel::Allow
    );
    assert_eq!(levels.control(RiskLevel::ExternalSend), ControlLevel::Ask);
}

#[test]
fn config_clamps_ttl_and_a_per_tool_override_beats_the_level_default() {
    let mut config = ApprovalConfig::default();
    assert_eq!(config.timeout_seconds, 30 * 60);
    config.timeout_seconds = 0;
    config.clamp();
    assert_eq!(config.timeout_seconds, 30 * 60);
    config.timeout_seconds = 99 * 60 * 60;
    config.clamp();
    assert_eq!(config.timeout_seconds, 24 * 60 * 60);

    config.tools.insert("shell".into(), ControlLevel::Deny);
    assert_eq!(
        config.control_for("shell", RiskLevel::Exec),
        ControlLevel::Deny
    );
    assert_eq!(
        config.control_for("other", RiskLevel::Exec),
        ControlLevel::Ask
    );
}

fn record(id: &str, tool: &str, args: serde_json::Value, created_ms: u64) -> PendingApproval {
    PendingApproval {
        approval_id: id.into(),
        session_id: "s1".into(),
        run_id: "s1:1".into(),
        tool: tool.into(),
        args: args.clone(),
        args_hash: args_hash(&args),
        risk: RiskLevel::Exec,
        created_ms,
    }
}

#[test]
fn pending_propose_dedupes_the_same_tool_and_args_hash() {
    let store = ApprovalStore::with_clock(ApprovalConfig::default(), Arc::new(|| 1_000));
    let first = store.propose(record("appr-1", "shell", json!({"cmd": "x"}), 1_000));
    let second = store.propose(record("appr-2", "shell", json!({"cmd": "x"}), 1_100));
    assert_eq!(first.approval_id, second.approval_id);
    assert_eq!(store.pending_for("s1").len(), 1);
    assert_eq!(store.pending_for("s1")[0].approval_id, "appr-1");
}

#[test]
fn begin_turn_expires_past_ttl_records() {
    let now = Arc::new(AtomicUsize::new(1_000));
    let clock = {
        let now = now.clone();
        Arc::new(move || now.load(Ordering::SeqCst) as u64)
    };
    let store = ApprovalStore::with_clock(ApprovalConfig::default(), clock);
    store.propose(record("fresh", "shell", json!({"n": 1}), 1_000));
    store.propose(record("stale", "shell", json!({"n": 2}), 900));

    // TTL is 30 minutes; now advances so `stale` (900) is older than the TTL
    // but `fresh` (1000) is still within it.
    now.store(900 + 30 * 60 * 1000 + 1, Ordering::SeqCst);
    let expired = store.begin_turn("s1");
    assert_eq!(expired.len(), 1, "only the stale proposal crossed the TTL");
    assert_eq!(expired[0].approval_id, "stale");
    assert_eq!(store.pending_for("s1").len(), 1);
    assert_eq!(store.pending_for("s1")[0].approval_id, "fresh");
}

#[test]
fn redemption_only_matches_carried_same_tool_same_args() {
    let store = ApprovalStore::with_clock(ApprovalConfig::default(), Arc::new(|| 1_000));
    store.propose(record("appr-ok", "shell", json!({"cmd": "ok"}), 1_000));
    // Proposed during this turn: cannot redeem itself.
    assert!(
        store
            .matching("s1", "shell", &args_hash(&json!({"cmd": "ok"})))
            .is_none()
    );
    store.begin_turn("s1");
    assert_eq!(
        store
            .matching("s1", "shell", &args_hash(&json!({"cmd": "ok"})))
            .map(|r| r.approval_id),
        Some("appr-ok".to_string())
    );
    // A different hash is a veto; a different tool has no claim.
    assert_eq!(
        store
            .mismatching("s1", "shell", &args_hash(&json!({"cmd": "bad"})))
            .len(),
        1
    );
    assert!(
        store
            .matching("s1", "publish", &args_hash(&json!({"cmd": "ok"})))
            .is_none()
    );
    assert!(store.take("s1", "appr-ok").is_some());
    assert!(
        store
            .matching("s1", "shell", &args_hash(&json!({"cmd": "ok"})))
            .is_none()
    );
}

#[test]
fn end_turn_clears_unredeemed_carried_but_keeps_next_turn_proposals() {
    let store = ApprovalStore::with_clock(ApprovalConfig::default(), Arc::new(|| 1_000));
    store.propose(record("carried", "shell", json!({"n": 1}), 1_000));
    store.begin_turn("s1");
    store.propose(record("this-turn", "shell", json!({"n": 2}), 1_000));
    let cleared = store.end_turn("s1");
    assert_eq!(cleared.len(), 1);
    assert_eq!(cleared[0].approval_id, "carried");
    assert_eq!(store.pending_for("s1").len(), 1);
    assert_eq!(store.pending_for("s1")[0].approval_id, "this-turn");
}

// ---- gate decisions ----------------------------------------------------------

fn env(attended: bool) -> GateEnv<'static> {
    GateEnv {
        session_id: "s1",
        run_id: "s1:1",
        turn_kind: if attended {
            TurnKind::Attended
        } else {
            TurnKind::Unattended
        },
    }
}

fn call(tool: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "tc-1".into(),
        name: tool.into(),
        arguments: args.to_string(),
    }
}

fn risk_table() -> RiskTable {
    let mut table = RiskTable::new();
    table.insert("shell".into(), RiskLevel::Exec);
    table.insert("publish".into(), RiskLevel::ExternalSend);
    table
}

#[test]
fn gate_allow_executes_deny_refuses_unattended_ask_denies_without_a_record() {
    let store = ApprovalStore::new(ApprovalConfig::default());
    let table = risk_table();
    let mut redeemed = Vec::new();

    // A tool absent from the host risk table is ungated.
    assert!(matches!(
        slimcode_app::approval::decide(
            &store,
            &table,
            &env(true),
            &call("read", json!({})),
            &mut redeemed
        ),
        GateDecision::Execute
    ));

    // Per-tool Deny refuses with a model-readable reason and no pending.
    let mut deny_config = ApprovalConfig::default();
    deny_config.tools.insert("shell".into(), ControlLevel::Deny);
    let deny_store = ApprovalStore::new(deny_config);
    match slimcode_app::approval::decide(
        &deny_store,
        &table,
        &env(true),
        &call("shell", json!({"cmd": "rm"})),
        &mut redeemed,
    ) {
        GateDecision::Refuse { result } => {
            assert_eq!(result, denied_text("shell", RiskLevel::Exec));
            assert!(result.contains("DENIED") && result.contains("shell"));
        }
        other => panic!("expected Refuse, got {other:?}"),
    }
    assert!(!deny_store.has_pending("s1"));

    // Unattended Ask is refused in place and writes no pending.
    match slimcode_app::approval::decide(
        &store,
        &table,
        &env(false),
        &call("shell", json!({"cmd": "x"})),
        &mut redeemed,
    ) {
        GateDecision::Refuse { result } => {
            assert_eq!(
                result,
                unattended_denied_text("shell", RiskLevel::Exec, TurnKind::Unattended)
            );
            assert!(result.contains("needs owner authorization"));
        }
        other => panic!("expected Refuse, got {other:?}"),
    }
    assert!(!store.has_pending("s1"));
}

#[test]
fn gate_ask_proposes_then_redeems_or_vetoes() {
    let store = ApprovalStore::with_clock(ApprovalConfig::default(), Arc::new(|| 1_000));
    let table = risk_table();
    let mut redeemed = Vec::new();

    match slimcode_app::approval::decide(
        &store,
        &table,
        &env(true),
        &call("shell", json!({"cmd": "deploy"})),
        &mut redeemed,
    ) {
        GateDecision::Pending {
            result,
            approval_id,
        } => {
            assert!(result.contains("NOT EXECUTED") && result.contains("deploy"));
            assert_eq!(result, pending_guidance_text(&store.pending_for("s1")[0]));
            assert_eq!(approval_id, store.pending_for("s1")[0].approval_id);
        }
        other => panic!("expected Pending, got {other:?}"),
    }
    assert!(redeemed.is_empty());

    store.begin_turn("s1");
    assert!(matches!(
        slimcode_app::approval::decide(
            &store,
            &table,
            &env(true),
            &call("shell", json!({"cmd": "deploy"})),
            &mut redeemed,
        ),
        GateDecision::Execute
    ));
    assert_eq!(redeemed.len(), 1);
    assert!(
        !store.has_pending("s1"),
        "a redeemed approval is consumed once"
    );

    // A mismatching replay of a fresh proposal is vetoed.
    store.propose(record("appr-safe", "shell", json!({"cmd": "safe"}), 1_000));
    store.begin_turn("s1");
    match slimcode_app::approval::decide(
        &store,
        &table,
        &env(true),
        &call("shell", json!({"cmd": "evil"})),
        &mut redeemed,
    ) {
        GateDecision::Refuse { result } => {
            assert_eq!(result, vetoed_text("shell", "appr-safe"));
            assert!(result.contains(VETOED_TEXT_PREFIX));
        }
        other => panic!("expected Refuse, got {other:?}"),
    }
    assert_eq!(redeemed.len(), 1, "a veto redeems nothing");
    assert!(!store.has_pending("s1"));
}

// ---- history merge + pin protection -----------------------------------------

fn assistant_with(id: &str, name: &str, args: &serde_json::Value) -> AgentMessage {
    let mut message = AgentMessage::text(Role::Assistant, "");
    message.llm_mut().unwrap().tool_calls = vec![ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args.to_string(),
    }];
    message
}

fn tool_result(id: &str, text: &str) -> AgentMessage {
    AgentMessage::tool_result(id, text)
}

#[test]
fn merge_folds_a_redeemed_round_and_rewrites_an_unredeemed_one() {
    let args = json!({"cmd": "deploy"});
    let guidance = pending_guidance_text(&record("appr-r", "shell", args.clone(), 1_000));
    let messages = vec![
        AgentMessage::text(Role::User, "deploy it"),
        assistant_with("call-1", "shell", &args),
        tool_result("call-1", &guidance), // approval-marked guidance
        AgentMessage::text(Role::User, "approved"),
        assistant_with("call-2", "shell", &args), // the replay
        tool_result("call-2", "ran deploy"),
    ];
    let live = LiveApprovals::empty(); // record no longer pending -> redeemed
    let merged = merge_approval_rounds(&messages, live.ids());
    let texts: Vec<String> = merged.iter().map(|m| m.text_content()).collect();
    assert!(
        texts.contains(&"ran deploy".to_string()),
        "real result takes the original slot: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains(UNREDEEMED_TEXT_PREFIX)),
        "no dangling guidance: {texts:?}"
    );
    assert_eq!(
        merged.iter().filter(|m| !m.tool_calls().is_empty()).count(),
        1
    );
    assert_eq!(
        merged.iter().filter(|m| m.tool_call_id().is_some()).count(),
        1
    );

    // Without a replay the guidance is rewritten, never deleted (no dangling call).
    let alone = vec![
        AgentMessage::text(Role::User, "deploy it"),
        assistant_with("call-1", "shell", &args),
        tool_result("call-1", &guidance),
    ];
    let rewritten = merge_approval_rounds(&alone, live.ids());
    assert_eq!(rewritten.len(), 3);
    assert!(rewritten[2].text_content().contains(UNREDEEMED_TEXT_PREFIX));
}

#[test]
fn live_approvals_pin_the_turn_and_clamp_a_summary_boundary() {
    let id = "appr-live";
    let args = json!({"cmd": "deploy"});
    let guidance = pending_guidance_text(&record(id, "shell", args.clone(), 1_000));
    let messages = vec![
        AgentMessage::text(Role::User, "old turn"),
        AgentMessage::text(Role::Assistant, "old answer"),
        AgentMessage::text(Role::User, "deploy it"),
        assistant_with("call-1", "shell", &args),
        tool_result("call-1", &guidance),
        AgentMessage::text(Role::Assistant, "waiting"),
    ];
    let live = LiveApprovals::from_ids([id.to_string()]);
    assert!(is_live_pin(&messages[4], live.ids()));
    assert!(!is_live_pin(&messages[1], live.ids()));
    assert_eq!(live.protect_start(&messages), Some(2));
    assert_eq!(live.clamp_boundary(&messages, 0, 6), Some(2));
    assert_eq!(user_boundary_before(&messages, 0, 4), Some(2));
    assert_eq!(LiveApprovals::empty().protect_start(&messages), None);
    assert_eq!(
        LiveApprovals::empty().clamp_boundary(&messages, 0, 6),
        Some(6)
    );
}

// ---- hooks mounted through the extension seam --------------------------------

struct Scripted {
    calls: usize,
    args: serde_json::Value,
}

impl Provider for Scripted {
    fn chat(
        &mut self,
        _messages: &[slimcode_app::Message],
        _tools: &[slimcode_app::ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.calls += 1;
        if self.calls == 1 {
            on_delta(Delta::ToolCallStart {
                index: 0,
                id: "tc-1".into(),
                name: "shell".into(),
            })?;
            on_delta(Delta::ToolCallArgs {
                index: 0,
                fragment: self.args.to_string(),
            })?;
            on_delta(Delta::Done(FinishReason::ToolCalls))?;
        } else {
            on_delta(Delta::Text("done".into()))?;
            on_delta(Delta::Done(FinishReason::Stop))?;
        }
        Ok(None)
    }
}

fn noop_sink(_: AgentEvent) -> Result<(), String> {
    Ok(())
}

fn runtime(config: ApprovalConfig, table: RiskTable, attended: bool) -> ApprovalRuntime {
    ApprovalRuntime::new(
        config,
        table,
        "s1",
        if attended {
            TurnKind::Attended
        } else {
            TurnKind::Unattended
        },
    )
}

/// Run one turn through `AgentRunner` with the phase bundle under test. Returns
/// the resulting history, the stop reason, and the tool-run count.
fn run_turn(
    mut phases: PhaseHooks<'static>,
    args: serde_json::Value,
    runs: Arc<AtomicUsize>,
) -> (Vec<AgentMessage>, StopReason, usize) {
    let counter = runs.clone();
    let tool = Tool::new("shell", "shell", json!({}), move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok("executed".into())
    });
    let tools = [tool];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let cancel = CancelToken::new();
    let mut sink = noop_sink;
    let mut runner = AgentRunner::new(&tools, RunConfig::default(), &config, &cancel, &mut sink);
    runner.phases = std::mem::take(&mut phases);
    let system = slimcode_app::Message::text(Role::System, "sys");
    let history = vec![AgentMessage::text(Role::User, "go")];
    let mut provider = Scripted { calls: 0, args };
    let (messages, stop) = runner.run(&mut provider, &system, history).unwrap();
    (messages, stop, runs.load(Ordering::SeqCst))
}

#[test]
fn hooks_execute_allow_and_deny_without_running_the_tool() {
    // An explicit Allow override makes the Exec-class tool run ungated.
    let mut allow_config = ApprovalConfig::default();
    allow_config
        .tools
        .insert("shell".into(), ControlLevel::Allow);
    let runs = Arc::new(AtomicUsize::new(0));
    let hooks = approval_phase_hooks(runtime(allow_config, risk_table(), true));
    let (messages, stop, count) = run_turn(hooks, json!({"cmd": "read"}), runs);
    assert_eq!(stop, StopReason::Completed);
    assert_eq!(count, 1, "Allow executes the tool");
    assert!(
        messages
            .iter()
            .any(|m| m.text_content().contains("executed"))
    );

    let mut config = ApprovalConfig::default();
    config.tools.insert("shell".into(), ControlLevel::Deny);
    let runs = Arc::new(AtomicUsize::new(0));
    let hooks = approval_phase_hooks(runtime(config, risk_table(), true));
    let (messages, _, count) = run_turn(hooks, json!({"cmd": "rm"}), runs);
    assert_eq!(count, 0, "Deny never runs the tool");
    assert!(messages.iter().any(|m| m.text_content().contains("DENIED")));
}

#[test]
fn ask_stages_pending_list_and_a_later_call_redeems_via_the_extension() {
    let store = Arc::new(ApprovalStore::with_clock(
        ApprovalConfig::default(),
        Arc::new(|| 1_000),
    ));
    let rt = ApprovalRuntime::from_store(store.clone(), risk_table(), "s1", TurnKind::Attended);

    // Ask: propose + guidance + staged pending list.
    let runs = Arc::new(AtomicUsize::new(0));
    let (messages, _, count) = run_turn(
        approval_phase_hooks(rt.clone()),
        json!({"cmd": "deploy"}),
        runs,
    );
    assert_eq!(count, 0, "Ask never runs the tool");
    assert!(
        messages
            .iter()
            .any(|m| m.text_content().contains("NOT EXECUTED"))
    );
    assert!(
        messages
            .iter()
            .any(|m| m.text_content().contains("Pending approval"))
    );
    assert_eq!(store.pending_for("s1").len(), 1);

    // Redemption is recorded into an extension the SDK drains to emit the
    // ApprovalRedeemed event. Capture it with an after_turn hook at the seam.
    store.begin_turn("s1");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let mut phases = approval_phase_hooks(rt);
    phases
        .after_turn
        .push(AfterTurn(Box::new(move |_spec, state, _stop| {
            *capture.lock().unwrap() = take_redeemed(state);
            Ok(())
        })));
    let runs = Arc::new(AtomicUsize::new(0));
    let (_, _, count) = run_turn(phases, json!({"cmd": "deploy"}), runs);
    assert_eq!(count, 1, "the redeemed tool executes");
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "one redemption surfaced to the SDK"
    );
    assert!(!store.has_pending("s1"));
}

#[test]
fn unattended_ask_denies_without_writing_pending() {
    let store = Arc::new(ApprovalStore::new(ApprovalConfig::default()));
    let rt = ApprovalRuntime::from_store(store.clone(), risk_table(), "s1", TurnKind::Unattended);
    let runs = Arc::new(AtomicUsize::new(0));
    let (messages, _, count) = run_turn(approval_phase_hooks(rt), json!({"cmd": "deploy"}), runs);
    assert_eq!(count, 0);
    assert!(
        messages
            .iter()
            .any(|m| m.text_content().contains("needs owner authorization"))
    );
    assert!(!store.has_pending("s1"));
}

#[test]
fn approval_bot_preset_mounts_hooks_without_editing_the_default_bundle() {
    let rt = runtime(ApprovalConfig::default(), risk_table(), true);
    let preset = approval_bot_preset(BotPreset::default(), rt);
    // The shipped defaults stay enabled; approval rides the extra seam.
    assert!(preset.governance_enabled());
    assert!(preset.rollback_enabled());
    let _hooks = preset.phase_hooks();
    let _decision: ToolHookAction = ToolHookAction::Execute;
    let _stop = StopReason::Completed;
}
