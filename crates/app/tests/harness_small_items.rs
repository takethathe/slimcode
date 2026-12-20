//! Ticket 11 integration: the small harness items mount on the bot preset via
//! `BotPreset::with_extra_hooks` and take effect in a real Engine turn, while
//! the code preset path stays untouched.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use slimcode_app::context::Context;
use slimcode_app::governance::PressureAnchor;
use slimcode_app::path_sandbox::{ProtectedKind, WorkspaceSandbox, classify};
use slimcode_app::preset::BotPreset;
use slimcode_app::provider_error::{
    ProviderError, ProviderErrorKind, ProviderFailureRoute, classify_run_error, route_for,
};
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::tool_result::ToolResultPipeline;
use slimcode_app::turn_context::{TurnContext, current_turn};
use slimcode_app::{
    AgentMessage, CancelToken, Delta, Engine, FinishReason, Message, PhaseHooks, Preset, Provider,
    ProviderConfig, Role, RunConfig, StopReason, TokenUsage, Tool, ToolSpec,
};

struct NullRenderer;

impl Renderer for NullRenderer {
    fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
        Ok(())
    }
}

fn config() -> ProviderConfig {
    ProviderConfig::new("k", "https://example.invalid/v1", "m")
}

/// A provider that emits one tool call named `tool_name` then a final answer.
struct Scripted {
    calls: usize,
    tool_name: String,
}

impl Provider for Scripted {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.calls += 1;
        if self.calls == 1 {
            on_delta(Delta::ToolCallStart {
                index: 0,
                id: "call_1".to_string(),
                name: self.tool_name.clone(),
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

fn context() -> Context {
    Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    }
}

fn temp_ws(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slimcode-small-items-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn tool_result_pipeline_mounted_on_the_bot_preset_fills_empty_results() {
    let ws = temp_ws("empty");
    let pipeline = ToolResultPipeline::new(&ws, &PressureAnchor::new(32_000));
    let preset = BotPreset::default().with_extra_hooks(move || pipeline.phase_hooks());
    let tools = [Tool::new("echo", "echo", serde_json::json!({}), |_| {
        Ok(String::new())
    })];
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        tool_name: "echo".to_string(),
    });
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(preset));
    let (messages, stop) = engine
        .run_turn(
            context(),
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    assert_eq!(stop, StopReason::Completed);
    let result = messages
        .iter()
        .find(|m| m.role() == &Role::Tool)
        .expect("a tool result entered history");
    assert!(
        result.text_content().contains("completed with no output"),
        "empty result was post-processed: {}",
        result.text_content()
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn tool_result_pipeline_persists_oversized_results_through_the_hook() {
    let ws = temp_ws("persist");
    // A 200-token window derives a 12-char single-result budget.
    let pipeline = ToolResultPipeline::new(&ws, &PressureAnchor::new(200));
    let preset = BotPreset::default().with_extra_hooks(move || pipeline.phase_hooks());
    let tools = [Tool::new("bulk", "bulk", serde_json::json!({}), |_| {
        Ok("X".repeat(500))
    })];
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        tool_name: "bulk".to_string(),
    });
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(preset));
    let (messages, _) = engine
        .run_turn(
            context(),
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    let text = messages
        .iter()
        .find(|m| m.role() == &Role::Tool)
        .unwrap()
        .text_content();
    assert!(text.contains("tool output persisted"), "{text}");
    assert!(
        ws.join("tool-results/call_1.txt").is_file(),
        "the full result landed on disk"
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn turn_context_is_visible_to_a_tool_and_cleared_after_the_run() {
    let ctx = TurnContext::new("feishu", "oc_conv1");
    let preset = BotPreset::default().with_extra_hooks(move || {
        slimcode_app::turn_context::turn_context_phase_hooks(TurnContext::new("feishu", "oc_conv1"))
    });
    let tools = [Tool::new("probe", "probe", serde_json::json!({}), |_| {
        let turn = current_turn().expect("a tool sees the turn context");
        Ok(format!(
            "{}|{}|{}",
            turn.channel(),
            turn.chat_id(),
            turn.origin()
        ))
    })];
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        tool_name: "probe".to_string(),
    });
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config)
        .with_run_config(RunConfig {
            parallel_tools: false,
            ..Default::default()
        })
        .with_preset(Preset::Bot(preset));
    let (messages, _) = engine
        .run_turn(
            context(),
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    let text = messages
        .iter()
        .find(|m| m.role() == &Role::Tool)
        .unwrap()
        .text_content();
    assert_eq!(text, "feishu|oc_conv1|feishu:oc_conv1");
    assert!(current_turn().is_none(), "context cleared at run end");
    drop(ctx);
}

#[test]
fn code_preset_mounts_none_of_the_small_items() {
    // No extra hooks on the code preset: an empty result stays empty, so the
    // equivalence baseline is unaffected by ticket 11's new modules.
    let tools = [Tool::new("echo", "echo", serde_json::json!({}), |_| {
        Ok(String::new())
    })];
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        tool_name: "echo".to_string(),
    });
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config)
        .with_preset(Preset::Custom(PhaseHooks::default()));
    let (messages, _) = engine
        .run_turn(
            context(),
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    let text = messages
        .iter()
        .find(|m| m.role() == &Role::Tool)
        .unwrap()
        .text_content();
    assert!(
        text.is_empty(),
        "no post-processing on the code path: {text}"
    );
}

#[test]
fn provider_route_and_path_sandbox_decisions_are_pure_and_reusable() {
    assert_eq!(
        route_for(ProviderErrorKind::AuthQuota),
        ProviderFailureRoute::AlertOwner
    );
    assert_eq!(
        route_for(ProviderErrorKind::ContextLength),
        ProviderFailureRoute::RelievePressure
    );
    assert_eq!(
        route_for(ProviderErrorKind::ContentFilter),
        ProviderFailureRoute::FailInPlace
    );
    let err = classify_run_error("Bailian API error 401: {\"error\":{\"message\":\"bad key\"}}");
    assert_eq!(err.kind, ProviderErrorKind::AuthQuota);

    let ws = temp_ws("sandbox");
    std::fs::write(ws.join("SOUL.md"), "identity").unwrap();
    let sandbox = WorkspaceSandbox::new(&ws);
    assert!(sandbox.validate_path_sandbox("../outside").is_err());
    let resolved = sandbox.validate_path_sandbox("SOUL.md").unwrap();
    assert_eq!(
        classify("soul.md", &["SOUL.md"]),
        Some(ProtectedKind::Bootstrap)
    );
    assert!(
        sandbox
            .refusal_for_write(&resolved, &["SOUL.md"])
            .unwrap()
            .contains("REFUSED")
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn a_router_receives_the_alert_and_relief_effects() {
    use slimcode_app::provider_error::ProviderFailureRouter;
    let alerts = Arc::new(AtomicUsize::new(0));
    let reliefs = Arc::new(AtomicUsize::new(0));
    let a = Arc::clone(&alerts);
    let r = Arc::clone(&reliefs);
    let router = ProviderFailureRouter::new()
        .with_alert(move |_: &ProviderError| {
            a.fetch_add(1, Ordering::SeqCst);
        })
        .with_relieve(move |_: &ProviderError| {
            r.fetch_add(1, Ordering::SeqCst);
        });
    router.apply(&ProviderError::new(ProviderErrorKind::AuthQuota, "m"));
    router.apply(&ProviderError::new(ProviderErrorKind::ContextLength, "m"));
    assert_eq!(alerts.load(Ordering::SeqCst), 1);
    assert_eq!(reliefs.load(Ordering::SeqCst), 1);
}

#[test]
fn bot_preset_default_mounts_the_tool_result_pipeline_without_extra_hooks() {
    let ws = temp_ws("default-pipeline");
    // A 200-token window derives a 12-char single-result budget; the pinned
    // workspace lets the default preset persist the oversized result.
    let preset = BotPreset::new(200).with_workspace(&ws);
    let tools = [Tool::new("bulk", "bulk", serde_json::json!({}), |_| {
        Ok("X".repeat(500))
    })];
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        tool_name: "bulk".to_string(),
    });
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(preset));
    let (messages, stop) = engine
        .run_turn(
            context(),
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    assert_eq!(stop, StopReason::Completed);
    let text = messages
        .iter()
        .find(|m| m.role() == &Role::Tool)
        .unwrap()
        .text_content();
    assert!(text.contains("tool output persisted"), "{text}");
    assert!(ws.join("tool-results/call_1.txt").is_file());
    let _ = std::fs::remove_dir_all(&ws);
}

struct FailingProvider;
impl Provider for FailingProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        _on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        Err("provider exploded".to_string())
    }
}

#[test]
fn turn_context_is_cleared_on_a_provider_error() {
    let preset = BotPreset::default().with_turn_context(TurnContext::new("feishu", "oc_err"));
    let tools: [Tool; 0] = [];
    let mut provider: Box<dyn Provider + Send> = Box::new(FailingProvider);
    let config = config();
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(preset));
    let result = engine.run_turn(
        context(),
        &CancelToken::new(),
        &mut renderer,
        &mut |_m, _u| Ok(()),
    );
    assert!(result.is_err(), "provider error propagates");
    assert!(
        current_turn().is_none(),
        "TurnContext cleared on the provider-error path"
    );
}
