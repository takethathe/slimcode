//! Behavioral regressions for the universal-harness review findings.
//!
//! Everything is driven through the SDK public surface with a scripted
//! provider and fake tools: provider-failure routing, turn-end consolidation,
//! approval pin protection, Ask turn termination and the extension-map naming.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use slimcode_sdk::approval::{
    ApprovalConfig, ApprovalRuntime, ApprovalStore, LiveApprovals, RiskLevel, RiskTable,
    approval_bot_preset,
};
use slimcode_sdk::{
    AgentSessionOptions, BotPreset, BotSession, BotSessionStore, CancelToken, ConsolidationPin,
    ConsolidationTurnEnd, Delta, EventExtensions, Provider, ProviderConfig, ProviderError,
    ProviderFailureRouter, SdkEvent, StopReason, TokenUsage, Tool, ToolSpec, TurnKind,
    create_agent_session,
};

use crate::common::{Recorder, done_stop, done_tools, tc_args, tc_start, test_env, text};

const BOT_ID: &str = "cli:review";

struct Scripted {
    batches: Vec<Vec<Delta>>,
    calls: usize,
}

impl Scripted {
    fn new(batches: Vec<Vec<Delta>>) -> Self {
        Self { batches, calls: 0 }
    }
}

impl Provider for Scripted {
    fn chat(
        &mut self,
        _messages: &[slimcode_sdk::Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        let batch = self.batches.get(self.calls).cloned().unwrap_or_default();
        self.calls += 1;
        for delta in batch {
            on_delta(delta)?;
        }
        Ok(Some(TokenUsage::default()))
    }
}

struct Failing {
    message: String,
}

impl Provider for Failing {
    fn chat(
        &mut self,
        _messages: &[slimcode_sdk::Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        _on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        Err(self.message.clone())
    }
}

fn options_with_provider(
    cwd: &std::path::Path,
    provider: Box<dyn Provider + Send>,
) -> AgentSessionOptions {
    AgentSessionOptions::new(Some(cwd.to_path_buf()))
        .with_api_key("sk-test")
        .with_base_url("https://example.invalid/v1")
        .with_model("m")
        .with_provider(provider)
        .with_tools(vec![])
}

fn run_failure(message: &str) -> (usize, usize) {
    let (_guard, _home, cwd) = test_env("review_failure_route");
    let alerts = Arc::new(AtomicUsize::new(0));
    let reliefs = Arc::new(AtomicUsize::new(0));
    let a = Arc::clone(&alerts);
    let r = Arc::clone(&reliefs);
    let router = ProviderFailureRouter::new()
        .with_alert(move |_: &ProviderError| {
            a.fetch_add(1, Ordering::SeqCst);
        })
        .with_relieve(move |_: &ProviderError| {
            r.fetch_add(1, Ordering::SeqCst);
        });
    let session = create_agent_session(
        options_with_provider(
            &cwd,
            Box::new(Failing {
                message: message.to_string(),
            }),
        )
        .with_bot_preset(BotPreset::default().with_failure_router(router)),
    )
    .expect("session");
    assert!(session.prompt("go").is_err());
    (
        alerts.load(Ordering::SeqCst),
        reliefs.load(Ordering::SeqCst),
    )
}

#[test]
fn bot_preset_routes_provider_failures_on_the_sdk_runtime_path() {
    assert_eq!(
        run_failure("Bailian API error 401: {\"error\":{\"message\":\"bad key\"}}"),
        (1, 0)
    );
    assert_eq!(
        run_failure(
            "Bailian API error 400: {\"error\":{\"message\":\"too long\",\"code\":\"context_length_exceeded\"}}"
        ),
        (0, 1)
    );
    assert_eq!(run_failure("provider exploded"), (0, 0));
}

fn consolidation_components(
    dir: &std::path::Path,
    history: Arc<Mutex<Vec<String>>>,
) -> (
    ConsolidationTurnEnd,
    BotSessionStore,
    Arc<Mutex<BotSession>>,
) {
    let store = BotSessionStore::new(dir.join("sessions"));
    let session = Arc::new(Mutex::new(BotSession::new(BOT_ID)));
    let sink = Arc::new(move |summary: &str| {
        history.lock().unwrap().push(summary.to_string());
        Ok(())
    });
    let component = ConsolidationTurnEnd::new(
        slimcode_sdk::PressureAnchor::new(200),
        store.clone(),
        Arc::clone(&session),
        sink,
    );
    (component, store, session)
}

#[test]
fn consolidation_turn_end_writes_a_summary_evicts_history_and_records_the_cursor() {
    let (_guard, _home, cwd) = test_env("review_consolidation");
    let dir = cwd.join("bot");
    let history = Arc::new(Mutex::new(Vec::new()));
    let (component, store, bot_session) = consolidation_components(&dir, Arc::clone(&history));
    let provider = Scripted::new(vec![
        vec![text(&"answer ".repeat(120)), done_stop()],
        vec![text("## Summary\nkept"), done_stop()],
    ]);
    let session = create_agent_session(
        options_with_provider(&cwd, Box::new(provider))
            .with_bot_preset(BotPreset::default())
            .with_turn_end(component.into_turn_end()),
    )
    .expect("session");

    assert_eq!(session.prompt("a long question"), Ok(StopReason::Completed));
    assert_eq!(
        history.lock().unwrap().as_slice(),
        &["## Summary\nkept".to_string()]
    );
    assert!(bot_session.lock().unwrap().messages().is_empty());
    let reloaded = store.load(BOT_ID).expect("reload bot session");
    assert!(reloaded.meta().consolidated_lines > 0);
    assert_eq!(
        reloaded.meta().last_summary.as_deref(),
        Some("## Summary\nkept")
    );
    assert!(reloaded.messages().is_empty(), "cursor skips evicted lines");
}

fn risk_table() -> RiskTable {
    let mut table = RiskTable::new();
    table.insert("shell".into(), RiskLevel::Exec);
    table
}

fn shell_tool(runs: Arc<AtomicUsize>) -> Tool {
    Tool::new("shell", "shell", json!({}), move |_| {
        runs.fetch_add(1, Ordering::SeqCst);
        Ok("executed".into())
    })
}

#[test]
fn ask_aborts_the_turn_without_another_iteration() {
    let (_guard, _home, cwd) = test_env("review_ask_abort");
    let runs = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(ApprovalStore::new(ApprovalConfig::default()));
    let provider = Scripted::new(vec![
        vec![
            tc_start(0, "c1", "shell"),
            tc_args(0, &json!({"cmd": "deploy"}).to_string()),
            done_tools(),
        ],
        vec![text("must not run"), done_stop()],
    ]);
    let recorder = Recorder::new();
    let session = create_agent_session(
        options_with_provider(&cwd, Box::new(provider))
            .with_tools(vec![shell_tool(Arc::clone(&runs))])
            .with_bot_preset(approval_bot_preset(
                BotPreset::default(),
                ApprovalRuntime::from_store(
                    Arc::clone(&store),
                    risk_table(),
                    BOT_ID,
                    TurnKind::Attended,
                ),
            )),
    )
    .expect("session");
    let _un = session.subscribe(recorder.listener());

    assert_eq!(session.prompt("deploy"), Ok(StopReason::Completed));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(
        recorder
            .events()
            .iter()
            .any(|e| matches!(e, SdkEvent::Message { message, .. }
                if message.text_content().contains("Pending approval"))),
        "pending list and explanation must enter history"
    );
    assert!(
        !recorder
            .events()
            .iter()
            .any(|e| matches!(e, SdkEvent::Message { message, .. }
                if message.text_content().contains("must not run"))),
        "no provider iteration may follow the Ask"
    );
}

#[test]
fn a_pinned_approval_round_survives_consolidation() {
    let (_guard, _home, cwd) = test_env("review_pin_consolidation");
    let dir = cwd.join("bot");
    let approvals = Arc::new(ApprovalStore::new(ApprovalConfig::default()));
    let runs = Arc::new(AtomicUsize::new(0));
    let history = Arc::new(Mutex::new(Vec::new()));
    let (component, store, bot_session) = consolidation_components(&dir, Arc::clone(&history));
    // The host snapshots live pins at the prompt boundary; the approval
    // module legitimately clears carried records at that turn's end, before a
    // turn-end component runs.
    let live_snapshot = Arc::new(Mutex::new(LiveApprovals::empty()));
    let pinned = Arc::clone(&live_snapshot);
    let component = component.with_pin(move |messages| {
        let live = pinned.lock().unwrap().clone();
        ConsolidationPin {
            protected_prefix: 0,
            summary_end: live.clamp_boundary(messages, 0, messages.len()),
        }
    });
    let provider = Scripted::new(vec![
        vec![text("ok"), done_stop()],
        vec![
            tc_start(0, "c1", "shell"),
            tc_args(0, &json!({"cmd": "deploy"}).to_string()),
            done_tools(),
        ],
        vec![text(&"final ".repeat(160)), done_stop()],
        vec![text("## Summary\nold evicted"), done_stop()],
    ]);
    let session = create_agent_session(
        options_with_provider(&cwd, Box::new(provider))
            .with_tools(vec![shell_tool(Arc::clone(&runs))])
            .with_bot_preset(approval_bot_preset(
                BotPreset::default(),
                ApprovalRuntime::from_store(
                    Arc::clone(&approvals),
                    risk_table(),
                    BOT_ID,
                    TurnKind::Attended,
                ),
            ))
            .with_turn_end(component.into_turn_end()),
    )
    .expect("session");

    assert_eq!(session.prompt("start"), Ok(StopReason::Completed));
    assert_eq!(session.prompt("deploy"), Ok(StopReason::Completed));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    *live_snapshot.lock().unwrap() = LiveApprovals::collect(&approvals, BOT_ID);
    assert_eq!(session.prompt("continue"), Ok(StopReason::Completed));

    let reloaded = store.load(BOT_ID).expect("reload bot session");
    assert!(reloaded.meta().consolidated_lines > 0);
    assert!(
        reloaded
            .messages()
            .iter()
            .any(|m| m.approval_id().is_some()),
        "the pinned approval round must survive physical eviction"
    );
    assert!(
        session
            .messages()
            .iter()
            .any(|m| m.text_content().contains("[approval_id:")),
        "the pinned round stays in the SDK history"
    );
    assert!(
        history
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.contains("## Summary")),
        "summary was written to the history sink"
    );
    let _ = bot_session;
}

#[test]
fn event_extensions_are_set_with_the_extensions_name() {
    let (_guard, _home, cwd) = test_env("review_extensions_naming");
    let extensions = EventExtensions::from([("owner".to_string(), "bot-1".to_string())]);
    let provider = Scripted::new(vec![vec![text("done"), done_stop()]]);
    let session = create_agent_session(
        options_with_provider(&cwd, Box::new(provider))
            .with_turn_kind(TurnKind::Unattended)
            .with_extensions(extensions.clone()),
    )
    .expect("session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());
    assert_eq!(session.prompt("go"), Ok(StopReason::Completed));
    let task = recorder
        .events()
        .into_iter()
        .find_map(|e| match e {
            SdkEvent::TaskStarted { meta } => Some(meta),
            _ => None,
        })
        .expect("task started");
    assert_eq!(task.extensions, extensions);
}

struct CapturingSystem {
    system: Arc<Mutex<String>>,
}

impl Provider for CapturingSystem {
    fn chat(
        &mut self,
        messages: &[slimcode_sdk::Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        if let Some(system) = messages
            .iter()
            .find(|message| message.role == slimcode_sdk::Role::System)
        {
            *self.system.lock().unwrap() = system.text_content();
        }
        on_delta(text("ok"))?;
        on_delta(done_stop())?;
        Ok(Some(TokenUsage::default()))
    }
}

#[test]
fn bot_preset_context_assembly_builds_the_system_prompt() {
    let (_guard, _home, cwd) = test_env("review_bot_context");
    let captured = Arc::new(Mutex::new(String::new()));
    let input = slimcode_sdk::BotContextInput::new("bot base")
        .with_bootstrap(["BOOTSTRAP IDENTITY"])
        .with_memory_document("user", "USER PREF: terse")
        .with_runtime_context(["RUNTIME: feishu:oc"]);
    let session = create_agent_session(
        options_with_provider(
            &cwd,
            Box::new(CapturingSystem {
                system: Arc::clone(&captured),
            }),
        )
        .with_bot_preset(BotPreset::default().with_context(input)),
    )
    .expect("session");
    assert_eq!(session.prompt("go"), Ok(StopReason::Completed));
    let system = captured.lock().unwrap();
    assert!(system.contains("bot base"), "{system}");
    assert!(system.contains("BOOTSTRAP IDENTITY"), "{system}");
    assert!(system.contains("USER PREF: terse"), "{system}");
    assert!(system.contains("RUNTIME: feishu:oc"), "{system}");
}
