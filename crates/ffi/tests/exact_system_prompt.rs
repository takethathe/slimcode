//! Ticket 02: the host-owned Exact system prompt on the provider wire.
//!
//! The seam is the mock endpoint's captured request: the test reads exactly
//! what the model receives, so nothing here touches FFI or SDK internals.

use crate::common;

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use crate::common::{EXACT_PROMPT, Gate, MockServer, Reply, SECTIONS, SSE_DONE, USER_PROMPT};

/// A session whose system message the host owns: exact mode on plus the
/// supplied prompt. The scratch fixture also carries a project `AGENTS.md` and
/// a user-scope skill, so "none of the injected sections" is a real assertion
/// rather than an empty-set accident.
fn exact_session(tag: &str, mock: &MockServer) -> *mut c_void {
    let (home, cwd) = common::skill_fixture(tag);
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .system_prompt(EXACT_PROMPT)
        .system_prompt_exact(true);
    common::create_ok(&options.to_json())
}

/// The system message of one captured provider request, which must be the first
/// message.
fn system_message(mock: &MockServer, index: usize) -> String {
    let messages = common::wire_messages(mock, index);
    assert_eq!(messages[0]["role"], "system", "request {index}");
    common::wire_text(&messages[0]["content"])
}

/// Exact mode sends the host's text as the whole system message: byte-for-byte,
/// with no Environment, project context or Skills section, and the user prompt
/// still last.
#[test]
fn exact_mode_sends_only_the_exact_system_prompt() {
    let mock = MockServer::start(vec![Reply::Sse(vec![
        common::sse_text("nothing yet.", Some("stop")),
        SSE_DONE.to_string(),
    ])]);
    let handle = exact_session("exact-system", &mock);

    assert_eq!(
        common::prompt(handle, USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);

    let system = system_message(&mock, 0);
    assert_eq!(
        system, EXACT_PROMPT,
        "the system message is the host's text byte-for-byte"
    );
    for section in SECTIONS {
        assert!(
            !system.contains(section),
            "{section} must not be injected into an exact system message: {system}"
        );
    }
    let messages = common::wire_messages(&mock, 0);
    let last = messages.last().expect("the request carries messages");
    assert_eq!(last["role"], "user", "the user prompt stays last");
    assert_eq!(common::wire_text(&last["content"]), USER_PROMPT);

    common::dispose(handle);
}

/// Every provider request of one turn carries the same system message — the
/// tool round (first reply asks for `ls`, second answers) is a real two-request
/// turn, and both requests must see the host's text.
#[test]
fn every_request_of_a_turn_carries_the_same_system_message() {
    let mock = MockServer::start(vec![
        Reply::Sse(vec![
            common::sse_tool_call("call_ls", "ls", "{\"path\":\".\"}"),
            common::sse_tool_finish(),
            SSE_DONE.to_string(),
        ]),
        Reply::Sse(vec![
            common::sse_text("nothing yet.", Some("stop")),
            SSE_DONE.to_string(),
        ]),
    ]);
    let handle = exact_session("exact-system-tool-round", &mock);

    assert_eq!(
        common::prompt(handle, USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);

    assert_eq!(
        mock.request_count(),
        2,
        "the tool round trip needs two provider requests"
    );
    for index in 0..2 {
        assert_eq!(
            system_message(&mock, index),
            EXACT_PROMPT,
            "request {index} must carry the host's system message"
        );
    }
    assert!(
        common::wire_messages(&mock, 1)
            .iter()
            .any(|m| m["role"] == "tool"),
        "the second request is the follow-up round carrying the tool result"
    );

    common::dispose(handle);
}

/// Queued user input does not revert the system message either: a steer lands
/// while the turn is parked in its first provider read, the run continues into a
/// second request, and that request carries the same verbatim system message —
/// the steer itself enters history as an ordinary user message.
#[test]
fn a_steered_turn_carries_the_same_system_message_on_every_request() {
    const STEER: &str = "steer-marker-4f21";
    let gate = Arc::new(Gate::new());
    let mock = MockServer::start(vec![
        Reply::SseGated {
            payloads: vec![
                common::sse_text("First cut.", None),
                common::sse_text(" Finishing.", Some("stop")),
                SSE_DONE.to_string(),
            ],
            gate: Arc::clone(&gate),
        },
        Reply::Sse(vec![
            common::sse_text("Steered answer.", Some("stop")),
            SSE_DONE.to_string(),
        ]),
    ]);
    let handle = exact_session("exact-system-steered", &mock);

    let code = common::prompt_on_thread(handle, USER_PROMPT);
    // The turn is parked in the first provider read, so the steer cannot race
    // the stop boundary it is meant to land before.
    common::await_requests(&mock, 1, "steer the exact-mode turn");
    assert_eq!(
        common::steer(handle, STEER),
        0,
        "the SDK rejected the steer: {:?}",
        common::last_error()
    );
    gate.release();
    assert_eq!(
        common::await_code(&code, Duration::from_secs(30), "steered turn"),
        0,
        "the steered turn failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);

    assert_eq!(
        mock.request_count(),
        2,
        "the steer continues the run into one further provider request"
    );
    for index in 0..mock.request_count() {
        assert_eq!(
            system_message(&mock, index),
            EXACT_PROMPT,
            "request {index} must carry the host's system message verbatim"
        );
    }
    let steered = common::wire_messages(&mock, 1).into_iter().any(|message| {
        message["role"] == "user" && common::wire_text(&message["content"]).contains(STEER)
    });
    assert!(
        steered,
        "the steered text reached the model as a user message: {:?}",
        common::wire_messages(&mock, 1)
    );

    let history = common::messages_json(handle).expect("messages_json");
    let steered_in_history = history
        .as_array()
        .expect("messages_json is an array")
        .iter()
        .any(|message| {
            message["role"] == "user"
                && message["parts"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .map(|part| part["text"].as_str().unwrap_or_default())
                            .collect::<String>()
                    })
                    .unwrap_or_default()
                    .contains(STEER)
        });
    assert!(
        steered_in_history,
        "the steer entered history as a user message: {history:?}"
    );

    common::dispose(handle);
}
