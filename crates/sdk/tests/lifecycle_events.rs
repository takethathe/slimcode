//! ADR-0039 ticket 01: the additive semantic lifecycle events on `SdkEvent`.
//!
//! A code-preset turn must expose the same lifecycle vocabulary a bot host
//! needs, with one `run_id`, one `turn_kind` and the host's extension map on
//! every event. The pre-existing `Display` / `Message` / `TurnFinished` /
//! `Compacted` stream keeps its relative order, and channel-side status
//! notifications stay in the host (they are not SDK events).

use crate::common::*;

use slimcode_sdk::{
    AgentSessionOptions, EventExtensions, SdkEvent, StopReason, TurnKind, create_agent_session,
};

/// Every lifecycle variant's generic metadata, extracted for assertions.
fn meta(event: &SdkEvent) -> Option<(&str, TurnKind, &EventExtensions)> {
    let meta = match event {
        SdkEvent::TaskStarted { meta }
        | SdkEvent::TaskCompleted { meta, .. }
        | SdkEvent::TaskFailed { meta, .. }
        | SdkEvent::PreIteration { meta, .. }
        | SdkEvent::PostIteration { meta, .. }
        | SdkEvent::AssistantMessage { meta, .. }
        | SdkEvent::ToolCall { meta, .. }
        | SdkEvent::ToolResult { meta, .. }
        | SdkEvent::ApprovalRedeemed { meta, .. } => meta,
        _ => return None,
    };
    Some((meta.run_id.as_str(), meta.turn_kind, &meta.extensions))
}

fn lifecycle_kind(event: &SdkEvent) -> Option<&'static str> {
    Some(match event {
        SdkEvent::TaskStarted { .. } => "task_started",
        SdkEvent::TaskCompleted { .. } => "task_completed",
        SdkEvent::TaskFailed { .. } => "task_failed",
        SdkEvent::PreIteration { .. } => "pre_iteration",
        SdkEvent::PostIteration { .. } => "post_iteration",
        SdkEvent::AssistantMessage { .. } => "assistant_message",
        SdkEvent::ToolCall { .. } => "tool_call",
        SdkEvent::ToolResult { .. } => "tool_result",
        SdkEvent::ApprovalRedeemed { .. } => "approval_redeemed",
        _ => return None,
    })
}

fn is_legacy(event: &SdkEvent) -> bool {
    matches!(
        event,
        SdkEvent::Display(_)
            | SdkEvent::Message { .. }
            | SdkEvent::TurnFinished { .. }
            | SdkEvent::Compacted { .. }
    )
}

/// A tool turn carries the whole lifecycle sequence in order, and every
/// lifecycle event carries the same run identity and host extension map.
#[test]
fn a_code_preset_turn_emits_lifecycle_events_with_run_metadata() {
    let (_guard, _home, cwd) = test_env("lifecycle_events");
    let provider = FakeProvider::new(vec![
        vec![
            text("checking "),
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]);
    let extensions = EventExtensions::from([
        ("owner".to_string(), "bot-1".to_string()),
        ("attachment".to_string(), "{\"id\":\"a1\"}".to_string()),
    ]);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_turn_kind(TurnKind::Unattended)
            .with_extensions(extensions.clone()),
    )
    .expect("create_agent_session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());

    assert_eq!(session.prompt("go"), Ok(StopReason::Completed));

    let events = recorder.events();
    let kinds: Vec<&str> = events.iter().filter_map(lifecycle_kind).collect();
    assert_eq!(
        kinds,
        [
            "task_started",
            "pre_iteration",
            "tool_call",
            "assistant_message",
            "tool_result",
            "post_iteration",
            "pre_iteration",
            "assistant_message",
            "task_completed",
        ],
        "events: {events:#?}"
    );
    let metas: Vec<_> = events.iter().filter_map(meta).collect();
    assert!(!metas.is_empty());
    let run_id = metas[0].0;
    assert!(
        run_id.starts_with(session.session_id()),
        "run_id must identify this session: {run_id}"
    );
    for (id, turn_kind, ext) in metas {
        assert_eq!(id, run_id, "one run_id per turn");
        assert_eq!(turn_kind, TurnKind::Unattended);
        assert_eq!(ext, &extensions, "host extensions reach the subscriber");
    }
    // The old vocabulary's relative order is untouched by the new variants.
    let legacy: Vec<&SdkEvent> = events.iter().filter(|e| is_legacy(e)).collect();
    let legacy_kinds: Vec<String> = legacy
        .iter()
        .map(|e| match e {
            SdkEvent::Display(item) => format!("display:{item:?}"),
            SdkEvent::Message { .. } => "message".to_string(),
            SdkEvent::TurnFinished { .. } => "turn_finished".to_string(),
            SdkEvent::Compacted { .. } => "compacted".to_string(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        legacy_kinds,
        [
            "message",
            "display:Turn { turn: 1 }",
            "display:Text(\"checking \")",
            "message",
            "display:Usage(TokenUsage { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0, prompt_tokens_details: None })",
            "display:ToolStart { tool_call_id: \"call_1\", name: \"probe\", arguments: \"{}\" }",
            "display:ToolResult { tool_call_id: \"call_1\", name: \"probe\", ok: true, result: \"probed\" }",
            "message",
            "display:Turn { turn: 2 }",
            "display:Text(\"done\")",
            "message",
            "display:Usage(TokenUsage { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0, prompt_tokens_details: None })",
            "display:Stop(Completed)",
            "turn_finished",
        ],
        "legacy events: {legacy:#?}"
    );
    assert!(
        matches!(events.last(), Some(SdkEvent::TurnFinished { stop_reason }) if *stop_reason == StopReason::Completed),
        "TurnFinished still closes the stream"
    );
}

/// A provider failure closes the run with `TaskFailed` and no `TurnFinished`.
#[test]
fn a_failed_turn_emits_task_failed_without_turn_finished() {
    let (_guard, _home, cwd) = test_env("lifecycle_failed");
    let provider = FakeProvider::new(vec![vec![]]).fails_on(0);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![]),
    )
    .expect("create_agent_session");
    let recorder = Recorder::new();
    let _un = session.subscribe(recorder.listener());

    assert!(session.prompt("boom").is_err());

    let events = recorder.events();
    let kinds: Vec<&str> = events.iter().filter_map(lifecycle_kind).collect();
    assert_eq!(
        kinds,
        ["task_started", "pre_iteration", "task_failed"],
        "events: {events:#?}"
    );
    let SdkEvent::TaskFailed { error, .. } = events
        .iter()
        .find(|e| matches!(e, SdkEvent::TaskFailed { .. }))
        .expect("TaskFailed")
    else {
        unreachable!()
    };
    assert_eq!(error, "provider exploded");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SdkEvent::TurnFinished { .. }))
    );
}
