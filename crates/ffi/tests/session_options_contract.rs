//! Ticket 01: the expanded session-create options JSON contract.
//!
//! The seam is the exported C ABI plus the mock endpoint: a host's options
//! either create a session or fail with `last_error`, and a created session's
//! provider requests / guardrail stops show the translated SDK options.

use crate::common;

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

/// The `stop_reason` of the authoritative `turn_finished` event.
fn stop_reason(events: &[Value]) -> &str {
    events
        .iter()
        .find(|event| event["kind"] == "turn_finished")
        .and_then(|event| event["stop_reason"].as_str())
        .expect("a turn_finished event with a stop_reason")
}

/// A one-turn scripted reply: streamed text, then `[DONE]`.
fn answer() -> Vec<String> {
    vec![
        common::sse_text("answered.", Some("stop")),
        common::SSE_DONE.to_string(),
    ]
}

/// A tool-call reply followed by a final answer, so a session without a cap
/// would make two provider requests.
fn tool_then_answer() -> Vec<common::Reply> {
    vec![
        common::Reply::Sse(vec![
            common::sse_tool_call("call_ls", "ls", "{\"path\":\".\"}"),
            common::sse_tool_finish(),
            common::SSE_DONE.to_string(),
        ]),
        common::Reply::Sse(answer()),
    ]
}

/// Omitted new options keep the long-standing wire behavior: no thinking flag
/// and no temperature on the provider request.
#[test]
fn omitted_options_keep_the_sdk_provider_defaults() {
    let mock = common::MockServer::start(vec![common::Reply::Sse(answer())]);
    let (home, cwd) = common::scratch("options-defaults");
    let options = common::options(&home, &cwd).base_url(&mock.base_url());
    let handle = common::create_ok(&options.to_json());

    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(stop_reason(&events), "completed");

    let body = mock.requests()[0].json();
    assert!(
        body.get("enable_thinking").is_none(),
        "thinking stays omitted: {body}"
    );
    assert!(
        body.get("temperature").is_none(),
        "temperature stays omitted: {body}"
    );
    common::dispose(handle);
}

/// Static thinking and temperature reach every loop iteration request, not
/// just the first one.
#[test]
fn thinking_and_temperature_reach_every_loop_request() {
    let mock = common::MockServer::start(tool_then_answer());
    let (home, cwd) = common::scratch("options-static-settings");
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .set("thinking", false)
        .set("temperature", 0.25);
    let handle = common::create_ok(&options.to_json());

    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(stop_reason(&events), "completed");
    assert_eq!(mock.request_count(), 2, "the tool round needs two requests");

    for (index, request) in mock.requests().iter().enumerate() {
        let body = request.json();
        assert_eq!(
            body["enable_thinking"],
            json!(false),
            "request {index} must carry the static thinking setting"
        );
        assert_eq!(
            body["temperature"],
            json!(0.25),
            "request {index} must carry the static temperature"
        );
    }
    common::dispose(handle);
}

/// A positive `max_iterations` stops the run under control at the iteration
/// boundary, with the SDK's guardrail stop reason on the FFI event wire.
#[test]
fn max_iterations_caps_the_turn_at_the_boundary() {
    let mock = common::MockServer::start(tool_then_answer());
    let (home, cwd) = common::scratch("options-max-iterations");
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .set("run_config", json!({ "max_iterations": 1 }));
    let handle = common::create_ok(&options.to_json());

    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "a guardrail stop is a completed FFI call, not an error"
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(stop_reason(&events), "max_iterations");
    assert_eq!(mock.request_count(), 1, "the cap stops before round two");
    common::dispose(handle);
}

/// Boundary values pass through unchanged: zero iterations means no provider
/// request at all, not a defaulted or clamped value.
#[test]
fn zero_max_iterations_stops_before_the_first_request() {
    let mock = common::MockServer::start(vec![]);
    let (home, cwd) = common::scratch("options-zero-iterations");
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .set("run_config", json!({ "max_iterations": 0 }));
    let handle = common::create_ok(&options.to_json());

    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(stop_reason(&events), "max_iterations");
    assert_eq!(mock.request_count(), 0, "no provider request is made");
    common::dispose(handle);
}

/// Boundary values pass through unchanged: `timeout_ms: 0` is a real zero
/// `Duration`, so the run stops at the first boundary with `timeout`.
#[test]
fn zero_timeout_ms_stops_before_the_first_request() {
    let mock = common::MockServer::start(vec![]);
    let (home, cwd) = common::scratch("options-zero-timeout");
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .set("run_config", json!({ "timeout_ms": 0 }));
    let handle = common::create_ok(&options.to_json());

    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(stop_reason(&events), "timeout");
    assert_eq!(mock.request_count(), 0, "no provider request is made");
    common::dispose(handle);
}

/// Build a reply whose one assistant message calls `bash` twice. The first
/// call touches its marker then sleeps; the second just touches its marker.
/// The markers' mtime gap is an observable of serial vs concurrent dispatch.
fn sse_two_bash_calls(first: &Path, second: &Path) -> String {
    let commands = [
        format!("touch '{}' && sleep 2", first.display()),
        format!("touch '{}'", second.display()),
    ];
    json!({
        "id": "c1",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "mock",
        "choices": [{
            "index": 0,
            "delta": { "tool_calls": [
                { "id": "call_a", "type": "function", "index": 0,
                  "function": { "name": "bash", "arguments": json!({ "command": commands[0] }).to_string() } },
                { "id": "call_b", "type": "function", "index": 1,
                  "function": { "name": "bash", "arguments": json!({ "command": commands[1] }).to_string() } }
            ]},
            "finish_reason": null
        }]
    })
    .to_string()
}

/// Drive one two-call batch and return the gap between the two markers.
fn batch_gap(tag: &str, parallel_tools: bool) -> Duration {
    let (home, cwd) = common::scratch(tag);
    let first = cwd.join("start-a");
    let second = cwd.join("start-b");
    let mock = common::MockServer::start(vec![
        common::Reply::Sse(vec![
            sse_two_bash_calls(&first, &second),
            common::sse_tool_finish(),
            common::SSE_DONE.to_string(),
        ]),
        common::Reply::Sse(answer()),
    ]);
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .set("run_config", json!({ "parallel_tools": parallel_tools }));
    let handle = common::create_ok(&options.to_json());
    assert_eq!(
        common::prompt(handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);
    common::dispose(handle);

    let modified = |path: &Path| {
        fs::metadata(path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .modified()
            .expect("a filesystem mtime")
    };
    modified(&second)
        .duration_since(modified(&first))
        .unwrap_or(Duration::ZERO)
}

/// `parallel_tools: true` dispatches a batch concurrently: both markers are
/// written close together even though the first call sleeps for two seconds.
#[test]
fn parallel_tools_true_runs_a_batch_concurrently() {
    let gap = batch_gap("options-parallel-on", true);
    assert!(
        gap < Duration::from_secs(1),
        "parallel calls should overlap, gap was {gap:?}"
    );
}

/// `parallel_tools: false` takes the serial path: the second marker appears
/// only after the first call's `sleep 2` finished.
#[test]
fn parallel_tools_false_runs_a_batch_serially() {
    let gap = batch_gap("options-parallel-off", false);
    assert!(
        gap >= Duration::from_millis(1500),
        "serial calls should not overlap, gap was {gap:?}"
    );
}

/// A misspelled nested key fails at create and names the offending field,
/// exactly as a misspelled top-level key does (ADR-0037 D2).
#[test]
fn unknown_run_config_key_is_rejected_by_name() {
    let (home, cwd) = common::scratch("options-unknown-nested");
    let options = common::options(&home, &cwd).set("run_config", json!({ "parallel_toolz": true }));
    let handle = common::create(&options.to_json());
    assert!(handle.is_null(), "an unknown nested key must fail creation");
    let message = common::last_error().expect("last_error");
    assert!(
        message.contains("parallel_toolz"),
        "the error should name the offending key: {message}"
    );
}

/// Wrong types at both levels are create-time errors; the same options object
/// without the bad key still creates a session.
#[test]
fn wrong_types_are_rejected_at_create() {
    let (home, cwd) = common::scratch("options-wrong-types");
    for (key, value) in [
        ("thinking", json!("yes")),
        ("temperature", json!("warm")),
        ("run_config", json!("not-an-object")),
    ] {
        let control = common::options(&home, &cwd);
        let handle = common::create(&control.clone().set(key, value.clone()).to_json());
        assert!(handle.is_null(), "{key}: {value} must not create a session");
        assert!(
            common::last_error().is_some(),
            "{key}: {value} must set last_error"
        );
        common::dispose(common::create_ok(&control.to_json()));
    }
    for (key, value) in [
        ("parallel_tools", json!("yes")),
        ("max_iterations", json!(-1)),
        ("max_iterations", json!(1.5)),
        ("timeout_ms", json!(-1)),
        ("timeout_ms", json!(1.5)),
    ] {
        let control = common::options(&home, &cwd);
        let nested = json!({ key: value });
        let handle = common::create(&control.clone().set("run_config", nested.clone()).to_json());
        assert!(
            handle.is_null(),
            "run_config.{key}: {value} must not create a session"
        );
        assert!(
            common::last_error().is_some(),
            "run_config.{key}: {value} must set last_error"
        );
        common::dispose(common::create_ok(&control.to_json()));
    }
}
