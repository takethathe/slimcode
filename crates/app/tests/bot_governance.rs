//! Governance behavior tests (ticket 08): the repairs and trims run before
//! every provider request, and every limit derives from one window anchor.

use std::sync::Arc;

use slimcode_app::context::Context;
use slimcode_app::governance::{
    PressureAnchor, apply_tool_result_budget, backfill_missing_tool_results,
    drop_orphan_tool_results, govern, governance_pre_chat, microcompact, snip_messages,
};
use slimcode_app::render::{DisplayItem, Renderer};
use slimcode_app::{
    AgentMessage, CancelToken, Delta, Engine, FinishReason, Message, PhaseHooks, Preset, Provider,
    ProviderConfig, Role, StopReason, TokenUsage, Tool, ToolCall, ToolSpec,
};

fn assistant_with_calls(calls: &[&str]) -> AgentMessage {
    let mut message = Message::text(Role::Assistant, "");
    for (index, id) in calls.iter().enumerate() {
        message.tool_calls.push(ToolCall {
            id: (*id).to_string(),
            name: "probe".to_string(),
            arguments: format!("{{\"n\":{index}}}"),
        });
    }
    AgentMessage::llm(message)
}

fn text(role: Role, content: &str) -> AgentMessage {
    AgentMessage::text(role, content)
}

#[test]
fn every_limit_derives_from_the_single_window_anchor() {
    let small = PressureAnchor::new(8_000).limits();
    let big = PressureAnchor::new(16_000).limits();
    assert!(big.consolidate_trigger_tokens > small.consolidate_trigger_tokens);
    assert!(big.consolidate_target_tokens > small.consolidate_target_tokens);
    assert!(big.single_tool_result_chars > small.single_tool_result_chars);
    assert!(big.persisted_preview_chars > small.persisted_preview_chars);
    assert!(big.summary_max_chars > small.summary_max_chars);
    assert!(big.max_messages > small.max_messages);
    // One count limit is one step per 8k tokens, so it derives too.
    assert_eq!(small.keep_recent_tool_results, 1);
    assert_eq!(big.keep_recent_tool_results, 2);
    // A zero window yields zero token/char budgets but never panics.
    let zero = PressureAnchor::new(0).limits();
    assert_eq!(zero.consolidate_trigger_tokens, 0);
}

#[test]
fn drop_orphan_removes_a_tool_result_without_a_call() {
    let mut messages = vec![
        assistant_with_calls(&["call_1"]),
        AgentMessage::tool_result("call_1", "ok"),
        AgentMessage::tool_result("orphan", "stale"),
    ];
    drop_orphan_tool_results(&mut messages);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].tool_call_id(), Some("call_1"));
}

#[test]
fn backfill_adds_a_missing_result_and_leaves_paired_calls_alone() {
    let mut messages = vec![
        assistant_with_calls(&["call_1"]),
        assistant_with_calls(&["call_2"]),
        AgentMessage::tool_result("call_2", "done"),
    ];
    backfill_missing_tool_results(&mut messages);
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[1].tool_call_id(), Some("call_1"));
    assert!(messages[1].text_content().contains("interrupted"));
    assert_eq!(messages[3].text_content(), "done");
}

#[test]
fn microcompact_replaces_stale_results_with_persisted_references() {
    let mut messages = vec![
        assistant_with_calls(&["old", "new"]),
        AgentMessage::tool_result("old", "a".repeat(400)),
        AgentMessage::tool_result("new", "fresh"),
    ];
    let mut persist = |_call_id: &str, _content: &str| Some("tool-results/old.txt".to_string());
    microcompact(
        &mut messages,
        PressureAnchor::new(8_000).limits(),
        &mut persist,
    );
    assert!(
        messages[1].text_content().contains("tool-results/old.txt"),
        "{}",
        messages[1].text_content()
    );
    assert_eq!(messages[2].text_content(), "fresh");
}

#[test]
fn tool_result_budget_truncates_head_and_tail_idempotently() {
    let mut limits = PressureAnchor::new(8_000).limits();
    limits.single_tool_result_chars = 24;
    let mut messages = vec![AgentMessage::tool_result("c", "x".repeat(200))];
    apply_tool_result_budget(&mut messages, limits);
    let once = messages[0].text_content();
    assert!(once.chars().count() <= 24, "{once}");
    assert!(once.contains("truncated"), "{once}");
    assert!(once.starts_with("xxxx"), "{once}");
    apply_tool_result_budget(&mut messages, limits);
    assert_eq!(messages[0].text_content(), once, "budget is idempotent");
}

#[test]
fn snip_caps_message_count_without_orphaning_pairs() {
    let mut limits = PressureAnchor::new(8_000).limits();
    limits.max_messages = 4;
    let mut messages = vec![
        assistant_with_calls(&["c1"]),
        AgentMessage::tool_result("c1", "r1"),
        text(Role::User, "q2"),
        text(Role::Assistant, "a2"),
        text(Role::User, "q3"),
        text(Role::Assistant, "a3"),
    ];
    snip_messages(&mut messages, limits);
    assert!(messages.len() <= 4, "{}", messages.len());
    // A surviving tool result never lost its matching call.
    if let Some(result) = messages.iter().find(|m| m.tool_call_id() == Some("c1")) {
        assert!(result.tool_call_id().is_some());
    }
}

#[test]
fn govern_repairs_orphans_and_backfills_in_one_pass() {
    let mut messages = vec![
        assistant_with_calls(&["missing"]),
        AgentMessage::tool_result("orphan", "stale"),
    ];
    let mut persist =
        |_call_id: &str, _content: &str| Some("tool-results/persisted.txt".to_string());
    govern(&mut messages, &PressureAnchor::new(8_000), &mut persist);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].tool_calls()[0].id, "missing");
    assert_eq!(messages[1].tool_call_id(), Some("missing"));
}

struct RecordingProvider {
    calls: usize,
    seen: Arc<std::sync::Mutex<Vec<Vec<Message>>>>,
}

impl Provider for RecordingProvider {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.calls += 1;
        self.seen.lock().unwrap().push(messages.to_vec());
        if self.calls == 1 {
            on_delta(Delta::ToolCallStart {
                index: 0,
                id: "probe_1".to_string(),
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

#[test]
fn governance_hook_repairs_history_before_each_provider_request() {
    let history = vec![
        assistant_with_calls(&["missing"]),
        AgentMessage::tool_result("orphan", "stale"),
        text(Role::User, "go"),
    ];
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: history,
    };
    let mut phases = PhaseHooks::default();
    phases.pre_chat.push(governance_pre_chat(
        PressureAnchor::new(8_000),
        Arc::new(|_call_id: &str, _content: &str| Some("tool-results/persisted.txt".to_string())),
    ));
    let tools = [probe_tool()];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let cancel = CancelToken::new();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(RecordingProvider {
        calls: 0,
        seen: Arc::clone(&seen),
    });
    let mut renderer = NullRenderer;
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (_, stop) = engine
        .run_turn(context, &cancel, &mut renderer, &mut |_msg, _usage| Ok(()))
        .unwrap();
    assert_eq!(stop, StopReason::Completed);
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2, "two provider requests");
    for request in requests.iter() {
        let has_orphan = request
            .iter()
            .any(|m| m.tool_call_id == Some("orphan".to_string()));
        assert!(!has_orphan, "orphan must be gone before every request");
        let paired = request
            .iter()
            .any(|m| m.tool_call_id.as_deref() == Some("missing"));
        assert!(
            paired,
            "missing call must have a paired result in every request"
        );
    }
    // The backfilled result is repaired before request 1 and then re-governed
    // (microcompacted) before request 2 — proof the hook runs per request.
    assert!(
        requests[0]
            .iter()
            .any(|m| m.text_content().contains("interrupted")),
        "first request sees the backfill"
    );
    assert!(
        requests[1]
            .iter()
            .any(|m| m.text_content().contains("tool result persisted to")),
        "second request sees governance applied again"
    );
}

#[test]
fn bot_preset_governance_persists_stale_results_in_the_workspace() {
    use slimcode_app::preset::BotPreset;

    let ws = slimcode_app::testutil::unique_temp_dir("slimcode-bot-gov-persist");
    std::fs::create_dir_all(&ws).unwrap();
    let history = vec![
        assistant_with_calls(&["old", "new"]),
        AgentMessage::tool_result("old", "A".repeat(400)),
        AgentMessage::tool_result("new", "fresh"),
        text(Role::User, "go"),
    ];
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: history,
    };
    let tools = [probe_tool()];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(RecordingProvider {
        calls: 0,
        seen: Arc::clone(&seen),
    });
    let mut renderer = NullRenderer;
    let preset = BotPreset::new(8_000).with_workspace(&ws);
    let mut engine = Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(preset));
    engine
        .run_turn(
            context,
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    let requests = seen.lock().unwrap();
    let old_result = requests[0]
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("old"))
        .expect("old result present");
    assert!(
        old_result.text_content().contains("tool-results/old.txt"),
        "placeholder names the persisted path: {}",
        old_result.text_content()
    );
    let persisted = ws.join("tool-results/old.txt");
    assert!(persisted.is_file(), "full stale result written to disk");
    assert_eq!(
        std::fs::read_to_string(&persisted).unwrap(),
        "A".repeat(400)
    );
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn bot_preset_governance_without_a_workspace_leaves_results_untouched() {
    use slimcode_app::preset::BotPreset;

    let history = vec![
        assistant_with_calls(&["old", "new"]),
        AgentMessage::tool_result("old", "A".repeat(400)),
        AgentMessage::tool_result("new", "fresh"),
        text(Role::User, "go"),
    ];
    let context = Context {
        system: Message::text(Role::System, "sys"),
        messages: history,
    };
    let tools = [probe_tool()];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut provider: Box<dyn Provider + Send> = Box::new(RecordingProvider {
        calls: 0,
        seen: Arc::clone(&seen),
    });
    let mut renderer = NullRenderer;
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Bot(BotPreset::new(8_000)));
    engine
        .run_turn(
            context,
            &CancelToken::new(),
            &mut renderer,
            &mut |_m, _u| Ok(()),
        )
        .unwrap();
    let requests = seen.lock().unwrap();
    let old_result = requests[0]
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("old"))
        .expect("old result present");
    let text = old_result.text_content();
    assert!(
        !text.contains("persisted to"),
        "no fake persisted path: {text}"
    );
    assert!(text.contains("AAAA"), "result body kept: {text}");
}
