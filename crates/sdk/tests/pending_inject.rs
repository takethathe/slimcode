//! Behavioral tests for the pending-injection queue (ticket 19): a host can
//! push text from any thread, the current turn is unaffected, and the next
//! iteration receives it as a user message through the normal `convert` path.
//!
//! Everything is driven through the public `AgentSession` API with a scripted
//! provider; the provider records the exact message list handed to every
//! `chat` call so the assertions read as "what the model saw on call N".

mod common;

use std::sync::{Arc, Mutex, OnceLock};

use slimcode_app::{
    CancelToken, Delta, Message, Provider, ProviderConfig, Role, TokenUsage, ToolSpec,
};
use slimcode_sdk::AgentSession;

use common::{done_stop, done_tools, make_session, probe_tool, tc_args, tc_start, test_env, text};

/// A scripted provider that records the message list of every `chat` and calls
/// back with the 0-based call index after the snapshot is taken. The callback
/// is the deterministic seam for "an external actor pushed mid-turn" — no
/// real clock, thread or network.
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
/// call `inject` mid-turn through the public API.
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
fn an_injection_during_a_turn_enters_the_next_iteration_only() {
    let (_guard, _home, cwd) = test_env("inject-next-iteration");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = session_with_callback(&cwd, two_call_script(), &seen, |n, s| {
        // The external actor pushes between call 0 and call 1.
        if n == 0 {
            s.inject("INJECT::mid-turn").expect("inject");
        }
    });

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(calls.len(), 2, "a tool call forces a second provider call");
    let first = user_texts(&calls[0]);
    let second = user_texts(&calls[1]);
    assert!(
        !first.iter().any(|t| t.contains("INJECT")),
        "the current turn's model call must not see the injection: {first:?}"
    );
    assert!(
        second.iter().any(|t| t.contains("INJECT::mid-turn")),
        "the next iteration must see the injection as a user message: {second:?}"
    );
}

#[test]
fn an_injection_before_a_turn_is_the_first_iteration_input() {
    let (_guard, _home, cwd) = test_env("inject-first-iteration");
    let seen = Arc::new(Mutex::new(Vec::new()));
    // No callback pushes: the injection is queued before `prompt`, as it
    // would be for a task that was still Queued when the message arrived.
    let session = session_with_callback(&cwd, two_call_script(), &seen, |_n, _s| {});
    session
        .inject("INJECT::queued-task")
        .expect("inject before turn");

    session.prompt("hi").expect("prompt");

    let calls = seen.lock().expect("seen lock").clone();
    let first = user_texts(&calls[0]);
    assert!(
        first.iter().any(|t| t.contains("INJECT::queued-task")),
        "a pre-turn injection must appear in the very first iteration: {first:?}"
    );
}

#[test]
fn a_batch_keeps_push_order_and_a_later_push_waits_for_the_next_iteration() {
    let (_guard, _home, cwd) = test_env("inject-order");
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
                s.inject(tag).expect("inject batch");
            }
        } else if n == 1 {
            // Pushed after the first drain: must wait for call 2.
            s.inject("D").expect("inject later");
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
    let injected_second: Vec<&String> = second
        .iter()
        .filter(|t| ["A", "B", "C", "D"].contains(&t.as_str()))
        .collect();
    assert_eq!(
        injected_second,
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
fn inject_reports_a_full_queue_instead_of_dropping_silently() {
    let (_guard, _home, cwd) = test_env("inject-full");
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
        match session.inject(format!("m{accepted}")) {
            Ok(()) => accepted += 1,
            Err(e) => break e,
        }
        assert!(accepted < 10_000, "the queue must be bounded");
    };
    assert!(accepted > 0, "at least one injection must be accepted");
    assert!(
        result.to_lowercase().contains("full"),
        "a full queue must report the overflow explicitly: {result}"
    );
}

#[test]
fn disposing_with_a_nonempty_queue_neither_panics_nor_blocks() {
    let (_guard, _home, cwd) = test_env("inject-dispose");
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
        session.inject(tag).expect("inject");
    }
    session.dispose();
    // Dropping a disposed session with a non-empty queue must not hang or
    // panic; reaching the end of the test proves it.
    drop(session);
}
