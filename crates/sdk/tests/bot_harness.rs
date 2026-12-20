//! A bot host depends on `slimcode-sdk` alone (ADR-0038 D3): the app-layer
//! harness components are curated through the SDK surface, so a host can build
//! a bot turn (preset, governance anchor, consolidation, bot session and
//! context) without a second `slimcode-app` dependency.

use crate::common::*;

use slimcode_sdk::{
    AgentSessionOptions, BotContextInput, BotMessage, BotPreset, BotSession, BotSessionStore,
    CancelToken, ConsolidationOutcome, Preset, PressureAnchor, Provider, ProviderConfig, SdkEvent,
    StopReason, TurnKind, apply_consolidation, consolidate, create_agent_session,
    governance_pre_chat, should_consolidate,
};

type ConsolidateFn = fn(
    &[BotMessage],
    &mut Box<dyn Provider + Send>,
    &ProviderConfig,
    &CancelToken,
    &PressureAnchor,
    Option<&str>,
    usize,
    bool,
) -> Result<Option<ConsolidationOutcome>, String>;

type ApplyFn = fn(
    &mut BotSession,
    &BotSessionStore,
    &mut dyn FnMut(&str) -> Result<(), String>,
    ConsolidationOutcome,
) -> Result<(), String>;

#[test]
fn sdk_reexports_the_bot_harness_components() {
    let preset = BotPreset::new(16_000);
    assert!(preset.governance_enabled());
    assert!(preset.rollback_enabled());
    // The Engine's preset surface names the shipped bot bundle.
    let _preset = Preset::Bot(preset);

    let anchor = PressureAnchor::new(8_000);
    assert!(anchor.limits().max_messages > 0);
    let _hook = governance_pre_chat(
        anchor,
        std::sync::Arc::new(|_call_id: &str, _content: &str| Some("persisted".to_string())),
    );

    let store = BotSessionStore::new("sessions");
    let session = BotSession::new("cli:default");
    assert!(store.session_path(session.id()).is_ok());
}

#[test]
fn sdk_reexports_consolidation_and_context_assembly() {
    let messages = vec![
        slimcode_sdk::BotMessage::user("hi"),
        slimcode_sdk::BotMessage::assistant(Some("hello".into()), None),
    ];
    assert!(!should_consolidate(&messages, &PressureAnchor::new(2_000)));
    // The component functions are nameable through the SDK surface even when
    // a host does not call them in this test.
    let _consolidate: ConsolidateFn = consolidate;
    let _apply: ApplyFn = apply_consolidation;

    let context = BotContextInput::new("base")
        .with_bootstrap(["BOOT"])
        .with_memory_document("user", "pref")
        .with_runtime_context(["cli:default"])
        .build(vec![], "go");
    assert!(context.system.text_content().contains("BOOT"));
}

#[test]
fn a_bot_preset_session_emits_the_lifecycle_events() {
    let (_guard, _home, cwd) = test_env("bot_preset_lifecycle");
    let provider = FakeProvider::new(vec![
        vec![
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_bot_preset(BotPreset::default())
            .with_turn_kind(TurnKind::Unattended),
    )
    .expect("create_agent_session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());

    assert_eq!(session.prompt("go"), Ok(StopReason::Completed));
    let events = recorder.events();
    for wanted in [
        "task_started",
        "pre_iteration",
        "post_iteration",
        "task_completed",
        "turn_finished",
    ] {
        let found = match wanted {
            "task_started" => events
                .iter()
                .any(|event| matches!(event, SdkEvent::TaskStarted { .. })),
            "pre_iteration" => events
                .iter()
                .any(|event| matches!(event, SdkEvent::PreIteration { .. })),
            "post_iteration" => events
                .iter()
                .any(|event| matches!(event, SdkEvent::PostIteration { .. })),
            "task_completed" => events
                .iter()
                .any(|event| matches!(event, SdkEvent::TaskCompleted { .. })),
            "turn_finished" => events
                .iter()
                .any(|event| matches!(event, SdkEvent::TurnFinished { .. })),
            _ => false,
        };
        assert!(found, "missing lifecycle event {wanted}");
    }
}
