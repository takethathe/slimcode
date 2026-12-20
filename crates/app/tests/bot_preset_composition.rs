//! Review P1: the opt-in hook bundles compose on one `BotPreset`.
//!
//! A single run observes all four module hooks at once: approval gates a tool,
//! the subagent registry injects its prompt section, the tool-result pipeline
//! fills an empty result, and the per-turn context is visible to a tool.

use std::fs;
use std::sync::Arc;
use std::sync::Mutex;

use slimcode_app::agent_definition::{AgentRegistry, load_registry};
use slimcode_app::approval::{
    ApprovalConfig, ApprovalRuntime, ControlLevel, RiskLevel, RiskTable, TurnKind,
    approval_bot_preset,
};
use slimcode_app::governance::PressureAnchor;
use slimcode_app::preset::BotPreset;
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::subagent::subagent_phase_hooks;
use slimcode_app::tool_result::ToolResultPipeline;
use slimcode_app::turn_context::{TurnContext, current_turn, turn_context_phase_hooks};
use slimcode_app::{
    AgentMessage, CancelToken, Delta, Engine, FinishReason, Message, Preset, Provider,
    ProviderConfig, Role, RunConfig, StopReason, TokenUsage, Tool, ToolSpec,
};

struct NullRenderer;
impl Renderer for NullRenderer {
    fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
        Ok(())
    }
}

struct Scripted {
    calls: usize,
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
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
        self.seen.lock().unwrap().push(messages.to_vec());
        if self.calls == 0 {
            on_delta(Delta::ToolCallStart {
                index: 0,
                id: "audit-1".into(),
                name: "audit".into(),
            })?;
            on_delta(Delta::ToolCallArgs {
                index: 0,
                fragment: "{}".into(),
            })?;
            on_delta(Delta::ToolCallStart {
                index: 1,
                id: "probe-1".into(),
                name: "probe".into(),
            })?;
            on_delta(Delta::ToolCallArgs {
                index: 1,
                fragment: "{}".into(),
            })?;
            on_delta(Delta::Done(FinishReason::ToolCalls))?;
        } else {
            on_delta(Delta::Text("done".into()))?;
            on_delta(Delta::Done(FinishReason::Stop))?;
        }
        self.calls += 1;
        Ok(None)
    }
}

fn registry(root: &std::path::Path) -> AgentRegistry {
    let agents = root.join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("scout.md"),
        "---\nname: scout\ndescription: Scouts the area.\n---\nBody\n",
    )
    .unwrap();
    load_registry(&agents, &["read".to_string()])
}

#[test]
fn approval_subagent_tool_result_and_turn_context_hooks_coexist() {
    let root = std::env::temp_dir().join(format!(
        "slimcode-preset-compose-{}-{}",
        std::process::id(),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let reg = registry(&root);

    let mut risks = RiskTable::new();
    risks.insert("audit".into(), RiskLevel::Exec);
    let mut approval_config = ApprovalConfig::default();
    approval_config
        .tools
        .insert("audit".into(), ControlLevel::Deny);
    let runtime = ApprovalRuntime::new(approval_config, risks, "bot:compose", TurnKind::Attended);
    let pipeline = ToolResultPipeline::new(&root, &PressureAnchor::new(32_000));
    let preset = approval_bot_preset(BotPreset::default(), runtime)
        .with_extra_hooks(move || subagent_phase_hooks(reg.clone()))
        .with_extra_hooks(move || pipeline.phase_hooks())
        .with_extra_hooks(move || turn_context_phase_hooks(TurnContext::new("feishu", "oc")));

    let contexts = Arc::new(Mutex::new(Vec::new()));
    let seen_contexts = Arc::clone(&contexts);
    let tools = vec![
        Tool::new("audit", "audit", serde_json::json!({}), |_| {
            Ok("must not run".into())
        }),
        Tool::new("probe", "probe", serde_json::json!({}), move |_| {
            let turn = current_turn().expect("turn context is installed");
            seen_contexts
                .lock()
                .unwrap()
                .push(format!("{}:{}", turn.channel(), turn.chat_id()));
            Ok(String::new())
        }),
    ];
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(Scripted {
        calls: 0,
        seen: Arc::clone(&seen),
    });
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let context = slimcode_app::context::Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let mut renderer = NullRenderer;
    let mut engine = Engine::new(&mut provider, &tools, &config)
        .with_preset(Preset::Bot(preset))
        .with_run_config(RunConfig {
            parallel_tools: false,
            ..RunConfig::default()
        });
    let (messages, stop) = engine
        .run_turn(context, &CancelToken::new(), &mut renderer, &mut |_, _| {
            Ok(())
        })
        .expect("run");
    assert_eq!(stop, StopReason::Completed);

    let transcripts = seen.lock().unwrap();
    assert!(
        transcripts
            .iter()
            .flatten()
            .any(|m| m.text_content().contains("# Available Agents")),
        "subagent hook staged its prompt section"
    );
    drop(transcripts);

    let texts: Vec<String> = messages
        .iter()
        .filter(|m| m.role() == &Role::Tool)
        .map(|m| m.text_content())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("DENIED")),
        "approval gate ran: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("completed with no output")),
        "tool-result pipeline ran: {texts:?}"
    );
    assert_eq!(
        contexts.lock().unwrap().as_slice(),
        &["feishu:oc".to_string()],
        "turn-context hook ran"
    );
    let _ = fs::remove_dir_all(&root);
}
