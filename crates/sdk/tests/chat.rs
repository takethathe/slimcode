//! SDK part-based chat entry (ticket 02).
//!
//! These tests drive the public `AgentSession::chat` / `chat_async` surface
//! with the same scripted-provider seam used by the steering, follow-up and
//! exact-system-prompt tests: the injected provider records the message list
//! it receives, so assertions are on caller-visible behavior only.

use crate::common::*;

use std::sync::{Arc, Mutex};

use futures::executor::block_on;
use slimcode_sdk::{
    AfterIterationCtx, AgentMessage, AgentSessionOptions, IterationAction, Message, Part, Role,
    StopReason, create_agent_session,
};

/// Render events to comparable strings without requiring `PartialEq` on
/// `SdkEvent`.
fn shapes(events: &[slimcode_sdk::SdkEvent]) -> Vec<String> {
    events.iter().map(|event| format!("{event:?}")).collect()
}

fn user_parts(messages: &[Message]) -> Vec<Vec<Part>> {
    messages
        .iter()
        .filter(|message| message.role == Role::User)
        .map(|message| message.parts.clone())
        .collect()
}

#[test]
fn chat_sends_one_user_message_with_parts_in_order() {
    let (_guard, _home, cwd) = test_env("chat-parts-order");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider =
        FakeProvider::new(vec![vec![text("ok"), done_stop()]]).records_into(Arc::clone(&seen));
    let session = make_session(&cwd, Box::new(provider), vec![]);

    let parts = vec![
        Part::Text {
            text: "look".into(),
        },
        Part::image("data:image/png;base64,AAA"),
        Part::Text {
            text: "then explain".into(),
        },
    ];
    assert_eq!(
        session.chat(parts.clone()).expect("chat"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("recording lock");
    assert_eq!(calls.len(), 1, "one provider call per turn");
    let users: Vec<_> = calls[0]
        .iter()
        .filter(|message| message.role == Role::User)
        .collect();
    assert_eq!(users.len(), 1, "exactly one user message in the request");
    assert_eq!(users[0].parts, parts, "parts reach the provider in order");
}

#[test]
fn a_pure_image_chat_enters_history_as_a_user_message() {
    let (_guard, _home, cwd) = test_env("chat-pure-image");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider =
        FakeProvider::new(vec![vec![text("ok"), done_stop()]]).records_into(Arc::clone(&seen));
    let session = make_session(&cwd, Box::new(provider), vec![]);

    let parts = vec![Part::image("data:image/png;base64,PURE")];
    session.chat(parts.clone()).expect("chat");

    let calls = seen.lock().expect("recording lock");
    assert_eq!(user_parts(&calls[0]), vec![parts.clone()]);
    assert_eq!(calls[0].last().expect("user message").text_content(), "");
    let live = session.messages();
    match &live[0] {
        AgentMessage::Llm(message) => {
            assert_eq!(message.role, Role::User);
            assert_eq!(message.parts, parts);
        }
        other => panic!("expected an LLM user message, got {other:?}"),
    }
}

#[test]
fn chat_parts_reach_the_event_log_and_a_resumed_session() {
    let (_guard, home, cwd) = test_env("chat-resume");
    let recorder = Recorder::new();
    let session = make_session(
        &cwd,
        Box::new(FakeProvider::new(vec![vec![text("reply"), done_stop()]])),
        vec![],
    );
    let _unsubscribe = session.subscribe(recorder.listener());
    let parts = vec![
        Part::Text {
            text: "describe".into(),
        },
        Part::image("data:image/png;base64,LOGGED"),
    ];
    session.chat(parts.clone()).expect("chat");
    let id = session.session_id().to_string();

    let events = recorder.message_events();
    let expected = AgentMessage::llm(Message {
        role: Role::User,
        parts: parts.clone(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    assert_eq!(events[0].0, expected, "the message event carries the parts");

    let loaded = store_for(&home, &cwd).load(&id).expect("load session log");
    assert_eq!(
        loaded.session.messages[0], expected,
        "the log carries the parts"
    );
    assert_eq!(loaded.skipped_records, 0);

    session.dispose();
    let resumed = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(FakeProvider::new(Vec::new())))
            .with_session_id(id),
    )
    .expect("resume");
    assert_eq!(resumed.messages()[0], expected, "resume replays the parts");
}

#[test]
fn empty_and_textless_chat_rejections_consume_no_turn() {
    let (_guard, home, cwd) = test_env("chat-empty");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider =
        FakeProvider::new(vec![vec![text("reply"), done_stop()]]).records_into(Arc::clone(&seen));
    let session = make_session(&cwd, Box::new(provider), vec![]);
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    for invalid in [
        vec![],
        vec![Part::Text {
            text: String::new(),
        }],
        vec![Part::Text {
            text: " \t\n".into(),
        }],
        vec![
            Part::Text {
                text: String::new(),
            },
            Part::Text { text: "  ".into() },
        ],
    ] {
        let error = session.chat(invalid).expect_err("invalid chat is rejected");
        assert!(error.contains("must not be empty"), "error: {error}");
    }
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "no provider call"
    );
    assert!(recorder.events().is_empty(), "no events");
    assert_eq!(count_jsonl(&home.join("sessions")), 0, "no session log");

    // An image with empty text is valid and consumes exactly one turn.
    session
        .chat(vec![
            Part::Text {
                text: String::new(),
            },
            Part::image("data:image/png;base64,OK"),
        ])
        .expect("image-bearing chat");
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
}

#[test]
fn invalid_chat_is_rejected_before_taking_a_busy_turn_lock() {
    let (_guard, _home, cwd) = test_env("chat-empty-busy");
    let started = Arc::new(Mutex::new(false));
    let release = Arc::new(Mutex::new(false));
    let session = Arc::new(make_session(
        &cwd,
        Box::new(BlockingProvider {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
        vec![],
    ));
    let running = Arc::clone(&session);
    let handle = std::thread::spawn(move || running.chat(vec![Part::Text { text: "go".into() }]));
    wait_until(&started);

    let error = session.chat(vec![]).expect_err("empty list rejected");
    assert!(
        error.contains("must not be empty") && !error.contains("already running"),
        "validation must precede the turn lock: {error}"
    );
    *release.lock().expect("release lock") = true;
    handle.join().expect("turn thread").expect("running turn");
}

#[test]
fn chat_with_one_text_part_matches_prompt_request_and_events() {
    let (_guard, _home, cwd) = test_env("chat-equivalence");
    let seen_chat = Arc::new(Mutex::new(Vec::new()));
    let seen_prompt = Arc::new(Mutex::new(Vec::new()));
    let chat_session = make_session(
        &cwd,
        Box::new(
            FakeProvider::new(vec![vec![text("ok"), done_stop()]])
                .records_into(Arc::clone(&seen_chat)),
        ),
        vec![],
    );
    let prompt_session = make_session(
        &cwd,
        Box::new(
            FakeProvider::new(vec![vec![text("ok"), done_stop()]])
                .records_into(Arc::clone(&seen_prompt)),
        ),
        vec![],
    );
    let chat_recorder = Recorder::new();
    let prompt_recorder = Recorder::new();
    let _a = chat_session.subscribe(chat_recorder.listener());
    let _b = prompt_session.subscribe(prompt_recorder.listener());

    let chat_stop = chat_session
        .chat(vec![Part::Text {
            text: "same".into(),
        }])
        .expect("chat");
    let prompt_stop = prompt_session.prompt("same").expect("prompt");

    assert_eq!(chat_stop, prompt_stop);
    assert_eq!(
        *seen_chat.lock().expect("seen lock"),
        *seen_prompt.lock().expect("seen lock"),
        "the provider request must be identical"
    );
    assert_eq!(
        shapes(&chat_recorder.events()),
        shapes(&prompt_recorder.events()),
        "the observable events must be identical"
    );
    assert_eq!(chat_session.messages(), prompt_session.messages());
}

#[test]
fn chat_async_matches_the_synchronous_chat_turn() {
    let (_guard, _home, cwd) = test_env("chat-async");
    let seen_sync = Arc::new(Mutex::new(Vec::new()));
    let seen_async = Arc::new(Mutex::new(Vec::new()));
    let sync = make_session(
        &cwd,
        Box::new(
            FakeProvider::new(vec![vec![text("reply"), done_stop()]])
                .records_into(Arc::clone(&seen_sync)),
        ),
        vec![],
    );
    let async_session = Arc::new(make_session(
        &cwd,
        Box::new(
            FakeProvider::new(vec![vec![text("reply"), done_stop()]])
                .records_into(Arc::clone(&seen_async)),
        ),
        vec![],
    ));
    let sync_recorder = Recorder::new();
    let async_recorder = Recorder::new();
    let _a = sync.subscribe(sync_recorder.listener());
    let _b = async_session.subscribe(async_recorder.listener());

    let parts = vec![
        Part::Text {
            text: "look".into(),
        },
        Part::image("data:image/png;base64,ASYNC"),
    ];
    let sync_stop = sync.chat(parts.clone()).expect("sync chat");
    let async_stop = block_on(async_session.clone().chat_async(parts)).expect("async chat");

    assert_eq!(async_stop, sync_stop);
    assert_eq!(
        *seen_async.lock().expect("seen lock"),
        *seen_sync.lock().expect("seen lock"),
        "the async facade must send the same request"
    );
    assert_eq!(
        shapes(&async_recorder.events()),
        shapes(&sync_recorder.events()),
        "the async facade must emit the same events"
    );
    assert_eq!(async_session.messages(), sync.messages());
}

#[test]
fn invalid_chat_async_resolves_without_a_turn() {
    let (_guard, home, cwd) = test_env("chat-async-empty");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider =
        FakeProvider::new(vec![vec![text("reply"), done_stop()]]).records_into(Arc::clone(&seen));
    let session = Arc::new(make_session(&cwd, Box::new(provider), vec![]));

    let error = block_on(session.clone().chat_async(vec![])).expect_err("empty chat rejected");
    assert!(error.contains("must not be empty"), "error: {error}");
    assert!(seen.lock().expect("seen lock").is_empty());
    assert_eq!(count_jsonl(&home.join("sessions")), 0);
}

#[test]
fn steering_and_follow_up_still_apply_to_a_chat_turn() {
    let (_guard, _home, cwd) = test_env("chat-steering-follow-up");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(vec![
        vec![text("first answer"), done_stop()],
        vec![text("follow-up answer"), done_stop()],
    ])
    .records_into(Arc::clone(&seen));
    let session = make_session(&cwd, Box::new(provider), vec![]);
    session.steer("STEER::queued").expect("steer");
    session.follow_up("FU::queued").expect("follow up");

    session
        .chat(vec![
            Part::Text { text: "go".into() },
            Part::image("data:image/png;base64,IMG"),
        ])
        .expect("chat");

    let calls = seen.lock().expect("seen lock");
    assert_eq!(calls.len(), 2, "the follow-up buys one more request");
    let first_texts: Vec<String> = calls[0]
        .iter()
        .filter(|message| message.role == Role::User)
        .map(|message| message.text_content())
        .collect();
    assert_eq!(
        first_texts,
        vec!["go".to_string(), "STEER::queued".to_string()],
        "steering joins the first request"
    );
    assert!(
        user_parts(&calls[0])[0].contains(&Part::image("data:image/png;base64,IMG")),
        "the chat parts stay on the prompt message"
    );
    let second_texts: Vec<String> = calls[1]
        .iter()
        .filter(|message| message.role == Role::User)
        .map(|message| message.text_content())
        .collect();
    assert!(
        second_texts.iter().any(|text| text == "FU::queued"),
        "the follow-up is answered at the would-stop boundary: {second_texts:?}"
    );
}

#[test]
fn a_chat_turn_is_single_flight_with_prompt_and_chat() {
    let (_guard, _home, cwd) = test_env("chat-single-flight");
    let started = Arc::new(Mutex::new(false));
    let release = Arc::new(Mutex::new(false));
    let session = Arc::new(make_session(
        &cwd,
        Box::new(BlockingProvider {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
        vec![],
    ));
    let running = Arc::clone(&session);
    let handle = std::thread::spawn(move || {
        running.chat(vec![Part::Text {
            text: "first".into(),
        }])
    });
    wait_until(&started);

    for error in [
        session.prompt("second").expect_err("prompt blocked"),
        session
            .chat(vec![Part::Text {
                text: "second".into(),
            }])
            .expect_err("chat blocked"),
    ] {
        assert!(
            error.contains("a turn is already running"),
            "error: {error}"
        );
    }
    *release.lock().expect("release lock") = true;
    handle.join().expect("turn thread").expect("first turn");
}

#[test]
fn the_after_iteration_hook_runs_for_a_chat_turn() {
    let (_guard, _home, cwd) = test_env("chat-hook");
    let iterations = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&iterations);
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(
                FakeProvider::new(vec![
                    vec![tc_start(0, "c1", "probe"), tc_args(0, "{}"), done_tools()],
                    vec![text("ok"), done_stop()],
                ])
                .records_into(Arc::clone(&seen)),
            ))
            .with_tools(vec![probe_tool()])
            .with_after_iteration(Arc::new(move |ctx: &mut AfterIterationCtx| {
                recorded
                    .lock()
                    .expect("iterations lock")
                    .push(ctx.iteration);
                Ok(IterationAction::Continue)
            })),
    )
    .expect("session");

    session
        .chat(vec![Part::Text { text: "go".into() }])
        .expect("chat");
    assert_eq!(*iterations.lock().expect("iterations lock"), vec![1]);
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        2,
        "tool call then answer"
    );
}
