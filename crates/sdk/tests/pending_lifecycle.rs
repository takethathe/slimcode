//! Behavioral tests for the pending-input lifecycle (ADR-0033 D5/D7):
//! withdrawing undelivered text, disposal, and the rule that a turn which ends
//! cancelled or failed keeps whatever the host queued instead of silently
//! dropping it.
//!
//! Everything is driven through the public `AgentSession` API with a scripted
//! provider; the provider records the exact message list handed to every
//! `chat` call, so an assertion reads as "what the model saw on call N".

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slimcode_app::{
    CancelToken, Delta, Message, Provider, ProviderConfig, Role, StopReason, TokenUsage, ToolSpec,
};
use slimcode_sdk::AgentSession;

use common::{
    FakeProvider, done_stop, done_tools, make_session, probe_tool, tc_args, tc_start, test_env,
    text, wait_until,
};

/// The text of every user message in one provider-visible message list.
fn user_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text_content())
        .collect()
}

/// The text of every message in the session's live history.
fn history(session: &AgentSession) -> Vec<String> {
    session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect()
}

#[test]
fn clear_pending_returns_both_queues_in_push_order_and_never_delivers() {
    let (_guard, _home, cwd) = test_env("pending-withdraw");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = make_session(
        &cwd,
        Box::new(FakeProvider::new(vec![vec![text("ok"), done_stop()]]).records_into(seen.clone())),
        Vec::new(),
    );
    session.steer("steer one").expect("steer");
    session.steer("steer two").expect("steer");
    session.follow_up("follow one").expect("follow_up");
    session.follow_up("follow two").expect("follow_up");

    // Each queue comes back in push order, under its own name.
    let pending = session.clear_pending();
    assert_eq!(pending.steering, ["steer one", "steer two"]);
    assert_eq!(pending.follow_up, ["follow one", "follow two"]);

    // Withdrawing an empty pair is an empty answer, not an error.
    let empty = session.clear_pending();
    assert!(empty.steering.is_empty(), "steering: {:?}", empty.steering);
    assert!(
        empty.follow_up.is_empty(),
        "follow_up: {:?}",
        empty.follow_up
    );

    // None of the withdrawn text is ever delivered.
    assert_eq!(
        session.prompt("hello").expect("prompt"),
        StopReason::Completed
    );
    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        user_texts(&calls[0]),
        ["hello"],
        "withdrawn text must never reach the provider"
    );
    assert_eq!(
        history(&session),
        ["hello", "ok"],
        "withdrawn text must never enter the session history"
    );
}

#[test]
fn dispose_clears_both_queues_and_rejects_later_calls() {
    let (_guard, _home, cwd) = test_env("pending-dispose");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = make_session(
        &cwd,
        Box::new(FakeProvider::new(vec![]).records_into(seen.clone())),
        Vec::new(),
    );
    session.steer("steer").expect("steer");
    session.follow_up("follow").expect("follow_up");

    session.dispose();

    // Both queues are gone, and with them the text — disposal is the one exit
    // that does not hand anything back.
    let pending = session.clear_pending();
    assert!(
        pending.steering.is_empty(),
        "steering: {:?}",
        pending.steering
    );
    assert!(
        pending.follow_up.is_empty(),
        "follow_up: {:?}",
        pending.follow_up
    );

    // Every later entry point fails instead of swallowing text.
    let err = session.steer("after dispose").expect_err("steer must fail");
    assert!(err.contains("session is disposed"), "err: {err}");
    let err = session
        .follow_up("after dispose")
        .expect_err("follow_up must fail");
    assert!(err.contains("session is disposed"), "err: {err}");
    let err = session
        .prompt("after dispose")
        .expect_err("prompt must fail");
    assert!(err.contains("session is disposed"), "err: {err}");
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        0,
        "no provider request may be made after dispose"
    );
}

#[test]
fn dispose_is_idempotent_and_callable_from_any_thread() {
    let (_guard, _home, cwd) = test_env("pending-dispose-threads");
    let session = Arc::new(make_session(
        &cwd,
        Box::new(FakeProvider::new(vec![])),
        Vec::new(),
    ));
    session.steer("pending").expect("steer");
    session.follow_up("pending").expect("follow_up");

    // Two disposal rounds from four threads: every call returns and none
    // panics, so a host that disposes twice from different threads is safe.
    for _ in 0..2 {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let session = Arc::clone(&session);
                std::thread::spawn(move || session.dispose())
            })
            .collect();
        for handle in handles {
            handle.join().expect("dispose thread");
        }
    }

    let err = session.steer("after dispose").expect_err("steer must fail");
    assert!(err.contains("session is disposed"), "err: {err}");
}

/// A provider that records the message list of every `chat` and parks inside
/// call `park_on` until the test releases it: the deterministic way for the
/// test thread to act (`steer` / `follow_up` / `abort` / `clear_pending`) while
/// a request is provably in flight. Calls answer from `script`; `fail_on` makes
/// one of them error, so the failed-turn path is observable too.
struct ParkedProvider {
    script: Vec<Vec<Delta>>,
    fail_on: Option<usize>,
    park_on: usize,
    calls: usize,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    started: Arc<Mutex<bool>>,
    release: Arc<Mutex<bool>>,
}

impl Provider for ParkedProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.seen.lock().expect("seen lock").push(messages.to_vec());
        let call = self.calls;
        self.calls += 1;
        if call == self.park_on {
            *self.started.lock().expect("started lock") = true;
            while !*self.release.lock().expect("release lock") {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        if self.fail_on == Some(call) {
            return Err("provider exploded".to_string());
        }
        for delta in self.script.get(call).cloned().unwrap_or_default() {
            on_delta(delta)?;
        }
        Ok(None)
    }
}

/// A session whose first provider call parks, plus the handles the test uses to
/// act while it is parked.
struct Parked {
    session: Arc<AgentSession>,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    started: Arc<Mutex<bool>>,
    release: Arc<Mutex<bool>>,
}

fn parked_session(
    cwd: &Path,
    script: Vec<Vec<Delta>>,
    fail_on: Option<usize>,
    park_on: usize,
    tools: Vec<slimcode_app::Tool>,
) -> Parked {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Mutex::new(false));
    let release = Arc::new(Mutex::new(false));
    let provider = ParkedProvider {
        script,
        fail_on,
        park_on,
        calls: 0,
        seen: seen.clone(),
        started: started.clone(),
        release: release.clone(),
    };
    Parked {
        session: Arc::new(make_session(cwd, Box::new(provider), tools)),
        seen,
        started,
        release,
    }
}

/// Run one turn that ends while its first request is in flight: the caller
/// steers from the test thread (optionally queueing a follow-up too), ends the
/// turn (cancel / failure), and returns the stop reason. Everything queued
/// mid-turn stays pending.
fn park_then_end(
    parked: &Parked,
    cancel: bool,
    queued_follow_up: Option<&str>,
) -> Result<StopReason, String> {
    let session = Arc::clone(&parked.session);
    let handle = std::thread::spawn(move || session.prompt("first"));
    wait_until(&parked.started);
    parked.session.steer("STEER::too-late").expect("steer");
    if let Some(text) = queued_follow_up {
        parked.session.follow_up(text).expect("follow_up");
    }
    if cancel {
        parked.session.abort();
    }
    *parked.release.lock().expect("release lock") = true;
    handle.join().expect("prompt thread")
}

#[test]
fn clear_pending_reports_steering_demoted_by_a_cancelled_turn_under_follow_up() {
    let (_guard, _home, cwd) = test_env("pending-demote-cancelled");
    let parked = parked_session(
        &cwd,
        vec![vec![text("interrupted"), done_stop()]],
        None,
        0,
        Vec::new(),
    );

    assert_eq!(
        park_then_end(&parked, true, Some("FOLLOW::queued")).expect("prompt"),
        StopReason::Cancelled
    );

    // The demoted steer is reported under `follow_up` — that is where it now
    // waits (ADR-0033 D7) — and it appends behind what was already queued.
    let pending = parked.session.clear_pending();
    assert!(
        pending.steering.is_empty(),
        "nothing may stay in steering: {:?}",
        pending.steering
    );
    assert_eq!(pending.follow_up, ["FOLLOW::queued", "STEER::too-late"]);
}

#[test]
fn clear_pending_reports_steering_demoted_by_a_failed_turn_under_follow_up() {
    let (_guard, _home, cwd) = test_env("pending-demote-failed");
    let parked = parked_session(
        &cwd,
        vec![vec![text("doomed"), done_stop()]],
        Some(0),
        0,
        Vec::new(),
    );

    let err = park_then_end(&parked, false, None).expect_err("the turn fails");
    assert!(err.contains("provider exploded"), "err: {err}");

    let pending = parked.session.clear_pending();
    assert!(
        pending.steering.is_empty(),
        "nothing may stay in steering: {:?}",
        pending.steering
    );
    assert_eq!(pending.follow_up, ["STEER::too-late"]);
}

#[test]
fn a_cancelled_turn_keeps_pending_text_for_the_next_turn_which_answers_it_at_would_stop() {
    let (_guard, _home, cwd) = test_env("pending-survives-cancelled");
    let parked = parked_session(
        &cwd,
        vec![
            // Turn 1: interrupted, so the steer never ships.
            vec![text("interrupted"), done_stop()],
            // Turn 2: the prompt's first answer, then the demoted follow-up's.
            vec![text("answer one"), done_stop()],
            vec![text("answer two"), done_stop()],
        ],
        None,
        0,
        Vec::new(),
    );

    assert_eq!(
        park_then_end(&parked, true, None).expect("prompt"),
        StopReason::Cancelled
    );
    // The cancelled turn neither delivered nor discarded the text.
    assert!(
        !history(&parked.session)
            .iter()
            .any(|t| t == "STEER::too-late"),
        "cancelled turn history: {:?}",
        history(&parked.session)
    );
    assert_eq!(
        parked.session.prompt("second").expect("prompt"),
        StopReason::Completed
    );

    let calls = parked.seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        user_texts(&calls[1]),
        ["first", "second"],
        "demoted text must not ride the next prompt's first request"
    );
    assert_eq!(
        user_texts(&calls[2]),
        ["first", "second", "STEER::too-late"],
        "the next turn answers it at its own would-stop"
    );
    assert_eq!(
        history(&parked.session),
        [
            "first",
            "second",
            "answer one",
            "STEER::too-late",
            "answer two"
        ],
        "the demoted text lands after the answer it was too late for"
    );
    // Delivered text is consumed, not retained.
    let pending = parked.session.clear_pending();
    assert!(pending.steering.is_empty() && pending.follow_up.is_empty());
}

#[test]
fn withdrawing_mid_turn_leaves_the_request_in_flight_and_delivered_messages_alone() {
    let (_guard, _home, cwd) = test_env("pending-withdraw-midturn");
    let parked = parked_session(
        &cwd,
        vec![
            // Call 1: a tool call keeps the turn alive, so the steer queued
            // before the prompt ships in this request.
            vec![
                tc_start(0, "call_1", "probe"),
                tc_args(0, "{}"),
                done_tools(),
            ],
            // Call 2 parks: the host withdraws while this request is in flight.
            vec![text("first answer"), done_stop()],
        ],
        None,
        1,
        vec![probe_tool()],
    );
    parked.session.steer("STEER::early").expect("steer");

    let session = Arc::clone(&parked.session);
    let handle = std::thread::spawn(move || session.prompt("hello"));
    wait_until(&parked.started);

    // Mid-turn withdrawal: both queues empty while call 2 is parked.
    parked.session.steer("STEER::late").expect("steer");
    parked.session.follow_up("FOLLOW::late").expect("follow_up");
    let pending = parked.session.clear_pending();
    assert_eq!(pending.steering, ["STEER::late"]);
    assert_eq!(pending.follow_up, ["FOLLOW::late"]);

    *parked.release.lock().expect("release lock") = true;
    // The request that was in flight when the host withdrew finishes normally.
    assert_eq!(
        handle.join().expect("prompt thread").expect("prompt"),
        StopReason::Completed
    );

    let calls = parked.seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 2);
    // The already-delivered steer stayed where it was: in the request that was
    // parked, in the next one's history, and in the session.
    assert_eq!(user_texts(&calls[0]), ["hello", "STEER::early"]);
    assert_eq!(user_texts(&calls[1]), ["hello", "STEER::early"]);
    assert!(
        !history(&parked.session)
            .iter()
            .any(|t| t.contains("::late")),
        "withdrawn text must not enter the history: {:?}",
        history(&parked.session)
    );
    // The tool-call turn's empty assistant message and the tool result sit
    // between them, exactly as without any withdrawal.
    assert_eq!(
        history(&parked.session),
        ["hello", "STEER::early", "", "probed", "first answer"],
        "the delivered steer and the parked request's answer are intact"
    );
}
