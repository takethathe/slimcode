//! Behavioral tests for **follow-up messages** (ADR-0033 D3/D4/D5/D7, spec
//! §4–5): text a host queues while a turn runs, answered only when the agent
//! would otherwise stop — the same run takes exactly one more iteration instead
//! of ending and waiting for a new prompt — plus the end-of-turn demotion of
//! steering that never reached a provider request.
//!
//! Everything is driven through the public `AgentSession` API with a scripted
//! provider; the provider records the exact message list handed to every `chat`
//! call so the assertions read as "what the model saw on call N".

use crate::common;

use std::sync::{Arc, Mutex, OnceLock};

use slimcode_app::{
    CancelToken, Delta, Message, Provider, ProviderConfig, Role, StopReason, TokenUsage, ToolSpec,
};
use slimcode_sdk::{AgentSession, SdkEvent};

use crate::common::{
    Recorder, done_stop, done_tools, make_session, probe_tool, store_for, tc_args, tc_start,
    test_env, text,
};

/// A scripted provider that records the message list of every `chat` and calls
/// back with the 0-based call index after the snapshot is taken. The callback is
/// the deterministic seam for "the host queued text mid-turn" — no real clock,
/// thread or network. `fail_on` makes that one call fail, so the errored turn
/// path is observable too.
struct CallbackProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    on_chat: Arc<dyn Fn(usize) + Send + Sync>,
    fail_on: Option<usize>,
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
        if self.fail_on == Some(n) {
            return Err("provider exploded".to_string());
        }
        for delta in self.script.get(n).cloned().unwrap_or_default() {
            on_delta(delta)?;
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

/// First call calls a tool (so the loop turns again), then the second answer
/// stops; a follow-up queued during the turn buys the third.
fn tool_then_two_answers() -> Vec<Vec<Delta>> {
    vec![
        vec![
            text("checking "),
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("first answer"), done_stop()],
        vec![text("second answer"), done_stop()],
    ]
}

/// Build a session whose provider invokes `on_chat` on every call, and whose
/// slot is filled with the session itself once it exists, so the callback can
/// call `follow_up` mid-turn through the public API.
fn session_with_callback(
    cwd: &std::path::Path,
    script: Vec<Vec<Delta>>,
    seen: &Arc<Mutex<Vec<Vec<Message>>>>,
    on_chat: impl Fn(usize, &AgentSession) + Send + Sync + 'static,
) -> Arc<AgentSession> {
    session_with_failure(cwd, script, seen, None, on_chat)
}

/// [`session_with_callback`] with one scripted provider failure.
fn session_with_failure(
    cwd: &std::path::Path,
    script: Vec<Vec<Delta>>,
    seen: &Arc<Mutex<Vec<Vec<Message>>>>,
    fail_on: Option<usize>,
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
        fail_on,
    };
    let session = Arc::new(make_session(cwd, Box::new(provider), vec![probe_tool()]));
    assert!(slot.set(Arc::clone(&session)).is_ok(), "slot set once");
    session
}

#[test]
fn a_follow_up_queued_mid_turn_is_answered_when_the_agent_would_stop() {
    let (_guard, _home, cwd) = test_env("follow-up-would-stop");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = session_with_callback(&cwd, tool_then_two_answers(), &seen, |n, s| {
        // Queued while the agent is still working on its first answer.
        if n == 0 {
            s.follow_up("FU::after-you-finish").expect("follow up");
        }
    });
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    let stop = session.prompt("hi").expect("prompt");

    assert_eq!(stop, StopReason::Completed);
    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(
        calls.len(),
        3,
        "the would-stop boundary must buy exactly one more request"
    );
    assert!(
        !user_texts(&calls[1]).iter().any(|t| t.contains("FU::")),
        "the follow-up must not run in front of the answer it waited for: {:?}",
        user_texts(&calls[1])
    );
    assert!(
        user_texts(&calls[2])
            .iter()
            .any(|t| t == "FU::after-you-finish"),
        "the extra iteration must carry the follow-up as a user message: {:?}",
        user_texts(&calls[2])
    );
    // One turn boundary: the extension is not a second turn.
    let finished = recorder
        .events()
        .into_iter()
        .filter(|e| matches!(e, SdkEvent::TurnFinished { .. }))
        .count();
    assert_eq!(
        finished, 1,
        "a follow-up extends the run, not the turn count"
    );
    // Delivery order: the answer, then the follow-up, then its answer.
    let texts: Vec<String> = session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect();
    assert!(
        texts
            .windows(3)
            .any(|w| w == ["first answer", "FU::after-you-finish", "second answer"]),
        "the follow-up must follow the answer that triggered the stop: {texts:?}"
    );
}

#[test]
fn a_follow_up_queued_before_the_prompt_is_answered_after_the_first_answer() {
    let (_guard, _home, cwd) = test_env("follow-up-before-turn");
    let seen = Arc::new(Mutex::new(Vec::new()));
    // No callback queues anything: the follow-up is there before `prompt`.
    let session = session_with_callback(&cwd, tool_then_two_answers(), &seen, |_n, _s| {});
    session
        .follow_up("FU::queued-first")
        .expect("follow up before turn");

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        user_texts(&calls[0]),
        vec!["hi".to_string()],
        "a pre-turn follow-up must not enter the first request"
    );
    assert_eq!(
        user_texts(&calls[1]),
        vec!["hi".to_string()],
        "it must not enter the second request either — only the would-stop"
    );
    assert!(
        user_texts(&calls[2])
            .iter()
            .any(|t| t == "FU::queued-first"),
        "the first stop boundary carries it: {:?}",
        user_texts(&calls[2])
    );
}

#[test]
fn steering_and_follow_up_pending_at_one_stop_boundary_are_delivered_steering_first() {
    let (_guard, _home, cwd) = test_env("follow-up-both-pending");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        vec![text("first answer"), done_stop()],
        vec![text("second answer"), done_stop()],
    ];
    let session = session_with_callback(&cwd, script, &seen, |n, s| {
        if n == 0 {
            // Both typed while the model was producing its final answer, so
            // both are pending when the would-stop boundary arrives.
            s.steer("STEER::redirect").expect("steer");
            s.follow_up("FU::later").expect("follow up");
        }
    });

    let stop = session.prompt("hi").expect("prompt");

    assert_eq!(stop, StopReason::Completed);
    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(
        calls.len(),
        2,
        "both are delivered at the same boundary, in one further request"
    );
    assert_eq!(
        user_texts(&calls[1]),
        vec![
            "hi".to_string(),
            "STEER::redirect".to_string(),
            "FU::later".to_string(),
        ],
        "steering is delivered first, then the follow-up, in push order per queue"
    );
}

#[test]
fn follow_up_reports_a_full_queue_instead_of_dropping_silently() {
    let (_guard, _home, cwd) = test_env("follow-up-full");
    let session = session_with_callback(&cwd, vec![], &Arc::new(Mutex::new(Vec::new())), |_, _| {});

    let mut accepted = 0usize;
    let result = loop {
        match session.follow_up(format!("m{accepted}")) {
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
fn a_delivered_follow_up_reaches_the_session_the_log_and_the_event_stream() {
    let (_guard, home, cwd) = test_env("follow-up-history");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = session_with_callback(&cwd, tool_then_two_answers(), &seen, |n, s| {
        if n == 0 {
            s.follow_up("FU::logged").expect("follow up");
        }
    });
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    session.prompt("hi").expect("prompt");

    // 1. Message history: after the answer that triggered the stop, before the
    //    answer to the follow-up.
    let live: Vec<String> = session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect();
    let at = live
        .iter()
        .position(|t| t == "FU::logged")
        .expect("follow-up in session.messages");
    assert_eq!(live[at - 1], "first answer");
    assert_eq!(live[at + 1], "second answer");

    // 2. The same entry crosses the one message sink, in delivery order, and
    //    carries no usage (it is a user message, not an assistant reply).
    let events: Vec<String> = recorder
        .message_events()
        .into_iter()
        .map(|(m, _)| m.text_content())
        .collect();
    let at = events
        .iter()
        .position(|t| t == "FU::logged")
        .expect("follow-up as SdkEvent::Message");
    assert_eq!(events[at - 1], "first answer");
    assert_eq!(events[at + 1], "second answer");
    assert_eq!(
        recorder.message_events()[at].1,
        None,
        "a delivered user message carries no usage"
    );

    // 3. The persisted JSONL replays exactly the live history.
    let store = store_for(&home, &cwd);
    let outcome = store.load(session.session_id()).expect("load");
    assert_eq!(outcome.session.messages, session.messages());
}

// --- end-of-turn demotion of leftover steering (ADR-0033 D7) ----------------

/// A cancelled turn runs no `before_stop`, so steering that was queued for it
/// never reached a request: it is demoted into the follow-up queue instead of
/// hijacking the next prompt's first request.
#[test]
fn a_cancelled_turn_demotes_leftover_steering_into_the_follow_up_queue() {
    let (_guard, _home, cwd) = test_env("follow-up-demote-cancelled");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        // Turn 1: the host steers, then aborts, so the steer never ships.
        vec![text("interrupted")],
        // Turn 2: one answer (its stop triggers the demoted follow-up), then
        // the answer to it.
        vec![text("answer one"), done_stop()],
        vec![text("answer two"), done_stop()],
    ];
    let session = session_with_callback(&cwd, script, &seen, |n, s| {
        if n == 0 {
            s.steer("STEER::too-late").expect("steer");
            s.abort();
        }
    });

    assert_eq!(
        session.prompt("first").expect("prompt"),
        StopReason::Cancelled
    );
    assert_eq!(
        session.prompt("second").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert!(
        !user_texts(&calls[1]).iter().any(|t| t.contains("STEER::")),
        "demoted steering must be absent from the next prompt's first request: {:?}",
        user_texts(&calls[1])
    );
    assert!(
        user_texts(&calls[2]).iter().any(|t| t == "STEER::too-late"),
        "it is delivered at that run's would-stop instead: {:?}",
        user_texts(&calls[2])
    );
    let live: Vec<String> = session
        .messages()
        .iter()
        .map(|m| m.text_content())
        .collect();
    assert!(
        live.windows(2)
            .any(|w| w == ["answer one", "STEER::too-late"]),
        "the demoted text follows the answer it was too late for: {live:?}"
    );
}

/// The demotion runs on the errored path too: a failed turn still ends, so its
/// undelivered steering is handed to the follow-up queue.
#[test]
fn a_failed_turn_demotes_leftover_steering_into_the_follow_up_queue() {
    let (_guard, _home, cwd) = test_env("follow-up-demote-error");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        // Turn 1 fails; the steer queued for it never ships.
        vec![text("doomed")],
        vec![text("answer one"), done_stop()],
        vec![text("answer two"), done_stop()],
    ];
    let session = session_with_failure(&cwd, script, &seen, Some(0), |n, s| {
        if n == 0 {
            s.steer("STEER::too-late").expect("steer");
        }
    });

    let err = session.prompt("first").expect_err("the turn fails");
    assert!(err.contains("provider exploded"), "err: {err}");
    assert_eq!(
        session.prompt("second").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert!(
        !user_texts(&calls[1]).iter().any(|t| t.contains("STEER::")),
        "demoted steering must be absent from the next prompt's first request: {:?}",
        user_texts(&calls[1])
    );
    assert!(
        user_texts(&calls[2]).iter().any(|t| t == "STEER::too-late"),
        "it is delivered at that run's would-stop instead: {:?}",
        user_texts(&calls[2])
    );
}

/// A completed turn demotes too: text that arrived after the would-stop phase
/// (here from the turn-end step, which runs after the loop) is stale for the
/// turn it was typed during.
#[test]
fn a_completed_turn_demotes_steering_that_missed_the_would_stop_boundary() {
    let (_guard, _home, cwd) = test_env("follow-up-demote-completed");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        vec![text("first answer"), done_stop()],
        vec![text("answer one"), done_stop()],
        vec![text("answer two"), done_stop()],
    ];
    let slot: Arc<OnceLock<Arc<AgentSession>>> = Arc::new(OnceLock::new());
    let provider_slot = Arc::clone(&slot);
    let provider = CallbackProvider {
        script,
        calls: 0,
        seen: Arc::clone(&seen),
        on_chat: Arc::new(|_n| {}),
        fail_on: None,
    };
    let steered_slot = Arc::clone(&provider_slot);
    let turn_end: Arc<slimcode_app::preset::TurnEndComponent> =
        Arc::new(move |_ctx: &mut slimcode_app::preset::TurnEndCtx| {
            // Runs after the run's would-stop phase, so this steer is in the
            // queue while the turn is already ending.
            if let Some(session) = steered_slot.get() {
                session.steer("STEER::too-late").expect("steer at turn end");
            }
            Ok(None)
        });
    let session = Arc::new(
        slimcode_sdk::create_agent_session(
            slimcode_sdk::AgentSessionOptions::new(Some(cwd.clone()))
                .with_api_key("sk-test")
                .with_base_url("https://example.invalid/v1")
                .with_model("test-model")
                .with_provider(Box::new(provider))
                .with_tools(vec![probe_tool()])
                .with_turn_end(turn_end),
        )
        .expect("create_agent_session"),
    );
    assert!(slot.set(Arc::clone(&session)).is_ok(), "slot set once");

    assert_eq!(
        session.prompt("first").expect("prompt"),
        StopReason::Completed
    );
    assert!(
        !session
            .messages()
            .iter()
            .any(|m| m.text_content() == "STEER::too-late"),
        "the turn it was aimed at already ended without it"
    );
    assert_eq!(
        session.prompt("second").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert!(
        !user_texts(&calls[1]).iter().any(|t| t.contains("STEER::")),
        "demoted steering must be absent from the next prompt's first request: {:?}",
        user_texts(&calls[1])
    );
    assert!(
        user_texts(&calls[2]).iter().any(|t| t == "STEER::too-late"),
        "it is delivered at that run's would-stop instead: {:?}",
        user_texts(&calls[2])
    );
}

/// Demotion respects the follow-up queue's bound: what does not fit stays in the
/// steering queue and is delivered at the next `pre_chat`, so nothing is lost.
#[test]
fn demotion_overflow_stays_in_steering_and_ships_with_the_next_prompt() {
    let (_guard, _home, cwd) = test_env("follow-up-demote-overflow");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = vec![
        // Turn 1 is cancelled, so the pre-queued follow-ups are never drained.
        vec![text("interrupted")],
        vec![text("answer one"), done_stop()],
        vec![text("answer two"), done_stop()],
    ];
    let session = session_with_callback(&cwd, script, &seen, |n, s| {
        if n == 0 {
            s.steer("STEER::A").expect("steer");
            s.steer("STEER::B").expect("steer");
            s.abort();
        }
    });
    for i in 0..64 {
        session.follow_up(format!("FU{i}")).expect("fill queue");
    }

    assert_eq!(
        session.prompt("first").expect("prompt"),
        StopReason::Cancelled
    );
    assert_eq!(
        session.prompt("second").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    // Nothing fit the full follow-up queue: the demoted text is still steering,
    // so the next prompt's first request carries it (the `pre_chat` fallback).
    assert_eq!(
        user_texts(&calls[1]),
        vec![
            "first".to_string(),
            "second".to_string(),
            "STEER::A".to_string(),
            "STEER::B".to_string()
        ],
        "overflow stays in steering and is delivered at the next request"
    );
    // And the follow-up queue still holds every entry, delivered at would-stop.
    let delivered: Vec<String> = user_texts(&calls[2])
        .into_iter()
        .filter(|t| t.starts_with("FU"))
        .collect();
    assert_eq!(delivered.len(), 64, "nothing was dropped: {delivered:?}");
    assert_eq!(delivered[0], "FU0");
    assert_eq!(delivered[63], "FU63");
}

/// A provider that parks inside its first `chat` until the test releases it, so
/// a **real** second thread can queue a follow-up against a provably running
/// turn.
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
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            on_delta(tc_start(0, "call_1", "probe"))?;
            on_delta(tc_args(0, "{}"))?;
            on_delta(done_tools())?;
        } else if call == 1 {
            on_delta(text("first answer"))?;
            on_delta(done_stop())?;
        } else {
            on_delta(text("second answer"))?;
            on_delta(done_stop())?;
        }
        Ok(None)
    }
}

#[test]
fn a_real_second_thread_can_queue_a_follow_up_for_a_running_turn() {
    let (_guard, _home, cwd) = test_env("follow-up-thread");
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

    // The queue lives outside the session lock: this must return while the turn
    // is still parked inside the provider, without interrupting that request.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn({
        let session = Arc::clone(&session);
        move || {
            let _ = tx.send(session.follow_up("FU::thread"));
        }
    });
    let queued = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("follow_up must not wait on the running turn");
    queued.expect("follow_up from a second thread");

    *release.lock().expect("release lock") = true;
    assert_eq!(
        turn.join().expect("turn thread").expect("prompt"),
        StopReason::Completed
    );

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 3);
    assert!(
        !user_texts(&calls[0]).iter().any(|t| t == "FU::thread"),
        "the parked request must not see text queued after it started"
    );
    assert!(
        !user_texts(&calls[1]).iter().any(|t| t == "FU::thread"),
        "a follow-up belongs to the would-stop boundary, not the next iteration"
    );
    assert!(
        user_texts(&calls[2]).iter().any(|t| t == "FU::thread"),
        "the threaded follow-up is answered when the agent would stop: {:?}",
        user_texts(&calls[2])
    );
}
