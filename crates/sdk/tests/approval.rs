//! End-to-end approval behavior through the public SDK surface (ADR-0038 D6).
//!
//! A bot host depends on `slimcode-sdk` alone: it supplies the risk table and
//! wraps a `BotPreset` with the approval module, then drives `AgentSession`
//! with a scripted provider. Assertions read the event stream and the store
//! handle — never internal loop state. The code preset never mounts approval,
//! so it never emits `ApprovalRedeemed`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use slimcode_sdk::approval::{
    ApprovalConfig, ApprovalRuntime, ApprovalStore, ControlLevel, RiskLevel, RiskTable,
    approval_bot_preset,
};
use slimcode_sdk::{
    AgentSessionOptions, BotPreset, SdkEvent, StopReason, Tool, TurnKind, create_agent_session,
};

use crate::common::{
    FakeProvider, Recorder, done_stop, done_tools, tc_args, tc_start, test_env, text,
};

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
fn sdk_reexports_the_approval_module() {
    let store = ApprovalStore::new(ApprovalConfig::default());
    let runtime =
        ApprovalRuntime::from_store(Arc::new(store), risk_table(), "bot:s1", TurnKind::Attended);
    let _preset = approval_bot_preset(BotPreset::default(), runtime);
    let _ = (RiskLevel::Exec, ControlLevel::Allow, TurnKind::Unattended);
    // Nameable through the SDK surface; the host needs no `slimcode-app` dep.
    let _: Option<fn(&ApprovalStore, &str) -> bool> = Some(ApprovalStore::has_pending);
}

#[test]
fn ask_then_replay_emits_approval_redeemed_and_executes() {
    let (_guard, _home, cwd) = test_env("approval_redeem");
    let runs = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(ApprovalStore::new(ApprovalConfig::default()));
    let runtime =
        ApprovalRuntime::from_store(store.clone(), risk_table(), "bot:s1", TurnKind::Attended);

    // Turn 1: the model asks to run `shell`; the module proposes a pending.
    let provider = FakeProvider::new(vec![
        vec![
            tc_start(0, "c1", "shell"),
            tc_args(0, &json!({"cmd": "deploy"}).to_string()),
            done_tools(),
        ],
        vec![text("queued"), done_stop()],
    ]);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("m")
            .with_provider(Box::new(provider))
            .with_tools(vec![shell_tool(runs.clone())])
            .with_bot_preset(approval_bot_preset(BotPreset::default(), runtime))
            .with_turn_kind(TurnKind::Attended),
    )
    .expect("create session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());

    assert_eq!(session.prompt("deploy it"), Ok(StopReason::Completed));
    assert_eq!(runs.load(Ordering::SeqCst), 0, "Ask does not run the tool");
    let proposed_id = store.pending_for("bot:s1")[0].approval_id.clone();
    assert!(
        !recorder
            .events()
            .iter()
            .any(|e| matches!(e, SdkEvent::ApprovalRedeemed { .. }))
    );

    // Turn 2: the same (tool, args) replays from the owner; the approval is
    // redeemed and the tool runs. A second Recorder captures the new events.
    let recorder2 = Recorder::new();
    let _un2 = session.subscribe(recorder2.listener());
    let provider2 = FakeProvider::new(vec![
        vec![
            tc_start(0, "c2", "shell"),
            tc_args(0, &json!({"cmd": "deploy"}).to_string()),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]);
    // A fresh session resumes the same in-memory store (the host owns it), so
    // the carried proposal is redeemable in the next turn.
    let session2 = create_agent_session(
        AgentSessionOptions::new(Some(cwd))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("m")
            .with_provider(Box::new(provider2))
            .with_tools(vec![shell_tool(runs.clone())])
            .with_bot_preset(approval_bot_preset(
                BotPreset::default(),
                ApprovalRuntime::from_store(
                    store.clone(),
                    risk_table(),
                    "bot:s1",
                    TurnKind::Attended,
                ),
            ))
            .with_turn_kind(TurnKind::Attended),
    )
    .expect("create session 2");
    let _un3 = session2.subscribe(recorder2.listener());
    assert_eq!(session2.prompt("approved"), Ok(StopReason::Completed));
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the redeemed tool executes");
    let redeemed: Vec<String> = recorder2
        .events()
        .iter()
        .filter_map(|e| match e {
            SdkEvent::ApprovalRedeemed { approval_id, .. } => Some(approval_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        redeemed.len(),
        1,
        "one ApprovalRedeemed event: {redeemed:?}"
    );
    assert_eq!(
        redeemed[0], proposed_id,
        "the redeemed id is the proposed one"
    );
    assert!(!store.has_pending("bot:s1"), "the approval was consumed");
}

#[test]
fn unattended_ask_denies_without_pending_or_event() {
    let (_guard, _home, cwd) = test_env("approval_unattended");
    let runs = Arc::new(AtomicUsize::new(0));
    let store = Arc::new(ApprovalStore::new(ApprovalConfig::default()));
    let provider = FakeProvider::new(vec![
        vec![
            tc_start(0, "c1", "shell"),
            tc_args(0, &json!({"cmd": "deploy"}).to_string()),
            done_tools(),
        ],
        vec![text("denied"), done_stop()],
    ]);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("m")
            .with_provider(Box::new(provider))
            .with_tools(vec![shell_tool(runs.clone())])
            .with_bot_preset(approval_bot_preset(
                BotPreset::default(),
                ApprovalRuntime::from_store(
                    store.clone(),
                    risk_table(),
                    "bot:s1",
                    TurnKind::Unattended,
                ),
            ))
            .with_turn_kind(TurnKind::Unattended),
    )
    .expect("create session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());

    assert_eq!(session.prompt("deploy"), Ok(StopReason::Completed));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(!store.has_pending("bot:s1"));
    assert!(
        !recorder
            .events()
            .iter()
            .any(|e| matches!(e, SdkEvent::ApprovalRedeemed { .. }))
    );
    let denied = recorder.events().iter().any(|e| match e {
        SdkEvent::Message { message, .. } => {
            message.text_content().contains("needs owner authorization")
        }
        _ => false,
    });
    assert!(denied, "the model sees the unattended denial");
}

#[test]
fn code_preset_never_mounts_approval() {
    let (_guard, _home, cwd) = test_env("approval_code_preset");
    let runs = Arc::new(AtomicUsize::new(0));
    let provider = FakeProvider::new(vec![
        vec![
            tc_start(0, "c1", "shell"),
            tc_args(0, &json!({"cmd": "x"}).to_string()),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("m")
            .with_provider(Box::new(provider))
            .with_tools(vec![shell_tool(runs.clone())]),
    )
    .expect("create session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());
    assert_eq!(session.prompt("go"), Ok(StopReason::Completed));
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "code preset runs the tool ungated"
    );
    assert!(
        !recorder
            .events()
            .iter()
            .any(|e| matches!(e, SdkEvent::ApprovalRedeemed { .. }))
    );
}
