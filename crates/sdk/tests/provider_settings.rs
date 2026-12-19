//! Static thinking / temperature session options through the public SDK seam
//! (ticket 01).
//!
//! A scripted provider captures the `ProviderConfig` handed to every request,
//! so the assertions read as "what the provider saw on call N". The defaults
//! keep today's config untouched; an explicit static default reaches every
//! loop iteration request and no others; a non-finite temperature is rejected
//! before a session exists.

use crate::common::{
    FakeProvider, Recorder, done_stop, done_tools, probe_tool, tc_args, tc_start, test_env, text,
};

use std::sync::{Arc, Mutex};

use slimcode_app::{
    CancelToken, Delta, Message, Provider, ProviderConfig, StopReason, TokenUsage, ToolSpec,
};
use slimcode_sdk::{AgentSessionOptions, SdkEvent, create_agent_session};

/// A two-iteration tool turn: the first request calls the probe tool, the
/// second returns a final answer.
fn tool_then_answer() -> Vec<Vec<Delta>> {
    vec![
        vec![
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]
}

fn session_with(
    provider: FakeProvider,
    options: AgentSessionOptions,
) -> Result<slimcode_sdk::AgentSession, String> {
    create_agent_session(
        options
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()]),
    )
}

#[test]
fn static_thinking_and_temperature_reach_every_loop_request() {
    let (_guard, _home, cwd) = test_env("sdk-static-settings-on");
    let configs = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(tool_then_answer()).records_config_into(Arc::clone(&configs));
    let session = session_with(
        provider,
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_thinking(false)
            .with_temperature(0.25),
    )
    .expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    let seen = configs.lock().expect("configs lock").clone();
    assert_eq!(seen.len(), 2, "one config per provider request");
    for (i, config) in seen.iter().enumerate() {
        assert!(
            !config.enable_thinking,
            "request {i} must carry the static thinking default"
        );
        assert_eq!(
            config.temperature,
            Some(0.25),
            "request {i} must carry the static temperature default"
        );
    }
}

#[test]
fn unset_static_options_preserve_todays_loop_config() {
    let (_guard, _home, cwd) = test_env("sdk-static-settings-off");
    let configs = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(tool_then_answer()).records_config_into(Arc::clone(&configs));
    let session = session_with(provider, AgentSessionOptions::new(Some(cwd.clone())))
        .expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    let seen = configs.lock().expect("configs lock").clone();
    assert_eq!(seen.len(), 2);
    for (i, config) in seen.iter().enumerate() {
        assert!(config.enable_thinking, "request {i}: thinking stays on");
        assert_eq!(
            config.temperature, None,
            "request {i}: temperature stays off the wire"
        );
    }
}

#[test]
fn non_finite_static_temperature_is_rejected_at_creation() {
    let (_guard, _home, cwd) = test_env("sdk-static-temperature-finite");
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let result = session_with(
            FakeProvider::new(Vec::new()),
            AgentSessionOptions::new(Some(cwd.clone())).with_temperature(value),
        );
        assert!(
            result.is_err(),
            "non-finite temperature {value} must be rejected at session creation"
        );
    }
}

/// A provider that distinguishes the compaction summary request (no tools)
/// from loop requests, recording each request's config with that distinction.
struct CompactionConfigProvider {
    turn_script: Vec<Vec<Delta>>,
    turn_calls: usize,
    seen: Arc<Mutex<Vec<(bool, ProviderConfig)>>>,
}

impl Provider for CompactionConfigProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        tools: &[ToolSpec],
        config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        let is_summary = tools.is_empty();
        self.seen
            .lock()
            .expect("seen lock")
            .push((is_summary, config.clone()));
        if is_summary {
            on_delta(text("## Goal\nfinish the task"))?;
            on_delta(done_stop())?;
        } else {
            let batch = self
                .turn_script
                .get(self.turn_calls)
                .cloned()
                .unwrap_or_default();
            self.turn_calls += 1;
            for delta in batch {
                on_delta(delta)?;
            }
        }
        Ok(Some(TokenUsage::default()))
    }
}

#[test]
fn compaction_request_ignores_static_thinking_and_temperature() {
    let (_guard, _home, cwd) = test_env("sdk-static-settings-compaction");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = CompactionConfigProvider {
        turn_script: vec![vec![text(&"y".repeat(100_000)), done_stop()]],
        turn_calls: 0,
        seen: Arc::clone(&seen),
    };
    let recorder = Recorder::new();
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_thinking(true)
            .with_temperature(0.25),
    )
    .expect("create_agent_session");
    // Dropping the `Unsubscribe` keeps the listener subscribed until dispose.
    drop(session.subscribe(recorder.listener()));

    assert_eq!(
        session.prompt("hello").expect("prompt"),
        StopReason::Completed
    );
    session.compact_now().expect("compact_now");

    let seen = seen.lock().expect("seen lock").clone();
    let loop_calls: Vec<_> = seen.iter().filter(|(summary, _)| !summary).collect();
    let summary_calls: Vec<_> = seen.iter().filter(|(summary, _)| *summary).collect();
    assert_eq!(loop_calls.len(), 1);
    assert_eq!(summary_calls.len(), 1);
    assert!(loop_calls[0].1.enable_thinking);
    assert_eq!(loop_calls[0].1.temperature, Some(0.25));
    // Compaction keeps its own fixed config: thinking off, no temperature.
    assert!(
        !summary_calls[0].1.enable_thinking,
        "compaction forces thinking off regardless of the static option"
    );
    assert_eq!(
        summary_calls[0].1.temperature, None,
        "compaction must not inherit the static temperature"
    );

    // The event shape stays unchanged: one turn-finished plus one compacted.
    let events = recorder.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SdkEvent::TurnFinished { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SdkEvent::Compacted { .. }))
    );
}
