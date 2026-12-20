//! SDK-adaptation ticket 03: `slimcode_session_chat` at the exported C ABI
//! seam (spec Testing Decisions → FFI exported C ABI symbol seam).
//!
//! Every assertion goes through the `extern "C"` symbol from a host's point of
//! view: the part JSON it accepts, the provider request the SDK builds from
//! it, the return code, `last_error` and the event / history / usage payloads.
//! No private helper or internal field is under test.

use crate::common;

use std::ffi::{CString, c_char, c_void};
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::Value;
use slimcode_ffi::abi::chat as chat_abi;

use crate::common::{Gate, MockServer, Reply, SSE_DONE};

/// `slimcode_session_chat(handle, parts_json)` — the stop code.
fn chat(handle: *mut c_void, parts_json: &str) -> i32 {
    let json = CString::new(parts_json).expect("parts JSON has no interior NUL");
    unsafe { chat_abi::slimcode_session_chat(handle, json.as_ptr()) }
}

/// Run a chat turn on its own OS thread and send back the stop code together
/// with *that thread's* `last_error`: a host cancels from another thread, and
/// the test thread cannot observe the turn thread's error state.
fn chat_on_thread(handle: *mut c_void, parts_json: &str) -> Receiver<(i32, Option<String>)> {
    let pointer = handle as usize;
    let parts_json = parts_json.to_string();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let code = chat(pointer as *mut c_void, &parts_json);
        let error = common::last_error();
        let _ = sender.send((code, error));
    });
    receiver
}

/// A bounded wait so a turn that never ends fails instead of hanging.
fn await_chat(receiver: &Receiver<(i32, Option<String>)>, what: &str) -> (i32, Option<String>) {
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|e| panic!("{what}: no stop code: {e}"))
}

/// One user content block as the host can observe it on the provider wire.
/// Cache markers are a provider detail and deliberately not part of this
/// projection; a plain-string content (text-only) is normalized to one text
/// block so both wire shapes compare the same way.
#[derive(Debug, PartialEq)]
enum Block {
    Text(String),
    Image(String),
}

fn user_blocks(mock: &MockServer, request: usize) -> Vec<Block> {
    let messages = common::wire_messages(mock, request);
    let user = messages
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap_or_else(|| panic!("no user message in request {request}"));
    match &user["content"] {
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| match block["type"].as_str() {
                Some("text") => Block::Text(block["text"].as_str().unwrap().to_string()),
                Some("image_url") => {
                    Block::Image(block["image_url"]["url"].as_str().unwrap().to_string())
                }
                other => panic!("unexpected block type {other:?}: {block}"),
            })
            .collect(),
        Value::String(text) => vec![Block::Text(text.clone())],
        other => panic!("unexpected user content shape: {other}"),
    }
}

fn text_turn() -> Reply {
    Reply::Sse(vec![
        common::sse_text("ok", Some("stop")),
        SSE_DONE.to_string(),
    ])
}

#[test]
fn text_only_parts_reach_the_provider() {
    let mock = MockServer::start(vec![text_turn()]);
    let handle = common::mock_session("chat-text-only", &mock);

    assert_eq!(
        chat(handle, r#"[{"type":"text","text":"describe it"}]"#),
        0,
        "chat failed: {:?}",
        common::last_error()
    );
    assert_eq!(
        common::last_error(),
        None,
        "a completed turn is not an error"
    );
    assert_eq!(
        user_blocks(&mock, 0),
        vec![Block::Text("describe it".to_string())]
    );
    common::dispose(handle);
}

#[test]
fn image_only_parts_are_accepted_and_forwarded_verbatim() {
    let mock = MockServer::start(vec![text_turn()]);
    let handle = common::mock_session("chat-image-only", &mock);
    let url = "data:image/png;base64,IMAGE-ONLY-AAA";
    let payload = format!(r#"[{{"type":"image","data_url":"{url}"}}]"#);

    assert_eq!(
        chat(handle, &payload),
        0,
        "chat failed: {:?}",
        common::last_error()
    );
    assert_eq!(
        user_blocks(&mock, 0),
        vec![Block::Image(url.to_string())],
        "the data_url reaches the provider unchanged"
    );
    common::dispose(handle);
}

#[test]
fn mixed_parts_reach_the_provider_in_order() {
    let mock = MockServer::start(vec![text_turn()]);
    let handle = common::mock_session("chat-mixed", &mock);
    // A deliberately non-`data:` URL proves the FFI neither validates nor
    // rewrites the value; forwarding is verbatim.
    let url = "opaque-url-kept-verbatim";
    let payload = format!(
        r#"[{{"type":"text","text":"look"}},{{"type":"image","data_url":"{url}"}},{{"type":"text","text":"then explain"}}]"#
    );

    assert_eq!(
        chat(handle, &payload),
        0,
        "chat failed: {:?}",
        common::last_error()
    );
    assert_eq!(
        user_blocks(&mock, 0),
        vec![
            Block::Text("look".to_string()),
            Block::Image(url.to_string()),
            Block::Text("then explain".to_string()),
        ],
        "parts keep their caller order on the provider wire"
    );
    common::dispose(handle);
}

#[test]
fn malformed_parts_json_fails_with_a_clear_error_and_no_turn() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("chat-malformed", &mock);

    for payload in ["{", "", "null", "42", r#"[{"type":"unknown"}]"#, r#"[1]"#] {
        assert_eq!(chat(handle, payload), -1, "{payload:?} must fail");
        let message = common::last_error().unwrap_or_default();
        assert!(message.contains("parts JSON"), "{payload:?}: {message}");
        assert_eq!(mock.request_count(), 0, "a rejected payload takes no turn");
    }
    common::dispose(handle);
}

#[test]
fn null_and_invalid_utf8_parts_json_fail_with_a_clear_error() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("chat-null-json", &mock);

    assert_eq!(
        unsafe { chat_abi::slimcode_session_chat(handle, ptr::null()) },
        -1,
        "a NULL parts_json must fail"
    );
    let message = common::last_error().unwrap_or_default();
    assert!(message.contains("parts_json"), "{message}");

    let invalid = [0xffu8, b'x', 0];
    assert_eq!(
        unsafe { chat_abi::slimcode_session_chat(handle, invalid.as_ptr().cast::<c_char>()) },
        -1,
        "a non-UTF-8 parts_json must fail"
    );
    let message = common::last_error().unwrap_or_default();
    assert!(message.contains("parts_json"), "{message}");
    assert_eq!(mock.request_count(), 0);
    common::dispose(handle);
}

#[test]
fn the_sdk_rejects_empty_and_all_empty_text_parts() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("chat-empty-parts", &mock);

    for (payload, expected) in [
        ("[]", "parts must not be empty"),
        (
            r#"[{"type":"text","text":"  "}]"#,
            "prompt text must not be empty",
        ),
        (
            r#"[{"type":"text","text":""}]"#,
            "prompt text must not be empty",
        ),
    ] {
        assert_eq!(chat(handle, payload), -1, "{payload:?} must fail");
        let message = common::last_error().unwrap_or_default();
        assert!(
            message.contains(expected),
            "{payload:?}: expected {expected:?}, got {message:?}"
        );
        assert_eq!(
            mock.request_count(),
            0,
            "a rejected part array takes no turn"
        );
    }
    common::dispose(handle);
}

#[test]
fn null_and_disposed_handles_fail_with_a_clear_error() {
    let payload = r#"[{"type":"text","text":"hi"}]"#;
    for handle in [ptr::null_mut::<c_void>(), ptr::dangling_mut::<c_void>()] {
        assert_eq!(chat(handle, payload), -1);
        let message = common::last_error().unwrap_or_default();
        assert!(
            message.contains("invalid or disposed session handle"),
            "{message}"
        );
    }

    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("chat-disposed", &mock);
    common::dispose(handle);
    assert_eq!(chat(handle, payload), -1, "a disposed handle must fail");
    let message = common::last_error().unwrap_or_default();
    assert!(
        message.contains("invalid or disposed session handle"),
        "{message}"
    );
    assert_eq!(mock.request_count(), 0);
}

#[test]
fn a_cancelled_chat_turn_returns_one_with_an_empty_last_error() {
    const PARTIAL: &str = "chat-partial-marker-7c1f";
    let gate = Arc::new(Gate::new());
    let mock = MockServer::start(vec![Reply::SseGated {
        payloads: vec![
            common::sse_text(PARTIAL, None),
            common::sse_text(" and done", Some("stop")),
            common::sse_usage(8, 2, 10, None),
            SSE_DONE.to_string(),
        ],
        gate: Arc::clone(&gate),
    }]);
    let handle = common::mock_session("chat-cancel", &mock);

    let receiver = chat_on_thread(handle, r#"[{"type":"text","text":"write a long answer"}]"#);
    loop {
        let event = common::next_event(handle, 5_000)
            .unwrap_or_else(|| panic!("no streamed text within 5s"));
        if common::kind(&event) == "text" && event["text"] == PARTIAL {
            break;
        }
    }

    common::abort(handle);
    gate.release();
    let (code, error) = await_chat(&receiver, "cancelled chat");
    assert_eq!(code, 1, "cancellation is a clean stop code");
    assert_eq!(error, None, "cancellation is not an error");
    common::dispose(handle);
}

#[test]
fn chat_events_history_and_usage_match_a_text_prompt() {
    let script = || {
        Reply::Sse(vec![
            common::sse_reasoning("Thinking."),
            common::sse_text("Hello", None),
            common::sse_text(" world", Some("stop")),
            common::sse_usage(10, 3, 13, None),
            SSE_DONE.to_string(),
        ])
    };
    let mock = MockServer::start(vec![script(), script()]);
    // Same home/cwd keeps the injected system message identical between the
    // two sessions; only the turn entry differs.
    let (home, cwd) = common::scratch("chat-parity");
    let options = common::options(&home, &cwd).base_url(&mock.base_url());
    let prompt_handle = common::create_ok(&options.to_json());
    let chat_handle = common::create_ok(&options.to_json());
    let payload = format!(r#"[{{"type":"text","text":"{}"}}]"#, common::USER_PROMPT);

    assert_eq!(
        common::prompt(prompt_handle, common::USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    assert_eq!(
        chat(chat_handle, &payload),
        0,
        "chat failed: {:?}",
        common::last_error()
    );

    let prompt_events = common::drain_until_turn_finished(prompt_handle);
    let chat_events = common::drain_until_turn_finished(chat_handle);
    // `run_id` is per session, so the old event contract is compared on the
    // pre-ADR-0039 events; the lifecycle kinds are checked for shape below.
    assert_eq!(
        common::legacy_events(&chat_events),
        common::legacy_events(&prompt_events),
        "chat emits the prompt event contract"
    );
    let lifecycle_kinds: Vec<&str> = chat_events
        .iter()
        .map(common::kind)
        .filter(|kind| !common::is_legacy_kind(kind))
        .collect();
    assert_eq!(
        lifecycle_kinds,
        [
            "task_started",
            "pre_iteration",
            "assistant_message",
            "task_completed"
        ],
        "chat emits the same lifecycle kinds as prompt"
    );
    let run_id = chat_events[0]["run_id"].as_str().expect("run_id");
    assert!(
        chat_events
            .iter()
            .filter(|event| !common::is_legacy_kind(common::kind(event)))
            .all(|event| event["run_id"] == run_id && event["turn_kind"] == "attended"),
        "one run identity and kind across the lifecycle stream"
    );
    let chat_events = common::legacy_events(&chat_events);
    assert_eq!(
        common::usage_json(chat_handle),
        common::usage_json(prompt_handle),
        "chat accumulates usage like prompt"
    );
    assert_eq!(
        common::messages_json(chat_handle),
        common::messages_json(prompt_handle),
        "chat records history like prompt"
    );

    // Pin the concrete contract too, so a shared regression cannot hide.
    assert_eq!(common::kinds(&chat_events)[0], "message");
    assert_eq!(chat_events[0]["message"]["role"], "user");
    assert_eq!(
        common::usage_json(chat_handle).and_then(|usage| usage["total_tokens"].as_u64()),
        Some(13)
    );
    let messages = common::messages_json(chat_handle).expect("history");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["parts"][0]["type"], "text");
    assert_eq!(messages[0]["parts"][0]["text"], common::USER_PROMPT);

    common::dispose(prompt_handle);
    common::dispose(chat_handle);
}
