//! SDK session-level `RunConfig` option tests. The guardrails already exist in
//! the kernel; these pin that `with_run_config` reaches the turn instead of the
//! hardcoded `RunConfig::default()`, including boundary values and defaults.

use crate::common::{
    FakeProvider, Recorder, done_stop, done_tools, probe_tool, tc_args, tc_start, test_env, text,
};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use slimcode_sdk::{AgentSessionOptions, RunConfig, SdkEvent, StopReason, create_agent_session};

fn session_with(
    cwd: &std::path::Path,
    provider: FakeProvider,
    cfg: RunConfig,
) -> slimcode_sdk::AgentSession {
    create_agent_session(
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_run_config(cfg),
    )
    .expect("create_agent_session")
}

fn tool_then_answer() -> Vec<Vec<slimcode_app::Delta>> {
    vec![
        vec![
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]
}

#[test]
fn max_iterations_caps_the_turn_at_the_boundary() {
    let (_guard, _home, cwd) = test_env("sdk-run-config-max-iterations");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(tool_then_answer()).records_into(Arc::clone(&seen));
    let session = session_with(
        &cwd,
        provider,
        RunConfig {
            max_iterations: Some(1),
            ..Default::default()
        },
    );

    assert_eq!(
        session.prompt("go").expect("prompt"),
        StopReason::MaxIterations
    );
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "only one provider request before the cap"
    );
}

#[test]
fn zero_max_iterations_stops_before_the_first_provider_request() {
    let (_guard, _home, cwd) = test_env("sdk-run-config-zero-iterations");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(tool_then_answer()).records_into(Arc::clone(&seen));
    let session = session_with(
        &cwd,
        provider,
        RunConfig {
            max_iterations: Some(0),
            ..Default::default()
        },
    );

    assert_eq!(
        session.prompt("go").expect("prompt"),
        StopReason::MaxIterations
    );
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "no provider request must be made"
    );
}

#[test]
fn zero_timeout_stops_at_the_first_boundary() {
    let (_guard, _home, cwd) = test_env("sdk-run-config-zero-timeout");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(tool_then_answer()).records_into(Arc::clone(&seen));
    let session = session_with(
        &cwd,
        provider,
        RunConfig {
            timeout: Some(Duration::ZERO),
            ..Default::default()
        },
    );

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Timeout);
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "deadline already elapsed at the first boundary"
    );
}

#[test]
fn default_run_config_keeps_the_uncapped_completion_path() {
    let (_guard, _home, cwd) = test_env("sdk-run-config-default");
    let session = session_with(
        &cwd,
        FakeProvider::new(tool_then_answer()),
        RunConfig::default(),
    );
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);
    assert!(
        recorder
            .events()
            .iter()
            .any(|event| matches!(event, SdkEvent::TurnFinished { .. })),
        "normal turn still finishes"
    );
}
