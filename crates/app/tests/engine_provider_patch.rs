//! Per-request provider settings through the public Engine seam (ticket 02).
//!
//! A host drives `Engine` with `Preset::Custom(PhaseHooks)` and a scripted
//! provider that records the `ProviderConfig` and the message history handed to
//! every request. Every assertion reads what the provider saw, so the tests
//! pin the kernel's layering (base < sticky run-state patch < transient request
//! patch), the sticky/reset lifecycle, the non-finite backstop, and the staged
//! user-message path — without touching private state.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slimcode_app::context::Context;
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::{
    AfterTurn, AgentMessage, CancelToken, Delta, Engine, FinishReason, HookAction, Message,
    PhaseHooks, PostIteration, PreChat, PreTurn, Preset, Provider, ProviderConfig,
    ProviderSettingsPatch, Role, RunSpec, RunState, StopReason, TokenUsage, Tool, ToolSpec,
};

/// One provider request: the config it received and the history it saw.
type Seen = Arc<Mutex<Vec<(ProviderConfig, Vec<AgentMessage>)>>>;

struct ScriptedProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    seen: Seen,
}

impl ScriptedProvider {
    fn new(script: Vec<Vec<Delta>>) -> (Self, Seen) {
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
        config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.seen.lock().expect("seen lock").push((
            config.clone(),
            messages.iter().cloned().map(AgentMessage::Llm).collect(),
        ));
        let batch = self.script.get(self.calls).cloned().unwrap_or_default();
        self.calls += 1;
        for delta in batch {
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
fn tool_call(index: usize, id: &str, name: &str) -> Delta {
    Delta::ToolCallStart {
        index,
        id: id.into(),
        name: name.into(),
    }
}
fn tool_args(index: usize, fragment: &str) -> Delta {
    Delta::ToolCallArgs {
        index,
        fragment: fragment.into(),
    }
}
fn tools_done() -> Delta {
    Delta::Done(FinishReason::ToolCalls)
}
fn stop() -> Delta {
    Delta::Done(FinishReason::Stop)
}

/// Three iterations: the first two responses call the probe tool, the last is
/// a final answer. `post_iteration` therefore runs twice, before passes 2 and 3.
fn tool_tool_answer() -> Vec<Vec<Delta>> {
    vec![
        vec![
            tool_call(0, "c1", "probe"),
            tool_args(0, "{}"),
            tools_done(),
        ],
        vec![
            tool_call(0, "c2", "probe"),
            tool_args(0, "{}"),
            tools_done(),
        ],
        vec![text("done"), stop()],
    ]
}

fn tool_then_answer() -> Vec<Vec<Delta>> {
    vec![
        vec![
            tool_call(0, "c1", "probe"),
            tool_args(0, "{}"),
            tools_done(),
        ],
        vec![text("done"), stop()],
    ]
}

fn probe_tool() -> Tool {
    Tool::new("probe", "probe", serde_json::json!({}), |_| {
        Ok("ok".to_string())
    })
}

fn context(prompt: &str) -> Context {
    Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, prompt)],
    }
}

fn base_config() -> ProviderConfig {
    ProviderConfig::new("k", "https://example.invalid/v1", "m")
}

fn configs(seen: &Seen) -> Vec<ProviderConfig> {
    seen.lock()
        .expect("seen lock")
        .iter()
        .map(|(c, _)| c.clone())
        .collect()
}

fn user_texts(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role() == &Role::User)
        .map(|m| m.text_content())
        .collect()
}

/// A `post_iteration` hook sets a sticky override after the first batch; the
/// override persists into the next request, and a later reset restores the
/// base configuration.
#[test]
fn post_iteration_overrides_are_sticky_and_reset_restores_the_base() {
    let (provider, seen) = ScriptedProvider::new(tool_tool_answer());
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let phase_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&phase_calls);

    let mut phases = PhaseHooks::default();
    phases.post_iteration.push(PostIteration(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                state.set_thinking(false);
                state.set_temperature(0.4).expect("finite temperature");
            } else {
                state.reset_thinking();
                state.reset_temperature();
            }
            Ok(HookAction::Continue)
        },
    )));

    let config = base_config();
    let tools = [probe_tool()];
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (_, stop) = engine
        .run_turn(
            context("go"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");
    assert_eq!(stop, StopReason::Completed);
    assert_eq!(
        phase_calls.load(Ordering::SeqCst),
        2,
        "post_iteration runs twice"
    );

    let seen = configs(&seen);
    assert_eq!(seen.len(), 3, "one config per provider request");
    assert!(seen[0].enable_thinking, "call 1 sees the base config");
    assert_eq!(seen[0].temperature, None);
    assert!(!seen[1].enable_thinking, "call 2 sees the sticky override");
    assert_eq!(seen[1].temperature, Some(0.4));
    assert!(seen[2].enable_thinking, "call 3 sees the base after reset");
    assert_eq!(seen[2].temperature, None);
}

/// Precedence is base < sticky < transient request patch, field by field; the
/// transient slot is cleared at the top of each loop pass, so a patch installed
/// on one request never leaks into the next.
#[test]
fn request_patch_layers_over_sticky_and_is_cleared_each_pass() {
    let (provider, seen) = ScriptedProvider::new(tool_tool_answer());
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);

    let mut phases = PhaseHooks::default();
    phases.pre_turn.push(PreTurn(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            state.set_thinking(false);
            state.set_temperature(0.2).expect("finite temperature");
            Ok(HookAction::Continue)
        },
    )));
    let pre_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&pre_calls);
    phases.pre_chat.push(PreChat(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            match n {
                0 => state.set_request_patch(ProviderSettingsPatch {
                    thinking: Some(true),
                    temperature: Some(0.8),
                }),
                1 => {
                    // No policy patch this pass: the slot must arrive cleared.
                }
                2 => state.set_request_patch(ProviderSettingsPatch {
                    thinking: None,
                    temperature: Some(0.9),
                }),
                _ => {}
            }
            Ok(HookAction::Continue)
        },
    )));

    let config = base_config();
    let tools = [probe_tool()];
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    engine
        .run_turn(
            context("go"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");

    let seen = configs(&seen);
    assert_eq!(seen.len(), 3);
    assert!(seen[0].enable_thinking, "call 1: transient thinking wins");
    assert_eq!(
        seen[0].temperature,
        Some(0.8),
        "call 1: transient temp wins"
    );
    assert!(
        !seen[1].enable_thinking,
        "call 2: sticky thinking (no leak)"
    );
    assert_eq!(
        seen[1].temperature,
        Some(0.2),
        "call 2: sticky temp (no leak)"
    );
    assert!(
        !seen[2].enable_thinking,
        "call 3: sticky thinking when unset"
    );
    assert_eq!(
        seen[2].temperature,
        Some(0.9),
        "call 3: transient temp per field"
    );
}

/// With no patch at all, the provider receives the base config unchanged —
/// including a base temperature — so an ordinary run stays byte-equivalent.
#[test]
fn no_override_passes_the_base_config_unchanged() {
    let (provider, seen) = ScriptedProvider::new(vec![vec![text("done"), stop()]]);
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let base = base_config().with_thinking(false).with_temperature(0.75);

    let mut engine = Engine::new(&mut provider, &[], &base);
    engine
        .run_turn(
            context("go"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");

    let seen = configs(&seen);
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0], base,
        "no patch: the base config crosses the seam as-is"
    );
}

/// The setter rejects a non-finite temperature at the set point.
#[test]
fn set_temperature_rejects_non_finite_values() {
    let (provider, seen) = ScriptedProvider::new(vec![vec![text("done"), stop()]]);
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let rejected = Arc::new(Mutex::new(Vec::new()));
    let results = Arc::clone(&rejected);

    let mut phases = PhaseHooks::default();
    phases.pre_chat.push(PreChat(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                results
                    .lock()
                    .expect("results lock")
                    .push(state.set_temperature(value).is_err());
            }
            Ok(HookAction::Continue)
        },
    )));
    let config = base_config();
    let mut engine = Engine::new(&mut provider, &[], &config).with_preset(Preset::Custom(phases));
    engine
        .run_turn(
            context("go"),
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");

    let rejected = rejected.lock().expect("results lock");
    assert_eq!(*rejected, vec![true, true, true]);
    assert_eq!(
        configs(&seen)[0].temperature,
        None,
        "no invalid value was installed"
    );
}

/// A non-finite temperature installed in the transient slot fails the run
/// before the provider is called; `after_turn` never runs on the error path.
#[test]
fn non_finite_temperature_fails_before_the_provider_call() {
    let (provider, seen) = ScriptedProvider::new(vec![vec![text("done"), stop()]]);
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);
    let after_turn = Arc::new(AtomicUsize::new(0));
    let at = Arc::clone(&after_turn);

    let mut phases = PhaseHooks::default();
    phases.pre_chat.push(PreChat(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            state.set_request_patch(ProviderSettingsPatch {
                thinking: None,
                temperature: Some(f32::INFINITY),
            });
            Ok(HookAction::Continue)
        },
    )));
    phases.after_turn.push(AfterTurn(Box::new(
        move |_spec: &RunSpec, _state: &mut RunState, _stop: &StopReason| {
            at.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    )));

    let config = base_config();
    let mut engine = Engine::new(&mut provider, &[], &config).with_preset(Preset::Custom(phases));
    let result = engine.run_turn(
        context("go"),
        &CancelToken::new(),
        &mut Null,
        &mut |_, _| Ok(()),
    );
    let err = result.expect_err("non-finite temperature fails the run");
    assert!(
        err.to_lowercase().contains("temperature"),
        "error names the cause: {err}"
    );
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "no provider request was made"
    );
    assert_eq!(
        after_turn.load(Ordering::SeqCst),
        0,
        "after_turn does not run on an error"
    );
}

/// A `post_iteration` hook stages a user message through the single kernel
/// path: it enters history, reaches the message sink, and appears in the next
/// provider request — no new seam required.
#[test]
fn post_iteration_staged_message_enters_history_events_and_next_request() {
    let (provider, seen) = ScriptedProvider::new(tool_then_answer());
    let mut provider: Box<dyn Provider + Send> = Box::new(provider);

    let mut phases = PhaseHooks::default();
    phases.post_iteration.push(PostIteration(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            state.stage_user_message("correction::next-step");
            Ok(HookAction::Continue)
        },
    )));

    let sinked = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&sinked);
    let config = base_config();
    let tools = [probe_tool()];
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (messages, stop) = engine
        .run_turn(
            context("go"),
            &CancelToken::new(),
            &mut Null,
            &mut |m, _| {
                sink.lock().expect("sink lock").push(m.clone());
                Ok(())
            },
        )
        .expect("run turn");
    assert_eq!(stop, StopReason::Completed);

    let final_texts: Vec<String> = messages.iter().map(|m| m.text_content()).collect();
    assert!(
        final_texts.iter().any(|t| t == "correction::next-step"),
        "staged text enters the final history: {final_texts:?}"
    );
    let sinked = sinked.lock().expect("sink lock");
    assert!(
        sinked
            .iter()
            .any(|m| m.role() == &Role::User && m.text_content() == "correction::next-step"),
        "staged text is emitted through the message sink"
    );
    let calls = seen.lock().expect("seen lock");
    assert_eq!(calls.len(), 2);
    assert_eq!(
        user_texts(&calls[1].1),
        vec!["go".to_string(), "correction::next-step".to_string()],
        "the next provider request carries the staged user message"
    );
}
