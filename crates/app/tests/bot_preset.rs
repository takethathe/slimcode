//! Default bot preset behavior tests (ticket 08): context assembly injects
//! bootstrap / memory / runtime context, the bundle rolls interrupted turns
//! back to the cursor, every component is disable-able, and the code preset's
//! history handling stays untouched.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use slimcode_app::bot_context::BotContextInput;
use slimcode_app::context::Context;
use slimcode_app::preset::BotPreset;
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::{
    AgentMessage, CancelToken, Delta, Engine, FinishReason, HookAction, Message, PhaseHooks,
    PreTurn, Preset, Provider, ProviderConfig, Role, StopReason, TokenUsage, Tool, ToolSpec,
};

struct NullRenderer;

impl Renderer for NullRenderer {
    fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
        Ok(())
    }
}

fn probe_tool() -> Tool {
    Tool::new("probe", "probe", serde_json::json!({}), |_| {
        Ok("probed".to_string())
    })
}

fn config() -> ProviderConfig {
    ProviderConfig::new("k", "https://example.invalid/v1", "m")
}

struct Scripted {
    calls: usize,
    system: Arc<std::sync::Mutex<String>>,
    cancel: Option<CancelToken>,
    cancel_on: Option<usize>,
    abort_on: Option<usize>,
}

impl Provider for Scripted {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.calls += 1;
        if let Some(system) = messages.iter().find(|m| m.role == Role::System) {
            *self.system.lock().unwrap() = system.text_content();
        }
        if self.abort_on == Some(self.calls) {
            return Err("provider exploded".to_string());
        }
        if self.cancel_on == Some(self.calls)
            && let Some(token) = &self.cancel
        {
            token.cancel();
        }
        if self.calls == 1 {
            on_delta(Delta::ToolCallStart {
                index: 0,
                id: "call_1".to_string(),
                name: "probe".to_string(),
            })?;
            on_delta(Delta::ToolCallArgs {
                index: 0,
                fragment: "{}".to_string(),
            })?;
            on_delta(Delta::Done(FinishReason::ToolCalls))?;
        } else {
            on_delta(Delta::Text("done".to_string()))?;
            on_delta(Delta::Done(FinishReason::Stop))?;
        }
        Ok(None)
    }
}

fn run(
    preset: Preset,
    context: Context,
    provider: &mut Box<dyn Provider + Send>,
    cancel: &CancelToken,
) -> Result<(Vec<AgentMessage>, StopReason), String> {
    let tools = [probe_tool()];
    let provider_config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(provider, &tools, &provider_config).with_preset(preset);
    engine.run_turn(context, cancel, &mut renderer, &mut |_msg, _usage| Ok(()))
}

#[test]
fn bot_context_injects_bootstrap_memory_runtime_and_last_summary() {
    let context = BotContextInput::new("You are a bot.")
        .with_bootstrap(["BOOTSTRAP IDENTITY".to_string()])
        .with_memory_document("user", "USER PREF: terse")
        .with_runtime_context(["RUNTIME: cli:default"])
        .with_last_summary("## Summary\nprior work")
        .build(vec![AgentMessage::text(Role::User, "go")], "go");

    let system_seen = Arc::new(std::sync::Mutex::new(String::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        system: Arc::clone(&system_seen),
        cancel: None,
        cancel_on: None,
        abort_on: None,
    });
    let (_, stop) = run(
        Preset::Bot(BotPreset::default()),
        context,
        &mut provider,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(stop, StopReason::Completed);
    let system = system_seen.lock().unwrap();
    assert!(system.contains("BOOTSTRAP IDENTITY"), "{system}");
    assert!(system.contains("USER PREF: terse"), "{system}");
    assert!(system.contains("RUNTIME: cli:default"), "{system}");
    assert!(system.contains("## Summary\nprior work"), "{system}");
    assert!(system.contains("You are a bot."), "{system}");
}

#[test]
fn bot_preset_rolls_a_cancelled_turn_back_to_the_cursor() {
    let cancel = CancelToken::new();
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        system: Arc::new(std::sync::Mutex::new(String::new())),
        cancel: Some(cancel.clone()),
        cancel_on: Some(2),
        abort_on: None,
    });
    // The provider cancels on its second request; the turn stops after one
    // tool batch has landed, so without rollback the history would have grown.
    let (messages, stop) = run(
        Preset::Bot(BotPreset::default()),
        context,
        &mut provider,
        &cancel,
    )
    .unwrap();
    assert_eq!(stop, StopReason::Cancelled);
    assert_eq!(
        messages.len(),
        1,
        "interrupted turn rolled back to the cursor"
    );
}

#[test]
fn bot_preset_rolls_an_aborted_turn_back_to_the_cursor() {
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let extra = || PhaseHooks {
        pre_turn: vec![PreTurn(Box::new(|_spec, _state| {
            Ok(HookAction::Abort {
                reason: "host veto".to_string(),
            })
        }))],
        ..PhaseHooks::default()
    };
    let preset = BotPreset::default().with_extra_hooks(extra);
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        system: Arc::new(std::sync::Mutex::new(String::new())),
        cancel: None,
        cancel_on: None,
        abort_on: None,
    });
    let (messages, stop) = run(
        Preset::Bot(preset),
        context,
        &mut provider,
        &CancelToken::new(),
    )
    .unwrap();
    // An abort has no wire stop variant: the kernel reports `Completed` while
    // stashing the `AbortReason` the rollback hook reads.
    assert_eq!(stop, StopReason::Completed);
    assert_eq!(messages.len(), 1, "aborted turn rolled back to the cursor");
}

#[test]
fn provider_error_is_left_for_the_host_and_after_turn_does_not_roll_back() {
    let hits = Arc::new(AtomicUsize::new(0));
    let observer = Arc::clone(&hits);
    let extra = move || {
        let observer = Arc::clone(&observer);
        PhaseHooks {
            after_turn: vec![slimcode_app::AfterTurn(Box::new(
                move |_s, _st, _reason| {
                    observer.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))],
            ..PhaseHooks::default()
        }
    };
    let preset = BotPreset::default().with_extra_hooks(extra);
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        system: Arc::new(std::sync::Mutex::new(String::new())),
        cancel: None,
        cancel_on: None,
        abort_on: Some(1),
    });
    let result = run(
        Preset::Bot(preset),
        context,
        &mut provider,
        &CancelToken::new(),
    );
    assert!(result.is_err(), "provider error propagates to the host");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "no after_turn on a provider error"
    );
}

#[test]
fn code_preset_keeps_partial_history_on_cancel() {
    let cancel = CancelToken::new();
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        system: Arc::new(std::sync::Mutex::new(String::new())),
        cancel: Some(cancel.clone()),
        cancel_on: Some(2),
        abort_on: None,
    });
    let (messages, stop) = run(
        Preset::Custom(PhaseHooks::default()),
        context,
        &mut provider,
        &cancel,
    )
    .unwrap();
    assert_eq!(stop, StopReason::Cancelled);
    assert!(messages.len() > 1, "the code path never rolls history back");
}

#[test]
fn bot_preset_components_can_be_disabled() {
    let preset = BotPreset::default().without_governance().without_rollback();
    assert!(!preset.governance_enabled());
    assert!(!preset.rollback_enabled());
    let hooks = preset.phase_hooks();
    assert!(hooks.pre_chat.is_empty());
    assert!(hooks.after_turn.is_empty());
}
