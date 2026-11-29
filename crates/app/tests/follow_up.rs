//! Follow-up messages at the app layer (ADR-0033 D3/D4, spec §4): the
//! [`FollowUpQueue`] plus [`follow_up_when_stopped`] are a plain `before_stop`
//! phase hook, so a host that runs the public [`Engine`] seam gets "answer this
//! after you finish" behaviour with no SDK involvement at all.
//!
//! Everything here drives one `Engine::run_turn` over a scripted provider and
//! asserts what the model saw on each request, what ended up in history, and how
//! many run-end boundaries the follow-up produced.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slimcode_app::context::Context;
use slimcode_app::follow_up::{FollowUpQueue, follow_up_when_stopped};
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::{
    AfterTurn, AgentMessage, CancelToken, Delta, Engine, FinishReason, Message, PhaseHooks, Preset,
    Provider, ProviderConfig, Role, StopReason, ToolSpec,
};

/// A provider that replays one scripted list of deltas per `chat` call and
/// records the message list each call was handed, so a test can assert "what
/// the model saw on call N".
struct ScriptedProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    seen: Arc<Mutex<Vec<Vec<AgentMessage>>>>,
}

impl ScriptedProvider {
    fn new(script: Vec<Vec<Delta>>) -> (Self, Arc<Mutex<Vec<Vec<AgentMessage>>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                script,
                calls: 0,
                seen: Arc::clone(&seen),
            },
            seen,
        )
    }
}

impl Provider for ScriptedProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<slimcode_app::TokenUsage>, String> {
        self.seen
            .lock()
            .expect("seen lock")
            .push(messages.iter().cloned().map(AgentMessage::Llm).collect());
        let n = self.calls;
        self.calls += 1;
        for delta in self.script.get(n).cloned().unwrap_or_default() {
            on_delta(delta)?;
        }
        Ok(None)
    }
}

struct Null;

impl Renderer for Null {
    fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
        Ok(())
    }
}

fn text(t: &str) -> Delta {
    Delta::Text(t.to_string())
}

fn stop() -> Delta {
    Delta::Done(FinishReason::Stop)
}

fn context(prompt: &str) -> Context {
    Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, prompt)],
    }
}

/// The user texts in one provider-visible message list.
fn user_texts(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role() == &Role::User)
        .map(|m| m.text_content())
        .collect()
}

#[test]
fn a_queued_follow_up_continues_the_run_without_the_sdk() {
    let (provider, seen) = ScriptedProvider::new(vec![
        vec![text("first answer"), stop()],
        vec![text("second answer"), stop()],
    ]);
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let tools: Vec<slimcode_app::Tool> = Vec::new();
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let after_turn_calls = Arc::new(AtomicUsize::new(0));

    let queue = FollowUpQueue::new();
    queue.push("FU::later").expect("queue follow-up");

    let mut phases = PhaseHooks::default();
    phases
        .before_stop
        .push(follow_up_when_stopped(queue.clone()));
    let turns = Arc::clone(&after_turn_calls);
    phases
        .after_turn
        .push(AfterTurn(Box::new(move |_spec, _state, _stop| {
            turns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })));

    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (messages, stop_reason) = engine
        .run_turn(
            context("hi"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");

    let calls = seen.lock().expect("seen lock").clone();
    assert_eq!(
        calls.len(),
        2,
        "the queued follow-up must buy exactly one more request"
    );
    assert_eq!(
        user_texts(&calls[0]),
        vec!["hi".to_string()],
        "the follow-up must not run in front of the answer it waited for"
    );
    assert_eq!(
        user_texts(&calls[1]),
        vec!["hi".to_string(), "FU::later".to_string()],
        "the follow-up enters the next request as a user message"
    );
    assert_eq!(stop_reason, StopReason::Completed);
    assert_eq!(
        after_turn_calls.load(Ordering::SeqCst),
        1,
        "a follow-up extends the run, it does not add a turn boundary"
    );
    let texts: Vec<String> = messages.iter().map(|m| m.text_content()).collect();
    assert_eq!(
        texts,
        vec![
            "hi".to_string(),
            "first answer".to_string(),
            "FU::later".to_string(),
            "second answer".to_string(),
        ],
        "the staged follow-up follows the answer that triggered it"
    );
    assert!(
        queue.drain().is_empty(),
        "the hook consumes the queue it staged"
    );
}

#[test]
fn an_empty_follow_up_queue_lets_the_run_stop_on_its_own() {
    let (provider, seen) = ScriptedProvider::new(vec![vec![text("only answer"), stop()]]);
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let tools: Vec<slimcode_app::Tool> = Vec::new();
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");

    let queue = FollowUpQueue::new();
    let mut phases = PhaseHooks::default();
    phases
        .before_stop
        .push(follow_up_when_stopped(queue.clone()));

    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (messages, stop_reason) = engine
        .run_turn(
            context("hi"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");

    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "a continue that stages nothing must stop (the fail-safe)"
    );
    assert_eq!(stop_reason, StopReason::Completed);
    assert_eq!(messages.len(), 2, "just the prompt and its answer");
}
