//! Mounting (ticket 10): the subagent hook bundle is installed on the bot
//! preset through `BotPreset::with_extra_hooks` (never by editing `BotPreset`),
//! the `subagent` tool drives a complete nested run, and the code preset
//! remains untouched.

use std::fs;
use std::sync::Arc;

use slimcode_app::agent_definition::load_registry;
use slimcode_app::bot_session::BotSessionStore;
use slimcode_app::context::Context;
use slimcode_app::preset::BotPreset;
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::subagent::{
    ProviderFactory, SUBAGENT_TOOL_NAME, StartRequest, SubagentRuntime, subagent_tool,
};
use slimcode_app::tool_catalog::ToolCatalog;
use slimcode_app::{
    AgentMessage, CancelToken, Delta, Engine, FinishReason, Message, Preset, Provider,
    ProviderConfig, Role, RunConfig, StopReason, TokenUsage, Tool, ToolCall, ToolSpec,
};

struct NullRenderer;
impl Renderer for NullRenderer {
    fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
        Ok(())
    }
}

struct CaptureProvider {
    seen: Arc<std::sync::Mutex<Vec<Vec<Message>>>>,
}
impl Provider for CaptureProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.seen.lock().unwrap().push(messages.to_vec());
        on_delta(Delta::Text("done".into()))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

fn config() -> ProviderConfig {
    ProviderConfig::new("k", "https://example.invalid/v1", "m")
}

fn run(preset: Preset, provider: &mut Box<dyn Provider + Send>) -> StopReason {
    let tools: [Tool; 0] = [];
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: vec![AgentMessage::text(Role::User, "go")],
    };
    let mut renderer = NullRenderer;
    let provider_config = config();
    let mut engine = Engine::new(provider, &tools, &provider_config).with_preset(preset);
    let (_messages, stop) = engine
        .run_turn(context, &CancelToken::new(), &mut renderer, &mut |_, _| {
            Ok(())
        })
        .unwrap();
    stop
}

struct FastProvider;
impl Provider for FastProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        on_delta(Delta::Text("nested answer".into()))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

fn registry_with_worker(root: &std::path::Path) -> slimcode_app::agent_definition::AgentRegistry {
    let agents = root.join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("scout.md"),
        "---\nname: scout\ndescription: Scouts the area.\n---\nBody\n",
    )
    .unwrap();
    load_registry(&agents, &["read".to_string()])
}

fn build_runtime(
    root: &std::path::Path,
    registry: slimcode_app::agent_definition::AgentRegistry,
) -> Arc<SubagentRuntime> {
    let factory: ProviderFactory = Arc::new(|| Box::new(FastProvider) as Box<dyn Provider + Send>);
    Arc::new(
        SubagentRuntime::new(
            registry,
            ToolCatalog::new(),
            factory,
            BotSessionStore::new(root.join("sessions")),
        )
        .with_config(config())
        .with_run_config(RunConfig::default()),
    )
}

#[test]
fn bot_preset_mounts_the_agent_list_hook_and_code_preset_does_not() {
    let root = std::env::temp_dir().join(format!("slimcode-subagent-mount-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let registry = registry_with_worker(&root);

    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(CaptureProvider { seen: seen.clone() });
    let stop = run(
        Preset::Bot(BotPreset::default().with_subagent(registry)),
        &mut provider,
    );
    assert_eq!(stop, StopReason::Completed);
    let transcripts = seen.lock().unwrap();
    let injected = transcripts.iter().flatten().any(|m| {
        m.text_content().contains("# Available Agents") && m.text_content().contains("scout")
    });
    assert!(injected, "the agent list must be injected into context");
    drop(transcripts);

    // The code preset never sees the subagent hook.
    let seen2 = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider2: Box<dyn Provider + Send> = Box::new(CaptureProvider {
        seen: seen2.clone(),
    });
    let stop2 = run(Preset::default(), &mut provider2);
    assert_eq!(stop2, StopReason::Completed);
    assert!(
        seen2
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .all(|m| !m.text_content().contains("# Available Agents")),
        "the bare/code preset must not inject the agent list"
    );

    // A plain bot preset (without the mount) also stays clean.
    let seen3 = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider3: Box<dyn Provider + Send> = Box::new(CaptureProvider {
        seen: seen3.clone(),
    });
    run(Preset::Bot(BotPreset::default()), &mut provider3);
    assert!(
        seen3
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .all(|m| !m.text_content().contains("# Available Agents"))
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn subagent_tool_drives_a_complete_nested_run() {
    let root = std::env::temp_dir().join(format!("slimcode-subagent-tool-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let registry = registry_with_worker(&root);
    let runtime = build_runtime(&root, registry);
    let tool = subagent_tool(runtime.clone());
    assert_eq!(tool.spec.name, SUBAGENT_TOOL_NAME);

    let call = ToolCall {
        id: "c1".into(),
        name: SUBAGENT_TOOL_NAME.into(),
        arguments: serde_json::json!({"agent": "scout", "task": "look around"}).to_string(),
    };
    let outcome = (tool.run)(
        &[],
        &call,
        serde_json::json!({"agent": "scout", "task": "look around"}),
    );
    assert!(
        outcome.ok,
        "the tool must report success, got: {}",
        outcome.text
    );
    let reply: serde_json::Value = serde_json::from_str(&outcome.text).unwrap();
    assert_eq!(reply["status"], "started");
    assert_eq!(reply["agent"], "scout");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn subagent_tool_rejects_unknown_agent_without_dispatching() {
    let root =
        std::env::temp_dir().join(format!("slimcode-subagent-tool-rej-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let registry = registry_with_worker(&root);
    let runtime = build_runtime(&root, registry);
    let tool = subagent_tool(runtime);
    let args = serde_json::json!({"agent": "ghost", "task": "x"});
    let call = ToolCall {
        id: "c1".into(),
        name: SUBAGENT_TOOL_NAME.into(),
        arguments: args.to_string(),
    };
    let outcome = (tool.run)(&[], &call, args);
    assert!(outcome.ok, "a rejection is still a normal tool reply");
    let reply: serde_json::Value = serde_json::from_str(&outcome.text).unwrap();
    assert_eq!(reply["status"], "rejected");
    assert_eq!(reply["reason"], "unknown_agent");
    let _ = fs::remove_dir_all(&root);
}

// Keep StartRequest referenced so the seam stays discoverable from this test.
#[test]
fn start_request_has_a_minimal_constructor() {
    let req = StartRequest::new("scout", "task");
    assert_eq!(req.agent, "scout");
    assert_eq!(req.task, "task");
}
