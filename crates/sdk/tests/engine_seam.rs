//! The curated Engine seam through `slimcode-sdk` alone (ticket 02).
//!
//! A host that depends only on `slimcode-sdk` (no direct `slimcode-app`
//! dependency) can construct an `Engine`, register a `PhaseHooks` bundle, and
//! steer provider settings through `RunState` setters. This test deliberately
//! imports every type from `slimcode_sdk` and drives a real turn, so a missing
//! re-export fails to compile and a broken hook fails at runtime.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slimcode_sdk::{
    AgentMessage, CancelToken, Context, Delta, DisplayItem, Engine, FinishReason, HookAction,
    Message, PhaseHooks, PostIteration, PreChat, Preset, Provider, ProviderConfig,
    ProviderSettingsPatch, Renderer, Role, RunSpec, RunState, StopReason, TokenUsage, Tool,
    ToolSpec,
};

struct ScriptedProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    configs: Arc<Mutex<Vec<ProviderConfig>>>,
}

impl Provider for ScriptedProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.configs
            .lock()
            .expect("configs lock")
            .push(config.clone());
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
fn context(prompt: &str) -> Context {
    Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, prompt)],
    }
}

#[test]
fn sdk_only_host_drives_the_engine_seam() {
    let configs = Arc::new(Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(ScriptedProvider {
        script: vec![
            vec![
                tool_call(0, "c1", "probe"),
                tool_args(0, "{}"),
                Delta::Done(FinishReason::ToolCalls),
            ],
            vec![text("done"), Delta::Done(FinishReason::Stop)],
        ],
        calls: 0,
        configs: Arc::clone(&configs),
    });

    let tools = [Tool::new("probe", "probe", serde_json::json!({}), |_| {
        Ok("ok".to_string())
    })];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");

    let mut phases = PhaseHooks::default();
    // The sticky layer is installed when the batch lands.
    phases.post_iteration.push(PostIteration(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            state.set_thinking(false);
            state.set_temperature(0.3).expect("finite temperature");
            Ok(HookAction::Continue)
        },
    )));
    // The transient layer is installed in `pre_chat` (after the kernel clears
    // the slot at the top of the pass), so it steers only the upcoming request.
    let pre_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&pre_calls);
    phases.pre_chat.push(PreChat(Box::new(
        move |_spec: &RunSpec, state: &mut RunState| {
            if counter.fetch_add(1, Ordering::SeqCst) == 1 {
                state.set_request_patch(ProviderSettingsPatch {
                    thinking: None,
                    temperature: Some(0.6),
                });
            }
            Ok(HookAction::Continue)
        },
    )));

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

    let seen = configs.lock().expect("configs lock");
    assert_eq!(seen.len(), 2, "one config per provider request");
    assert!(seen[0].enable_thinking);
    assert_eq!(seen[0].temperature, None);
    assert!(!seen[1].enable_thinking, "sticky override from the hook");
    assert_eq!(
        seen[1].temperature,
        Some(0.6),
        "transient patch wins per field"
    );
}
