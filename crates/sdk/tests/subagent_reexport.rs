//! The subagent facility is reachable from `slimcode-sdk` alone (ADR-0038 D7):
//! a bot host depends on one crate and never reaches into `slimcode-app`.

use std::fs;
use std::sync::Arc;

use slimcode_sdk::{
    AcquireMode, AgentDefError, AgentRegistry, BotSessionStore, CancelToken, Delta,
    FORBIDDEN_AGENT_TOOLS, FinishReason, Message, PhaseHooks, Provider, ProviderConfig,
    ProviderFactory, ResultSink, StartRequest, SubagentResult, SubagentRuntime, TokenUsage,
    ToolCatalog, ToolOverrides, ToolSpec, load_registry, subagent_phase_hooks, subagent_tool,
};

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
        on_delta(Delta::Text("from sdk".into()))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

#[test]
fn a_bot_host_can_build_and_run_a_subagent_through_sdk_reexports() {
    let root = std::env::temp_dir().join(format!("slimcode-sdk-subagent-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let agents = root.join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("scout.md"),
        "---\nname: scout\ndescription: d\n---\nBody\n",
    )
    .unwrap();
    let registry: AgentRegistry = load_registry(&agents, &["read".to_string()]);
    assert!(registry.get("scout").is_some());
    assert!(FORBIDDEN_AGENT_TOOLS.contains(&"subagent"));

    let factory: ProviderFactory = Arc::new(|| Box::new(FastProvider) as Box<dyn Provider + Send>);
    let sink: ResultSink = Arc::new(|result: SubagentResult| {
        assert_eq!(result.agent, "scout");
    });
    let runtime = SubagentRuntime::new(
        registry,
        ToolCatalog::new(),
        factory,
        BotSessionStore::new(root.join("sessions")),
    )
    .with_result_sink(sink);
    let completed = runtime
        .start_and_wait(
            StartRequest::new("scout", "go"),
            AcquireMode::RejectWhenFull,
        )
        .unwrap();
    assert!(completed.ok);
    assert_eq!(completed.body, "from sdk");

    let tool = subagent_tool(Arc::new(runtime));
    assert_eq!(tool.spec.name, "subagent");
    assert!(ToolOverrides::new().is_empty());
    let hooks: PhaseHooks<'static> =
        subagent_phase_hooks(load_registry(&root.join("no-such-dir"), &[]));
    assert!(hooks.pre_turn.is_empty(), "empty registry mounts no hook");
    assert_eq!(
        AgentDefError::MissingName.to_string(),
        "missing `name` in frontmatter"
    );
    let _ = fs::remove_dir_all(&root);
}
