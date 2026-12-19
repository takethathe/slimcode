//! Ticket 02 follow-up: the per-turn Exact system prompt override at the C ABI
//! seam. Every assertion reads an exported symbol's result, the mock endpoint's
//! captured provider request, or the handle's event/state accessors — never a
//! private FFI helper.

use crate::common;

use std::ffi::{CString, c_char, c_void};
use std::ptr;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use slimcode_ffi::abi::system_prompt as abi;

use crate::common::{EXACT_PROMPT, MockServer, Reply, SECTIONS, SSE_DONE, USER_PROMPT};

/// The override's marker: unique enough to prove it reached the provider and
/// never leaked into stored history.
const OVERRIDE: &str =
    "You are a per-turn translator.\nAnswer with one word: per-turn-translator-4f21.";

/// An exact-mode session with a host-owned base prompt and a project/skill
/// fixture, so "the override replaces the whole system message" is a real
/// assertion rather than an empty-set accident.
fn exact_session(tag: &str, mock: &MockServer) -> *mut c_void {
    let (home, cwd) = common::skill_fixture(tag);
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .system_prompt(EXACT_PROMPT)
        .system_prompt_exact(true);
    common::create_ok(&options.to_json())
}

/// The same base prompt with exact mode off: the SDK, not the FFI, owns the
/// rejection of a per-turn override on this session.
fn nonexact_session(tag: &str, mock: &MockServer) -> *mut c_void {
    let (home, cwd) = common::skill_fixture(tag);
    let options = common::options(&home, &cwd)
        .base_url(&mock.base_url())
        .system_prompt(EXACT_PROMPT);
    common::create_ok(&options.to_json())
}

/// The raw C call, so a test can pass NULL / invalid UTF-8 pointers too.
unsafe fn call(handle: *mut c_void, text: *const c_char, system: *const c_char) -> i32 {
    unsafe { abi::slimcode_session_prompt_with_system(handle, text, system) }
}

/// `slimcode_session_prompt_with_system` with ordinary C strings.
fn with_system(handle: *mut c_void, text: &str, system: &str) -> i32 {
    let text = CString::new(text).expect("prompt text has no interior NUL");
    let system = CString::new(system).expect("system text has no interior NUL");
    unsafe { call(handle, text.as_ptr(), system.as_ptr()) }
}

/// The same symbol on its own thread, carrying that thread's `last_error` back
/// so a cancelled turn can assert the error stayed empty.
fn with_system_on_thread(
    handle: *mut c_void,
    text: &str,
    system: &str,
) -> Receiver<(i32, Option<String>)> {
    let pointer = handle as usize;
    let text = text.to_string();
    let system = system.to_string();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let code = with_system(pointer as *mut c_void, &text, &system);
        let error = common::last_error();
        let _ = sender.send((code, error));
    });
    receiver
}

/// The first message of one captured provider request is the system message.
fn system_message(mock: &MockServer, index: usize) -> String {
    let messages = common::wire_messages(mock, index);
    assert_eq!(messages[0]["role"], "system", "request {index}");
    common::wire_text(&messages[0]["content"])
}

/// One turn's override reaches the provider; the next plain prompt is back on
/// the session's base prompt, with no override in history and normal events /
/// usage. A stale error also proves the symbol clears `last_error` on entry.
#[test]
fn the_override_is_one_turn_only_and_the_next_prompt_returns_to_the_base() {
    let mock = MockServer::start(vec![
        Reply::Sse(vec![
            common::sse_text("overridden.", Some("stop")),
            SSE_DONE.to_string(),
        ]),
        Reply::Sse(vec![
            common::sse_text("base.", Some("stop")),
            SSE_DONE.to_string(),
        ]),
    ]);
    let handle = exact_session("override-one-turn", &mock);

    assert!(common::create("{").is_null(), "seed a stale error");
    assert!(common::last_error().is_some());

    assert_eq!(
        with_system(handle, USER_PROMPT, OVERRIDE),
        0,
        "the overridden turn failed: {:?}",
        common::last_error()
    );
    assert_eq!(
        common::last_error(),
        None,
        "a successful call clears the previous error"
    );
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(
        events.last().expect("turn_finished")["stop_reason"],
        "completed"
    );
    assert!(
        common::usage_json(handle).is_some(),
        "usage follows the prompt contract"
    );
    assert_eq!(system_message(&mock, 0), OVERRIDE);
    for section in SECTIONS {
        assert!(
            !system_message(&mock, 0).contains(section),
            "{section} must not be appended to the override"
        );
    }
    let messages = common::wire_messages(&mock, 0);
    let last = messages.last().expect("the request carries messages");
    assert_eq!(last["role"], "user", "the user prompt stays last");
    assert_eq!(common::wire_text(&last["content"]), USER_PROMPT);
    let history = serde_json::to_string(&common::messages_json(handle).expect("messages_json"))
        .expect("history serializes");
    assert!(
        !history.contains(OVERRIDE),
        "the override must never enter history: {history}"
    );

    assert_eq!(
        common::prompt(handle, USER_PROMPT),
        0,
        "the next plain prompt failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);
    assert_eq!(system_message(&mock, 1), EXACT_PROMPT);

    common::dispose(handle);
}

/// A tool round is two provider requests; both must carry the override, just as
/// the session's exact base prompt does in `exact_system_prompt.rs`.
#[test]
fn every_request_of_an_overridden_turn_carries_the_override() {
    let mock = MockServer::start(vec![
        Reply::Sse(vec![
            common::sse_tool_call("call_ls", "ls", "{\"path\":\".\"}"),
            common::sse_tool_finish(),
            SSE_DONE.to_string(),
        ]),
        Reply::Sse(vec![
            common::sse_text("done.", Some("stop")),
            SSE_DONE.to_string(),
        ]),
    ]);
    let handle = exact_session("override-tool-round", &mock);

    assert_eq!(
        with_system(handle, USER_PROMPT, OVERRIDE),
        0,
        "the overridden turn failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);

    assert_eq!(mock.request_count(), 2, "the tool round needs two requests");
    for index in 0..2 {
        assert_eq!(
            system_message(&mock, index),
            OVERRIDE,
            "request {index} must carry the override"
        );
    }

    common::dispose(handle);
}

/// Non-exact sessions are the SDK's rule: the FFI forwards the error verbatim
/// and starts no provider request.
#[test]
fn a_non_exact_session_gets_the_sdk_rejection_verbatim() {
    let mock = MockServer::start(vec![]);
    let handle = nonexact_session("override-non-exact", &mock);

    assert_eq!(with_system(handle, USER_PROMPT, OVERRIDE), -1);
    assert_eq!(
        common::last_error().as_deref(),
        Some("a per-turn system override requires exact system mode"),
        "the SDK's own message must come through unchanged"
    );
    assert_eq!(mock.request_count(), 0, "the rejected turn made no request");

    common::dispose(handle);
}

/// NULL / invalid UTF-8 `system` is an error; an empty string is a valid exact
/// system message and reaches the provider as empty text.
#[test]
fn null_system_is_rejected_and_an_empty_system_is_valid() {
    let mock = MockServer::start(vec![Reply::Sse(vec![
        common::sse_text("empty.", Some("stop")),
        SSE_DONE.to_string(),
    ])]);
    let handle = exact_session("override-null-empty", &mock);
    let text = CString::new(USER_PROMPT).expect("prompt text has no interior NUL");

    assert_eq!(unsafe { call(handle, text.as_ptr(), ptr::null()) }, -1);
    assert!(
        common::last_error().is_some_and(|message| message.contains("system")),
        "NULL system must set last_error"
    );

    let invalid = CString::new(vec![0xffu8]).expect("0xff is not NUL");
    assert_eq!(unsafe { call(handle, text.as_ptr(), invalid.as_ptr()) }, -1);
    assert!(
        common::last_error().is_some_and(|message| message.contains("UTF-8")),
        "invalid UTF-8 system must set last_error"
    );

    assert_eq!(
        with_system(handle, USER_PROMPT, ""),
        0,
        "an empty system is valid: {:?}",
        common::last_error()
    );
    assert_eq!(common::last_error(), None);
    common::drain_until_turn_finished(handle);
    assert_eq!(system_message(&mock, 0), "");

    common::dispose(handle);
}

/// CJK and long text are not trimmed or rewritten: the provider sees the same
/// bytes as the caller passed through the C string.
#[test]
fn cjk_and_long_text_cross_the_override_verbatim() {
    let system = format!("你是助手。\n{}", "记忆助手规则。".repeat(120));
    let text = format!("请总结：{}", "很长的输入。".repeat(60));
    let mock = MockServer::start(vec![Reply::Sse(vec![
        common::sse_text("ok.", Some("stop")),
        SSE_DONE.to_string(),
    ])]);
    let handle = exact_session("override-cjk", &mock);

    assert_eq!(
        with_system(handle, &text, &system),
        0,
        "the CJK override failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);
    assert_eq!(system_message(&mock, 0), system);
    let messages = common::wire_messages(&mock, 0);
    let last = messages.last().expect("the request carries messages");
    assert_eq!(common::wire_text(&last["content"]), text);

    common::dispose(handle);
}

/// Cancellation returns `1` with no error, and NULL / disposed handles behave
/// exactly like the plain prompt family.
#[test]
fn cancellation_and_handle_errors_follow_the_prompt_family() {
    let mock = MockServer::start(vec![Reply::Sse(vec![
        common::sse_text("partial", None),
        common::sse_text(" still streaming", None),
        common::sse_text(" and done", Some("stop")),
        SSE_DONE.to_string(),
    ])]);
    let handle = exact_session("override-cancel", &mock);

    let result = with_system_on_thread(handle, USER_PROMPT, OVERRIDE);
    loop {
        let event = common::next_event(handle, 5_000).expect("a streamed text event");
        if common::kind(&event) == "text" {
            break;
        }
    }
    common::abort(handle);
    let (code, error) = common::await_prompt(
        &result,
        Duration::from_secs(10),
        "the aborted override turn must end promptly",
    );
    assert_eq!(code, 1, "an aborted override turn returns Cancelled");
    assert_eq!(error, None, "cancellation is not an error");
    let events = common::drain_until_turn_finished(handle);
    assert_eq!(
        events.last().expect("turn_finished")["stop_reason"],
        "cancelled"
    );

    let text = CString::new(USER_PROMPT).expect("prompt text has no interior NUL");
    let system = CString::new(OVERRIDE).expect("system text has no interior NUL");
    assert_eq!(
        unsafe { call(ptr::null_mut(), text.as_ptr(), system.as_ptr()) },
        -1
    );
    assert!(
        common::last_error().is_some(),
        "NULL handle must set last_error"
    );

    common::dispose(handle);
    assert_eq!(unsafe { call(handle, text.as_ptr(), system.as_ptr()) }, -1);
    assert!(
        common::last_error().is_some(),
        "a disposed handle must set last_error"
    );
}
