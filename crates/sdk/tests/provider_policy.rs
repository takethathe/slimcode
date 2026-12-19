//! SDK provider-policy tests driven through the public `AgentSession` seam
//! (ticket 04). A scripted provider records the effective `ProviderConfig` of
//! every request and the policy records the iteration numbers it was asked
//! about, so every assertion reads as "what the provider / host saw on call N".
//!
//! The policy is a per-request patch: `Some` fields are authoritative for that
//! request, `None` fields fall back to the after-iteration hook's sticky
//! override and then the static option, and a value from an earlier request
//! never leaks into a later one. These tests pin that layering as well as the
//! failure path for a non-finite temperature.

use crate::common::{
    Recorder, done_stop, done_tools, probe_tool, tc_args, tc_start, test_env, text,
};

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use slimcode_sdk::{
    AfterIterationHook, AgentSession, AgentSessionOptions, CancelToken, Delta, IterationAction,
    Message, Provider, ProviderConfig, ProviderPolicy, ProviderSettingsPatch, SdkEvent, StopReason,
    TokenUsage, ToolSpec, create_agent_session,
};

/// A scripted provider that records the config handed to every `chat` call and
/// invokes `on_chat` with the 0-based call index. The callback is the
/// deterministic seam for "the host queued a follow-up mid-turn".
struct PolicyProvider {
    script: Vec<Vec<Delta>>,
    calls: usize,
    configs: Arc<Mutex<Vec<ProviderConfig>>>,
    on_chat: Arc<dyn Fn(usize) + Send + Sync>,
}

impl Provider for PolicyProvider {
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
        let n = self.calls;
        self.calls += 1;
        (self.on_chat)(n);
        for delta in self.script.get(n).cloned().unwrap_or_default() {
            on_delta(delta)?;
        }
        Ok(Some(TokenUsage::default()))
    }
}

fn provider(script: Vec<Vec<Delta>>, configs: &Arc<Mutex<Vec<ProviderConfig>>>) -> PolicyProvider {
    PolicyProvider {
        script,
        calls: 0,
        configs: Arc::clone(configs),
        on_chat: Arc::new(|_| {}),
    }
}

fn session_with(p: PolicyProvider, options: AgentSessionOptions) -> Result<AgentSession, String> {
    create_agent_session(
        options
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(p))
            .with_tools(vec![probe_tool()]),
    )
}

/// Build a session whose provider calls `on_chat` with a handle to the session
/// itself, so a follow-up can be queued mid-turn through the public API.
fn session_with_callback(
    cwd: &Path,
    script: Vec<Vec<Delta>>,
    configs: &Arc<Mutex<Vec<ProviderConfig>>>,
    policy: Arc<ProviderPolicy>,
    on_chat: impl Fn(usize, &AgentSession) + Send + Sync + 'static,
) -> Arc<AgentSession> {
    let slot: Arc<OnceLock<Arc<AgentSession>>> = Arc::new(OnceLock::new());
    let provider_slot = Arc::clone(&slot);
    let mut p = provider(script, configs);
    p.on_chat = Arc::new(move |n| {
        if let Some(session) = provider_slot.get() {
            on_chat(n, session);
        }
    });
    let session = Arc::new(
        session_with(
            p,
            AgentSessionOptions::new(Some(cwd.to_path_buf())).with_provider_policy(policy),
        )
        .expect("create_agent_session"),
    );
    assert!(slot.set(Arc::clone(&session)).is_ok(), "slot set once");
    session
}

fn tool_call() -> Vec<Delta> {
    vec![tc_start(0, "c", "probe"), tc_args(0, "{}"), done_tools()]
}

/// The policy runs before the first request, every tool-continuation request,
/// and the request created by a follow-up, with the upcoming 1-based iteration
/// number. This turn has two tool iterations, one final answer and one
/// follow-up-created answer: four requests, iterations 1..=4.
#[test]
fn policy_runs_before_every_request_with_the_upcoming_iteration_number() {
    let (_guard, _home, cwd) = test_env("sdk-policy-iterations");
    let configs = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let a = Arc::clone(&asked);
    let policy: Arc<ProviderPolicy> = Arc::new(move |iteration| {
        a.lock().expect("asked lock").push(iteration);
        ProviderSettingsPatch {
            thinking: None,
            temperature: Some(iteration as f32 / 10.0),
        }
    });
    let session = session_with_callback(
        &cwd,
        vec![
            tool_call(),
            tool_call(),
            vec![text("answer"), done_stop()],
            vec![text("after follow-up"), done_stop()],
        ],
        &configs,
        policy,
        |n, s| {
            if n == 0 {
                s.follow_up("FU::extra").expect("follow up");
            }
        },
    );

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    assert_eq!(
        *asked.lock().expect("asked lock"),
        vec![1, 2, 3, 4],
        "one policy evaluation per provider request, 1-based"
    );
    let seen = configs.lock().expect("configs lock").clone();
    assert_eq!(seen.len(), 4);
    for (i, config) in seen.iter().enumerate() {
        assert!(
            config.enable_thinking,
            "request {} keeps the default thinking flag (partial patch)",
            i + 1
        );
        assert_eq!(
            config.temperature,
            Some((i + 1) as f32 / 10.0),
            "request {} carries that iteration's policy temperature",
            i + 1
        );
    }
}

/// Full precedence on a three-iteration tool turn:
/// policy > hook sticky > static, with per-field `None` falling back and no
/// leakage from an earlier policy decision.
#[test]
fn policy_wins_over_hook_and_static_and_none_falls_back_without_leaking() {
    let (_guard, _home, cwd) = test_env("sdk-policy-precedence");
    let configs = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let a = Arc::clone(&asked);
    let policy: Arc<ProviderPolicy> = Arc::new(move |iteration| {
        a.lock().expect("asked lock").push(iteration);
        match iteration {
            1 => ProviderSettingsPatch {
                thinking: None,
                temperature: Some(0.9),
            },
            2 => ProviderSettingsPatch {
                thinking: Some(false),
                temperature: None,
            },
            _ => ProviderSettingsPatch::default(),
        }
    });
    let hook_iterations = Arc::new(Mutex::new(Vec::new()));
    let h = Arc::clone(&hook_iterations);
    let hook: Arc<AfterIterationHook> = Arc::new(move |ctx| {
        h.lock().expect("hook iterations lock").push(ctx.iteration);
        if ctx.iteration == 1 {
            ctx.set_thinking(true);
            ctx.set_temperature(0.1).expect("finite temperature");
        }
        Ok(IterationAction::Continue)
    });
    let p = provider(
        vec![tool_call(), tool_call(), vec![text("done"), done_stop()]],
        &configs,
    );
    let session = session_with(
        p,
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_thinking(false)
            .with_temperature(0.3)
            .with_provider_policy(policy)
            .with_after_iteration(hook),
    )
    .expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);
    assert_eq!(*asked.lock().expect("asked lock"), vec![1, 2, 3]);
    assert_eq!(
        *hook_iterations.lock().expect("hook iterations lock"),
        vec![1, 2]
    );

    let seen = configs.lock().expect("configs lock").clone();
    assert_eq!(seen.len(), 3);
    // Request 1: hook has not run yet; policy temperature beats the static
    // 0.3, and the unset thinking field falls back to the static false.
    assert!(!seen[0].enable_thinking);
    assert_eq!(seen[0].temperature, Some(0.9));
    // Request 2: policy thinking beats the hook's sticky true; the unset
    // temperature falls back to the hook's 0.1, not the static 0.3 or the
    // policy's earlier 0.9.
    assert!(!seen[1].enable_thinking);
    assert_eq!(seen[1].temperature, Some(0.1));
    // Request 3: both policy fields are None, so thinking shows the hook's
    // sticky true (proving request 2's policy false did not leak) and
    // temperature shows the hook's sticky 0.1.
    assert!(seen[2].enable_thinking);
    assert_eq!(seen[2].temperature, Some(0.1));
}

/// With the policy silent, a hook `reset_*` falls back to the static option for
/// thinking and to the base config for temperature (no static temperature set).
#[test]
fn hook_reset_falls_back_to_static_or_base_when_policy_is_silent() {
    let (_guard, _home, cwd) = test_env("sdk-policy-hook-reset");
    let configs = Arc::new(Mutex::new(Vec::new()));
    let policy: Arc<ProviderPolicy> = Arc::new(|_| ProviderSettingsPatch::default());
    let hook: Arc<AfterIterationHook> = Arc::new(|ctx| {
        match ctx.iteration {
            1 => {
                ctx.set_thinking(true);
                ctx.set_temperature(0.1).expect("finite temperature");
            }
            2 => {
                ctx.reset_thinking();
                ctx.reset_temperature();
            }
            _ => {}
        }
        Ok(IterationAction::Continue)
    });
    let p = provider(
        vec![
            tool_call(),
            tool_call(),
            tool_call(),
            vec![text("done"), done_stop()],
        ],
        &configs,
    );
    let session = session_with(
        p,
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_thinking(false)
            .with_provider_policy(policy)
            .with_after_iteration(hook),
    )
    .expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);
    let seen = configs.lock().expect("configs lock").clone();
    assert_eq!(seen.len(), 4);
    assert!(!seen[0].enable_thinking, "first request: static base");
    assert_eq!(seen[0].temperature, None);
    assert!(seen[1].enable_thinking, "hook sticky override");
    assert_eq!(seen[1].temperature, Some(0.1));
    assert!(
        !seen[2].enable_thinking,
        "reset thinking falls back to static"
    );
    assert_eq!(
        seen[2].temperature, None,
        "reset temperature falls back to base"
    );
    assert!(!seen[3].enable_thinking);
    assert_eq!(seen[3].temperature, None);
}

/// A non-finite temperature returned by the policy fails the turn along the
/// provider-error path: no provider call, no hook run, no `Stop` / turn-finished
/// event, and no config mutation applied.
#[test]
fn non_finite_policy_temperature_fails_without_a_provider_request() {
    for (tag, value) in [
        ("nan", f32::NAN),
        ("inf", f32::INFINITY),
        ("neg-inf", f32::NEG_INFINITY),
    ] {
        let (_guard, home, cwd) = test_env(&format!("sdk-policy-temperature-{tag}"));
        let configs = Arc::new(Mutex::new(Vec::new()));
        let hook_calls = Arc::new(Mutex::new(Vec::new()));
        let h = Arc::clone(&hook_calls);
        let hook: Arc<AfterIterationHook> = Arc::new(move |ctx| {
            h.lock().expect("hook calls lock").push(ctx.iteration);
            ctx.set_thinking(true);
            Ok(IterationAction::Continue)
        });
        let policy: Arc<ProviderPolicy> = Arc::new(move |_| ProviderSettingsPatch {
            thinking: Some(false),
            temperature: Some(value),
        });
        let p = provider(
            vec![tool_call(), vec![text("answer"), done_stop()]],
            &configs,
        );
        let session = session_with(
            p,
            AgentSessionOptions::new(Some(cwd.to_path_buf()))
                .with_provider_policy(policy)
                .with_after_iteration(hook),
        )
        .expect("create_agent_session");
        let recorder = Recorder::new();
        drop(session.subscribe(recorder.listener()));

        let err = session.prompt("go").expect_err("policy error propagates");
        assert!(
            err.contains("temperature"),
            "{tag}: expected a temperature error, got {err}"
        );
        assert!(
            configs.lock().expect("configs lock").is_empty(),
            "{tag}: no provider request may be issued"
        );
        assert!(
            hook_calls.lock().expect("hook calls lock").is_empty(),
            "{tag}: no tool batch ran, so no after-iteration hook"
        );
        let events = recorder.events();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SdkEvent::TurnFinished { .. })),
            "{tag}: a failed turn emits no terminal event"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SdkEvent::Display(slimcode_sdk::DisplayItem::Stop(_)))),
            "{tag}: no kernel Stop event on the error path"
        );
        let path = crate::common::store_for(&home, &cwd)
            .session_path(session.session_id())
            .expect("session path");
        if path.exists() {
            let log = std::fs::read_to_string(&path).expect("session log");
            let last: serde_json::Value =
                serde_json::from_str(log.lines().last().expect("closing record")).expect("json");
            assert_eq!(last["stop_reason"], "error", "{tag}: log closes on error");
        }
    }
}

/// `AgentSession` stays `Send + Sync` with the new callback, and the async
/// facade produces the same observable behavior as the synchronous `prompt`.
#[test]
fn agent_session_is_send_sync_and_async_parity_holds() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AgentSession>();

    fn policy() -> Arc<ProviderPolicy> {
        Arc::new(|iteration| ProviderSettingsPatch {
            thinking: Some(iteration % 2 == 0),
            temperature: Some(iteration as f32 / 10.0),
        })
    }
    fn script() -> Vec<Vec<Delta>> {
        vec![tool_call(), vec![text("done"), done_stop()]]
    }
    fn shape(events: &[SdkEvent]) -> Vec<String> {
        events.iter().map(|e| format!("{e:?}")).collect()
    }

    let (_guard, _home, cwd) = test_env("sdk-policy-async");

    let sync_configs = Arc::new(Mutex::new(Vec::new()));
    let sync_session = session_with(
        provider(script(), &sync_configs),
        AgentSessionOptions::new(Some(cwd.to_path_buf())).with_provider_policy(policy()),
    )
    .expect("sync session");
    let sync_recorder = Recorder::new();
    drop(sync_session.subscribe(sync_recorder.listener()));
    let sync_stop = sync_session.prompt("go").expect("sync prompt");

    let async_configs = Arc::new(Mutex::new(Vec::new()));
    let async_session = Arc::new(
        session_with(
            provider(script(), &async_configs),
            AgentSessionOptions::new(Some(cwd.to_path_buf())).with_provider_policy(policy()),
        )
        .expect("async session"),
    );
    let async_recorder = Recorder::new();
    drop(async_session.subscribe(async_recorder.listener()));
    let async_stop = futures::executor::block_on(Arc::clone(&async_session).prompt_async("go"))
        .expect("async prompt");

    assert_eq!(sync_stop, async_stop);
    assert_eq!(
        shape(&sync_recorder.events()),
        shape(&async_recorder.events())
    );
    assert_eq!(sync_session.messages(), async_session.messages());
    assert_eq!(
        *sync_configs.lock().expect("sync configs lock"),
        *async_configs.lock().expect("async configs lock"),
        "both prompt paths must see the same effective configs"
    );
}
