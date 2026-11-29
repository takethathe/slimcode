//! Behavioral tests for **steering** (ADR-0033 D3/D5/D6): a host can push text
//! from any thread while a turn runs; the text enters **Message history** as an
//! ordinary user message before the next provider request, or at the would-stop
//! boundary when the agent was already finishing, and reaches the session, the
//! JSONL log and `SdkEvent::Message` through the one message sink.
//!
//! Everything is driven through the public `AgentSession` API with a scripted
//! provider; the provider records the exact message list handed to every
//! `chat` call so the assertions read as "what the model saw on call N".

use crate::common;

use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use slimcode_app::{
    CancelToken, Delta, Message, Provider, ProviderConfig, Role, StopReason, TokenUsage, ToolSpec,
};
use slimcode_sdk::{AgentSession, SdkEvent};

use crate::common::{
    Recorder, done_stop, done_tools, make_session, probe_tool, store_for, tc_args, tc_start,
    test_env, text,
};

/// A scripted provider that records the message list of every `chat` and calls
/// back with the 0-based call index after the snapshot is taken. The callback
/// is the deterministic seam for "an external actor pushed mid-turn" — no real
/// clock, thread or network.
struct CallbackProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    on_chat: Arc<dyn Fn(usize) + Send + Sync>,
}

impl Provider for CallbackProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.seen.lock().expect("seen lock").push(messages.to_vec());
        let n = self.calls;
        self.calls += 1;
        (self.on_chat)(n);
        for delta in self.script.get(n).cloned().unwrap_or_default() {
            on_delta(delta)?;
        }
        Ok(None)
    }
}

/// A provider that parks inside the first `chat` until the test releases it,
/// recording the message list of every call. It exists so a **real** second
/// thread can steer a provably running turn.
struct ParkingProvider {
    call: usize,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    started: Arc<Mutex<bool>>,
    release: Arc<Mutex<bool>>,
}

impl Provider for ParkingProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.seen.lock().expect("seen lock").push(messages.to_vec());
        let call = self.call;
        self.call += 1;
        if call == 0 {
            *self.started.lock().expect("started lock") = true;
            while !*self.release.lock().expect("release lock") {
                std::thread::sleep(Duration::from_millis(1));
            }
            // A tool call keeps the turn alive across the steering push, so
            // the text must enter the *next* provider request, not this one.
            on_delta(tc_start(0, "call_1", "probe"))?;
            on_delta(tc_args(0, "{}"))?;
            on_delta(done_tools())?;
        } else {
            on_delta(text("done"))?;
            on_delta(done_stop())?;
        }
        Ok(None)
    }
}

/// The text of every user message in one provider-visible message list.
fn user_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text_content())
        .collect()
}

/// Two calls: first calls a tool (so the loop turns again), then stops.
fn two_call_script() -> Vec<Vec<Delta>> {
    vec![
        vec![
            text("checking "),
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]
}

/// Build a session whose provider invokes `on_chat` on every call, and whose
/// slot is filled with the session itself once it exists, so the callback can
/// call `steer` mid-turn through the public API.
fn session_with_callback(
    cwd: &std::path::Path,
    script: Vec<Vec<Delta>>,
    seen: &Arc<Mutex<Vec<Vec<Message>>>>,
    on_chat: impl Fn(usize, &AgentSession) + Send + Sync + 'static,
) -> Arc<AgentSession> {
    let slot: Arc<OnceLock<Arc<AgentSession>>> = Arc::new(OnceLock::new());
    let provider_slot = Arc::clone(&slot);
    let provider = CallbackProvider {
        script,
        calls: 0,
        seen: Arc::clone(seen),
        on_chat: Arc::new(move |n| {
            if let Some(session) = provider_slot.get() {
                on_chat(n, session);
            }
        }),
    };
    let session = Arc::new(make_session(cwd, Box::new(provider), vec![probe_tool()]));
    assert!(slot.set(Arc::clone(&session)).is_ok(), "slot set once");
    session
}

#[test]
fn steering_during_a_turn_enters_the_next_iteration_only() {
    let (_guard, _home, cwd) = test_env("steer-next-iteration");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = session_with_callback(&cwd, two_call_script(), &seen, |n, s| {
        // The external actor pushes between call 0 and call 1.
        if n == 0 {
            s.steer("STEER::mid-turn").expect("steer");
        }
    });

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 2, "a tool call forces a second provider call");
    let first = user_texts(&calls[0]);
    let second = user_texts(&calls[1]);
    assert!(
        !first.iter().any(|t| t.contains("STEER")),
        "the current turn's model call must not see the steering message: {first:?}"
    );
    assert!(
        second.iter().any(|t| t == "STEER::mid-turn"),
        "the next iteration must see the steering message as a user message: {second:?}"
    );
}

#[test]
fn steering_before_a_turn_is_the_first_iteration_input() {
    let (_guard, _home, cwd) = test_env("steer-first-iteration");
    let seen = Arc::new(Mutex::new(Vec::new()));
    // No callback pushes: the steering message is queued before `prompt`.
    let session = session_with_callback(&cwd, two_call_script(), &seen, |_n, _s| {});
    session
        .steer("STEER::queued-task")
        .expect("steer before turn");

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    let first = user_texts(&calls[0]);
    assert_eq!(
        first,
        vec!["hi".to_string(), "STEER::queued-task".to_string()],
        "a pre-turn steering message must follow the prompt in the very first iteration"
    );
}

#[test]
fn a_batch_keeps_push_order_and_a_later_push_waits_for_the_next_iteration() {
    let (_guard, _home, cwd) = test_env("steer-order");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        vec![
            text("checking "),
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![
            text("checking "),
            tc_start(0, "call_2", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ];
    let session = session_with_callback(&cwd, script, &seen, |n, s| {
        if n == 0 {
            for tag in ["A", "B", "C"] {
                s.steer(tag).expect("steer batch");
            }
        } else if n == 1 {
            // Pushed after the first drain: must wait for call 2.
            s.steer("D").expect("steer later");
        }
    });

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    let first = user_texts(&calls[0]);
    let second = user_texts(&calls[1]);
    let third = user_texts(&calls[2]);
    assert!(
        !first
            .iter()
            .any(|t| ["A", "B", "C", "D"].contains(&t.as_str()))
    );
    // One batch drains in push order.
    let steered_second: Vec<&String> = second
        .iter()
        .filter(|t| ["A", "B", "C", "D"].contains(&t.as_str()))
        .collect();
    assert_eq!(
        steered_second,
        vec!["A", "B", "C"],
        "a batch must drain in push order: {second:?}"
    );
    // The message pushed after the drain cannot leak into the same iteration.
    assert!(
        !second.iter().any(|t| t == "D"),
        "a push after the drain must not enter this iteration: {second:?}"
    );
    assert!(
        third.iter().any(|t| t == "D"),
        "the post-drain push must enter the following iteration: {third:?}"
    );
}

#[test]
fn steering_during_the_final_answer_prevents_the_stop() {
    let (_guard, _home, cwd) = test_env("steer-would-stop");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        vec![text("first answer"), done_stop()],
        vec![text("second answer"), done_stop()],
    ];
    let session = session_with_callback(&cwd, script, &seen, |n, s| {
        if n == 0 {
            // Typed while the model was producing its final answer.
            s.steer("STEER::late").expect("steer");
        }
    });
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    let stop = session.prompt("hi").expect("prompt");

    assert_eq!(stop, StopReason::Completed);
    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(
        calls.len(),
        2,
        "the late steer must be answered in the same run, not stranded"
    );
    assert!(
        user_texts(&calls[1]).iter().any(|t| t == "STEER::late"),
        "the extra iteration must carry the late steering message: {:?}",
        user_texts(&calls[1])
    );
    // One turn boundary: a single authoritative end signal for the whole run.
    let finished = recorder
        .events()
        .into_iter()
        .filter(|e| matches!(e, SdkEvent::TurnFinished { .. }))
        .count();
    assert_eq!(finished, 1, "the extra iteration is not a second turn");
    // The delivered text follows the answer it interrupted.
    let session_texts: Vec<String> = session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect();
    assert!(
        session_texts
            .windows(3)
            .any(|w| w == ["first answer", "STEER::late", "second answer"]),
        "delivery order must be answer → steering → new answer: {session_texts:?}"
    );
}

#[test]
fn delivered_steering_reaches_the_session_the_log_and_the_event_stream() {
    let (_guard, home, cwd) = test_env("steer-history");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = session_with_callback(&cwd, two_call_script(), &seen, |n, s| {
        if n == 0 {
            s.steer("STEER::logged").expect("steer");
        }
    });
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    session.prompt("hi").expect("prompt");

    // 1. Message history, in delivery order: the steering message sits after
    //    the previous iteration's tool result and before the next request.
    let live: Vec<String> = session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect();
    let steer_at = live
        .iter()
        .position(|t| t == "STEER::logged")
        .expect("steering message in session.messages");
    assert_eq!(live[steer_at - 1], "probed");
    assert_eq!(live[steer_at + 1], "done");

    // 2. The same entry is announced through the one message sink, in order.
    let events: Vec<String> = recorder
        .message_events()
        .into_iter()
        .map(|(m, _)| m.text_content())
        .collect();
    let steer_event = events
        .iter()
        .position(|t| t == "STEER::logged")
        .expect("steering message as SdkEvent::Message");
    assert_eq!(events[steer_event - 1], "probed");
    assert_eq!(events[steer_event + 1], "done");
    let (_, usage) = recorder.message_events()[steer_event];
    assert_eq!(usage, None, "a delivered user message carries no usage");

    // 3. The persisted JSONL replays exactly the live history.
    let store = store_for(&home, &cwd);
    let outcome = store.load(session.session_id()).expect("load");
    assert_eq!(outcome.session.messages, session.messages());
}

#[test]
fn a_real_second_thread_can_steer_a_running_turn() {
    let (_guard, _home, cwd) = test_env("steer-thread");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Mutex::new(false));
    let release = Arc::new(Mutex::new(false));
    let session = Arc::new(make_session(
        &cwd,
        Box::new(ParkingProvider {
            call: 0,
            seen: Arc::clone(&seen),
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
        vec![probe_tool()],
    ));

    let turn = std::thread::spawn({
        let session = Arc::clone(&session);
        move || session.prompt("hi")
    });
    common::wait_until(&started);

    // The steering call happens on its own OS thread while the turn is parked
    // inside the provider. It must return before the turn is released: the
    // queue lives outside the session lock.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn({
        let session = Arc::clone(&session);
        move || {
            let _ = tx.send(session.steer("STEER::thread"));
        }
    });
    let steer_result = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("steer must not wait on the running turn");
    steer_result.expect("steer from a second thread");

    *release.lock().expect("release lock") = true;
    assert_eq!(
        turn.join().expect("turn thread").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 2);
    assert!(
        !user_texts(&calls[0]).iter().any(|t| t == "STEER::thread"),
        "the parked request must not see text pushed after it started"
    );
    assert!(
        user_texts(&calls[1]).iter().any(|t| t == "STEER::thread"),
        "the next iteration must carry the threaded steering message: {:?}",
        user_texts(&calls[1])
    );
}

#[test]
fn steer_reports_a_full_queue_instead_of_dropping_silently() {
    let (_guard, _home, cwd) = test_env("steer-full");
    let session = make_session(
        &cwd,
        Box::new(CallbackProvider {
            script: vec![vec![text("ok"), done_stop()]],
            calls: 0,
            seen: Arc::new(Mutex::new(Vec::new())),
            on_chat: Arc::new(|_| {}),
        }),
        Vec::new(),
    );

    let mut accepted = 0usize;
    let result = loop {
        match session.steer(format!("m{accepted}")) {
            Ok(()) => accepted += 1,
            Err(e) => break e,
        }
        assert!(accepted < 10_000, "the queue must be bounded");
    };
    assert_eq!(accepted, 64, "the bound is exactly the exported capacity");
    assert!(
        result.contains("full") && result.contains("64"),
        "a full queue must name the capacity explicitly: {result}"
    );
}

#[test]
fn disposing_with_pending_steering_neither_panics_nor_blocks() {
    let (_guard, _home, cwd) = test_env("steer-dispose");
    let session = make_session(
        &cwd,
        Box::new(CallbackProvider {
            script: vec![],
            calls: 0,
            seen: Arc::new(Mutex::new(Vec::new())),
            on_chat: Arc::new(|_| {}),
        }),
        Vec::new(),
    );
    for tag in ["A", "B", "C"] {
        session.steer(tag).expect("steer");
    }
    session.dispose();
    // Dropping a disposed session with a non-empty queue must not hang or
    // panic; reaching the end of the test proves it.
    drop(session);
}
