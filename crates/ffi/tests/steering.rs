//! Ticket 05 (FFI part): the steering / follow-up / withdrawal entry points —
//! `slimcode_session_steer`, `slimcode_session_follow_up` and
//! `slimcode_session_clear_pending`.
//!
//! The ticket's bullets this file pins:
//!
//! * a host can steer a running turn from another thread and a follow-up can be
//!   queued for it (ADDITIVE `int32_t` symbols, `0` accepted / `-1` +
//!   `last_error` rejected);
//! * the delivered text crosses the message sink like any other history entry —
//!   a `{"kind":"message"}` event, `messages_json`, the JSONL session log and
//!   the provider's next request body all show it;
//! * `clear_pending` hands both queues back as
//!   `{"steering":[…],"follow_up":[…]}` and nothing withdrawn is ever delivered;
//! * a full queue is an explicit error naming the capacity (nothing dropped),
//!   and a disposed handle rejects all three calls through `last_error`;
//! * the existing 13 symbols are untouched — `tests/abi_contract.rs` pins the
//!   symbol set, which this ticket only extends.
//!
//! A delivered steering / follow-up message is an **ordinary user message**: the
//! wire carries no tag or metadata for it, so after the fact (and in the log) it
//! cannot be told apart from a typed prompt. The assertions below therefore
//! check position and delivery, never a marker that does not exist.

use crate::common;

use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::{Gate, MockServer, Reply, SSE_DONE};

/// The SDK's per-queue bound (`USER_MESSAGE_QUEUE_CAPACITY`). `slimcode-ffi`
/// may depend on the SDK only — not on `core`, which owns the constant — so the
/// number is spelled out here instead of imported.
const QUEUE_CAPACITY: usize = 64;

/// A one-request text reply that ends the turn.
fn text_reply(text: &str) -> Reply {
    Reply::Sse(vec![
        common::sse_text(text, Some("stop")),
        common::sse_usage(10, 3, 13, None),
        SSE_DONE.to_string(),
    ])
}

/// One `message` event's text (its concatenated `parts`), the same projection
/// `tests/turn_stream.rs` uses.
fn event_text(event: &Value) -> String {
    event["message"]["parts"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .map(|part| part["text"].as_str().unwrap_or_default())
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// `(role, text)` for every `message` event, in delivery order — the transcript
/// the host renders, which is what these tests assert on.
fn transcript(events: &[Value]) -> Vec<(String, String)> {
    events
        .iter()
        .filter(|event| common::kind(event) == "message")
        .map(|event| {
            (
                event["message"]["role"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                event_text(event),
            )
        })
        .collect()
}

/// The text of every `Message`-shaped history entry in `messages_json`.
fn history_texts(handle: *mut c_void) -> Vec<(String, String)> {
    let messages = common::messages_json(handle).expect("messages_json");
    messages
        .as_array()
        .expect("messages_json is an array")
        .iter()
        .map(|message| {
            let text = message["parts"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .map(|part| part["text"].as_str().unwrap_or_default())
                        .collect::<String>()
                })
                .unwrap_or_default();
            (
                message["role"].as_str().unwrap_or_default().to_string(),
                text,
            )
        })
        .collect()
}

/// The text of one captured request body's messages, in order (string content or
/// content blocks, whichever the cache flag chose).
fn request_texts(request: &common::CapturedRequest) -> Vec<String> {
    request.json()["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|message| match &message["content"] {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .map(|block| block["text"].as_str().unwrap_or_default())
                .collect::<String>(),
            _ => String::new(),
        })
        .collect()
}

/// Wait until the mock endpoint has received `count` requests, so a test acts on
/// a turn that is genuinely in flight (it is parked in the provider read behind
/// a gated reply).
fn await_requests(mock: &MockServer, count: usize, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while mock.request_count() < count {
        assert!(
            Instant::now() < deadline,
            "{what}: the endpoint never saw request {count}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Steering is accepted from another thread while the turn is parked in its
/// provider call; it reaches the model at the would-stop boundary of that same
/// run, lands in the event stream / `messages_json` / the JSONL log as an
/// ordinary user message, and never touches the request already in flight.
#[test]
fn a_steer_lands_mid_turn_and_enters_history_and_the_next_request() {
    const STEER: &str = "steer-marker-92ac";
    let gate = Arc::new(Gate::new());
    let mock = MockServer::start(vec![
        Reply::SseGated {
            payloads: vec![
                common::sse_text("First cut.", None),
                common::sse_text(" Finishing.", Some("stop")),
                common::sse_usage(10, 3, 13, None),
                SSE_DONE.to_string(),
            ],
            gate: Arc::clone(&gate),
        },
        text_reply("Steered answer."),
    ]);
    let (home, cwd) = common::scratch("steer-mid-turn");
    let options = common::options(&home, &cwd).base_url(&mock.base_url());
    let handle = common::create_ok(&options.to_json());

    let code = common::prompt_on_thread(handle, "start the turn");
    // The turn is parked in the first provider read: the steer cannot race the
    // stop boundary it is meant to land before.
    await_requests(&mock, 1, "steer mid-turn");
    assert_eq!(
        common::steer(handle, STEER),
        0,
        "the SDK rejected the steer: {:?}",
        common::last_error()
    );
    assert_eq!(
        common::last_error(),
        None,
        "an accepted steer leaves last_error empty"
    );
    gate.release();

    assert_eq!(
        common::await_code(&code, Duration::from_secs(30), "steered turn"),
        0,
        "the steered turn failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);

    // The steer is an ordinary user message between the two answers.
    assert_eq!(
        transcript(&events),
        vec![
            ("user".to_string(), "start the turn".to_string()),
            ("assistant".to_string(), "First cut. Finishing.".to_string()),
            ("user".to_string(), STEER.to_string()),
            ("assistant".to_string(), "Steered answer.".to_string()),
        ],
        "the steer must arrive as its own user message: {:?}",
        common::kinds(&events)
    );
    assert_eq!(
        history_texts(handle),
        transcript(&events),
        "messages_json must agree with the message events"
    );

    // The steer extended the run: one turn_finished, two iterations, two
    // requests — the in-flight first request never saw it.
    assert_eq!(
        common::kinds(&events)
            .iter()
            .filter(|kind| **kind == "turn_finished")
            .count(),
        1,
        "a steer continues the run, it does not start a second turn"
    );
    assert_eq!(
        common::kinds(&events)
            .iter()
            .filter(|kind| **kind == "turn")
            .count(),
        2,
        "the run took exactly one further iteration"
    );
    assert_eq!(mock.request_count(), 2);
    let requests = mock.requests();
    assert!(
        !request_texts(&requests[0]).iter().any(|text| text == STEER),
        "the request already in flight must not be rewritten: {:?}",
        request_texts(&requests[0])
    );
    assert!(
        request_texts(&requests[1]).iter().any(|text| text == STEER),
        "the next provider request must carry the steer: {:?}",
        request_texts(&requests[1])
    );

    // ... and it is persisted, so a resumed session still holds what the model
    // was told. The log is replayed through `messages_json` of a fresh handle.
    let logs = common::persisted_logs(&home);
    assert_eq!(logs.len(), 1, "expected one session log: {logs:?}");
    let logged: Vec<String> = common::log_records(&logs[0])
        .into_iter()
        .filter(|record| record["type"] == "message")
        .map(|record| {
            record["message"]["parts"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .map(|part| part["text"].as_str().unwrap_or_default())
                        .collect::<String>()
                })
                .unwrap_or_default()
        })
        .collect();
    assert!(
        logged.iter().any(|text| text == STEER),
        "the delivered steer must be in the JSONL log: {logged:?}"
    );

    common::dispose(handle);
}

/// A follow-up queued before the prompt is answered only after the agent's own
/// answer, inside the same run (one `turn_finished`, one `stop`).
#[test]
fn a_follow_up_queued_before_the_prompt_is_answered_after_the_first_answer() {
    const FOLLOW_UP: &str = "follow-up-marker-31b7";
    let mock = MockServer::start(vec![
        text_reply("Working on it."),
        text_reply("Answered the follow-up."),
    ]);
    let handle = common::mock_session("follow-up-before", &mock);

    assert_eq!(
        common::follow_up(handle, FOLLOW_UP),
        0,
        "the SDK rejected the follow-up: {:?}",
        common::last_error()
    );
    assert_eq!(
        common::last_error(),
        None,
        "an accepted follow-up leaves last_error empty"
    );
    assert_eq!(
        common::prompt(handle, "do the thing"),
        0,
        "the follow-up turn failed: {:?}",
        common::last_error()
    );
    let events = common::drain_until_turn_finished(handle);

    assert_eq!(
        transcript(&events),
        vec![
            ("user".to_string(), "do the thing".to_string()),
            ("assistant".to_string(), "Working on it.".to_string()),
            ("user".to_string(), FOLLOW_UP.to_string()),
            (
                "assistant".to_string(),
                "Answered the follow-up.".to_string()
            ),
        ],
        "the follow-up must be answered after the first answer: {:?}",
        common::kinds(&events)
    );
    assert_eq!(
        common::kinds(&events)
            .iter()
            .filter(|kind| **kind == "turn_finished")
            .count(),
        1,
        "a follow-up extends the turn, it does not fabricate a second one"
    );
    assert_eq!(
        common::kinds(&events)
            .iter()
            .filter(|kind| **kind == "stop")
            .count(),
        1,
        "one run has exactly one stop"
    );

    let requests = mock.requests();
    assert_eq!(requests.len(), 2, "the follow-up costs one more request");
    assert!(
        !request_texts(&requests[0])
            .iter()
            .any(|text| text == FOLLOW_UP),
        "the first request must not carry the follow-up: {:?}",
        request_texts(&requests[0])
    );
    assert!(
        request_texts(&requests[1])
            .iter()
            .any(|text| text == FOLLOW_UP),
        "the follow-up must reach the model on the next request: {:?}",
        request_texts(&requests[1])
    );

    common::dispose(handle);
}

/// `clear_pending` hands both queues back in push order, empties them, and
/// nothing withdrawn is ever delivered — the text is the host's again, not the
/// model's.
#[test]
fn clear_pending_hands_back_both_queues_and_nothing_withdrawn_is_delivered() {
    let mock = MockServer::start(vec![text_reply("Only the prompt.")]);
    let handle = common::mock_session("clear-pending", &mock);

    assert_eq!(common::steer(handle, "withdraw-steer-a"), 0);
    assert_eq!(common::steer(handle, "withdraw-steer-b"), 0);
    assert_eq!(common::follow_up(handle, "withdraw-follow-a"), 0);

    let pending = common::clear_pending(handle).expect("clear_pending");
    assert_eq!(
        pending,
        serde_json::json!({
            "steering": ["withdraw-steer-a", "withdraw-steer-b"],
            "follow_up": ["withdraw-follow-a"],
        }),
        "both queues come back in push order"
    );
    assert_eq!(
        common::last_error(),
        None,
        "a successful clear_pending clears last_error"
    );

    let empty = common::clear_pending(handle).expect("a second clear_pending");
    assert_eq!(
        empty,
        serde_json::json!({ "steering": [], "follow_up": [] }),
        "a second call finds both queues empty"
    );

    assert_eq!(
        common::prompt(handle, "only this"),
        0,
        "the turn after the withdrawal failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);

    let texts = request_texts(&mock.requests()[0]);
    for withdrawn in ["withdraw-steer-a", "withdraw-steer-b", "withdraw-follow-a"] {
        assert!(
            !texts.iter().any(|text| text == withdrawn),
            "withdrawn text {withdrawn:?} reached the model: {texts:?}"
        );
    }
    assert!(
        !history_texts(handle)
            .iter()
            .any(|(_, text)| text.starts_with("withdraw-")),
        "withdrawn text entered history: {:?}",
        history_texts(handle)
    );

    common::dispose(handle);
}

/// The queue is bounded: the 65th entry is an explicit error naming the
/// capacity, and everything accepted can still be withdrawn — no silent loss.
#[test]
fn a_full_queue_is_an_explicit_error_naming_the_capacity() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("full-queue", &mock);

    for index in 0..QUEUE_CAPACITY {
        assert_eq!(
            common::steer(handle, &format!("steer-{index}")),
            0,
            "entry {index} must fit the queue: {:?}",
            common::last_error()
        );
    }
    assert_eq!(
        common::steer(handle, "one too many"),
        -1,
        "the 65th steer must be rejected"
    );
    let message = common::last_error().expect("a full queue sets last_error");
    assert!(
        message.contains(&QUEUE_CAPACITY.to_string()),
        "the error must name the capacity: {message}"
    );

    let pending = common::clear_pending(handle).expect("clear_pending");
    let steering = pending["steering"].as_array().expect("a steering array");
    assert_eq!(
        steering.len(),
        QUEUE_CAPACITY,
        "the accepted entries all come back"
    );
    assert_eq!(steering[0], Value::from("steer-0"));
    assert_eq!(
        steering[QUEUE_CAPACITY - 1],
        Value::from(format!("steer-{}", QUEUE_CAPACITY - 1))
    );

    // The follow-up queue has its own bound: draining steering did not touch it.
    for index in 0..QUEUE_CAPACITY {
        assert_eq!(
            common::follow_up(handle, &format!("follow-up-{index}")),
            0,
            "follow-up {index} must fit its own queue: {:?}",
            common::last_error()
        );
    }
    assert_eq!(common::follow_up(handle, "one too many"), -1);
    let message = common::last_error().expect("a full follow-up queue sets last_error");
    assert!(
        message.contains(&QUEUE_CAPACITY.to_string()),
        "the error must name the capacity: {message}"
    );

    common::dispose(handle);
}

/// A disposed handle cannot swallow text: all three entry points fail through
/// `last_error`, exactly like every other fallible symbol.
#[test]
fn a_disposed_session_rejects_steering_follow_up_and_withdrawal() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("steering-disposed", &mock);
    common::dispose(handle);

    assert_eq!(common::steer(handle, "too late"), -1);
    let disposed = common::last_error().expect("a disposed handle sets last_error");
    assert!(
        disposed.contains("disposed"),
        "the SDK's disposed error should come through: {disposed}"
    );
    assert_eq!(common::follow_up(handle, "too late"), -1);
    assert_eq!(common::last_error().as_deref(), Some(disposed.as_str()));
    assert!(common::clear_pending(handle).is_none());
    assert_eq!(common::last_error().as_deref(), Some(disposed.as_str()));

    // NULL and unknown handles behave like every other fallible symbol too.
    let unknown = ptr::dangling_mut::<c_void>();
    for pointer in [ptr::null_mut::<c_void>(), unknown] {
        assert_eq!(common::steer(pointer, "nowhere"), -1);
        assert!(
            common::last_error().is_some(),
            "steer on {pointer:?} must error"
        );
        assert_eq!(common::follow_up(pointer, "nowhere"), -1);
        assert!(common::last_error().is_some());
        assert!(common::clear_pending(pointer).is_none());
        assert!(common::last_error().is_some());
    }
}

/// `NULL` text is rejected before the SDK is touched (the prompt symbol's rule),
/// and a rejected push leaves the queues empty.
#[test]
fn null_text_is_rejected_without_queueing_anything() {
    let mock = MockServer::start(vec![]);
    let handle = common::mock_session("null-text", &mock);

    assert_eq!(
        unsafe { slimcode_ffi::abi::steering::slimcode_session_steer(handle, ptr::null()) },
        -1
    );
    assert!(common::last_error().is_some());
    assert_eq!(
        unsafe { slimcode_ffi::abi::steering::slimcode_session_follow_up(handle, ptr::null()) },
        -1
    );
    assert!(common::last_error().is_some());
    assert_eq!(
        common::clear_pending(handle).expect("clear_pending"),
        serde_json::json!({ "steering": [], "follow_up": [] })
    );

    common::dispose(handle);
}
