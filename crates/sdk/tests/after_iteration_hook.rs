//! SDK after-iteration hook tests driven through the public `AgentSession`
//! seam with a scripted provider. Every assertion reads a host-observable
//! surface: provider requests, `SdkEvent`s, session history, the JSONL log,
//! replay and error returns.

use crate::common::{
    FakeProvider, Recorder, done_stop, done_tools, probe_tool, tc_args, tc_start, test_env, text,
};

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slimcode_app::{Message, Role};
use slimcode_sdk::{
    AfterIterationCtx, AgentMessage, AgentSession, AgentSessionOptions, IterationAction, SdkEvent,
    StopReason, create_agent_session,
};

type Hook = Arc<dyn Fn(&mut AfterIterationCtx) -> Result<IterationAction, String> + Send + Sync>;

fn session_with(cwd: &Path, provider: FakeProvider, hook: Hook) -> Result<AgentSession, String> {
    create_agent_session(
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_after_iteration(hook),
    )
}

fn tool_then_answer() -> Vec<Vec<slimcode_app::Delta>> {
    vec![
        vec![
            tc_start(0, "call_1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ]
}

fn texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .map(|m| m.text_content().to_string())
        .collect()
}

#[test]
fn hook_observes_the_finished_iteration_and_appends_reach_every_observable_surface() {
    let (_guard, home, cwd) = test_env("sdk-after-iteration-append");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let iterations = Arc::new(Mutex::new(Vec::new()));
    let snapshot = Arc::new(Mutex::new(Vec::new()));
    let i = Arc::clone(&iterations);
    let s = Arc::clone(&snapshot);
    let hook: Hook = Arc::new(move |ctx| {
        i.lock().expect("iterations lock").push(ctx.iteration);
        s.lock()
            .expect("snapshot lock")
            .push(ctx.messages().to_vec());
        ctx.append_user_message("APPENDED::one");
        Ok(IterationAction::Continue)
    });
    let provider = FakeProvider::new(tool_then_answer()).records_into(Arc::clone(&seen));
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    assert_eq!(*iterations.lock().expect("iterations lock"), vec![1]);
    let snapshots = snapshot.lock().expect("snapshot lock").clone();
    assert_eq!(snapshots.len(), 1);
    let last = snapshots[0].last().expect("tool result in snapshot");
    assert_eq!(last.role(), &Role::Tool);
    assert_eq!(last.text_content(), "probed");

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 2, "one config per provider request");
    assert!(
        texts(&seen[1]).contains(&"APPENDED::one".to_string()),
        "the next provider request must see the appended message: {:?}",
        texts(&seen[1])
    );

    let events = recorder.message_events();
    assert!(
        events
            .iter()
            .any(|(m, usage)| { m.text_content() == "APPENDED::one" && usage.is_none() }),
        "the append must be a usage-free Message event"
    );

    let history = session.messages();
    assert!(
        history.iter().any(|m| m.text_content() == "APPENDED::one"),
        "the append must enter session.messages"
    );

    let path = crate::common::store_for(&home, &cwd)
        .session_path(session.session_id())
        .expect("session path");
    let log = std::fs::read_to_string(&path).expect("session log");
    assert!(log.contains("APPENDED::one"), "the append must be logged");

    let replayed = crate::common::store_for(&home, &cwd)
        .load(session.session_id())
        .expect("replay")
        .session;
    assert_eq!(
        replayed.messages, history,
        "replay must match session history"
    );
    assert!(
        replayed
            .messages
            .iter()
            .any(|m: &AgentMessage| m.text_content() == "APPENDED::one"),
        "replay must contain the append"
    );
}

#[test]
fn many_appends_are_flushed_in_order_and_stop_completes_without_a_next_request() {
    let (_guard, home, cwd) = test_env("sdk-after-iteration-stop");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let hook: Hook = Arc::new(|ctx| {
        ctx.append_user_message("APPENDED::first");
        ctx.append_user_message("APPENDED::second");
        ctx.append_user_message("APPENDED::third");
        Ok(IterationAction::Stop)
    });
    let provider = FakeProvider::new(tool_then_answer()).records_into(Arc::clone(&seen));
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1, "Stop must not issue another request");

    let history = session.messages();
    let appended: Vec<String> = history
        .iter()
        .filter_map(|m| {
            let t = m.text_content();
            t.starts_with("APPENDED::").then_some(t)
        })
        .collect();
    assert_eq!(
        appended,
        vec![
            "APPENDED::first".to_string(),
            "APPENDED::second".to_string(),
            "APPENDED::third".to_string()
        ],
        "appends must be flushed in call order"
    );

    let events = recorder.events();
    let stop_events: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SdkEvent::Display(slimcode_sdk::DisplayItem::Stop(_))))
        .collect();
    assert_eq!(stop_events.len(), 1, "one kernel Stop event");
    let turn_finished: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SdkEvent::TurnFinished { .. }))
        .collect();
    assert_eq!(turn_finished.len(), 1, "one terminal turn event");
    let appended_events: Vec<_> = recorder
        .message_events()
        .into_iter()
        .filter(|(m, usage)| m.text_content().starts_with("APPENDED::") && usage.is_none())
        .collect();
    assert_eq!(appended_events.len(), 3);

    let path = crate::common::store_for(&home, &cwd)
        .session_path(session.session_id())
        .expect("session path");
    let log = std::fs::read_to_string(&path).expect("session log");
    assert!(log.find("APPENDED::first").unwrap() < log.find("APPENDED::second").unwrap());
    assert!(log.find("APPENDED::second").unwrap() < log.find("APPENDED::third").unwrap());
    let replayed = crate::common::store_for(&home, &cwd)
        .load(session.session_id())
        .expect("replay")
        .session;
    assert_eq!(replayed.messages, history);
}

#[test]
fn hook_runs_on_each_tool_iteration_and_not_on_the_final_answer() {
    let (_guard, _home, cwd) = test_env("sdk-after-iteration-multi");
    let iterations = Arc::new(Mutex::new(Vec::new()));
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let i = Arc::clone(&iterations);
    let s = Arc::clone(&snapshots);
    let hook: Hook = Arc::new(move |ctx| {
        i.lock().expect("iterations lock").push(ctx.iteration());
        s.lock()
            .expect("snapshot lock")
            .push(ctx.messages().to_vec());
        ctx.append_user_message(format!("APPENDED::iteration-{}", ctx.iteration));
        Ok(IterationAction::Continue)
    });
    let script = vec![
        vec![tc_start(0, "c1", "probe"), tc_args(0, "{}"), done_tools()],
        vec![tc_start(0, "c2", "probe"), tc_args(0, "{}"), done_tools()],
        vec![text("final"), done_stop()],
    ];
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(script).records_into(Arc::clone(&seen));
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    assert_eq!(*iterations.lock().expect("iterations lock"), vec![1, 2]);
    let snapshots = snapshot_texts(&snapshots);
    assert!(snapshots[0].contains(&"probed".to_string()));
    assert!(snapshots[1].contains(&"APPENDED::iteration-1".to_string()));
    assert_eq!(snapshots[1].iter().filter(|t| **t == "probed").count(), 2);

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 3);
    assert!(texts(&seen[1]).contains(&"APPENDED::iteration-1".to_string()));
    assert!(texts(&seen[2]).contains(&"APPENDED::iteration-2".to_string()));
}

fn snapshot_texts(snapshots: &Arc<Mutex<Vec<Vec<AgentMessage>>>>) -> Vec<Vec<String>> {
    snapshots
        .lock()
        .expect("snapshot lock")
        .iter()
        .map(|messages| {
            messages
                .iter()
                .map(|m| m.text_content().to_string())
                .collect()
        })
        .collect()
}

#[test]
fn an_all_skipped_tool_batch_still_runs_the_hook() {
    let (_guard, home, cwd) = test_env("sdk-after-iteration-skipped");
    let skill_dir = home.join("skills").join("tdd");
    std::fs::create_dir_all(&skill_dir).expect("skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: tdd\ndescription: test first\n---\n\nRED GREEN REFACTOR\n",
    )
    .expect("write skill");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let c = Arc::clone(&calls);
    let hook: Hook = Arc::new(move |ctx| {
        c.lock().expect("calls lock").push(ctx.iteration);
        assert!(
            ctx.messages()
                .last()
                .expect("tool result")
                .text_content()
                .contains("RED GREEN REFACTOR"),
            "the skipped batch's result must be in the snapshot"
        );
        ctx.append_user_message("APPENDED::after-skip");
        Ok(IterationAction::Continue)
    });
    let script = vec![
        vec![
            tc_start(0, "c1", "read"),
            tc_args(0, r#"{"path": "../home/skills/tdd/SKILL.md"}"#),
            done_tools(),
        ],
        vec![text("done"), done_stop()],
    ];
    let seen = Arc::new(Mutex::new(Vec::new()));
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(
                FakeProvider::new(script).records_into(Arc::clone(&seen)),
            ))
            .with_after_iteration(hook),
    )
    .expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);
    assert_eq!(*calls.lock().expect("calls lock"), vec![1]);
    assert!(
        texts(&seen.lock().expect("seen lock")[1]).contains(&"APPENDED::after-skip".to_string())
    );
}

#[test]
fn cancel_and_provider_error_do_not_run_the_hook() {
    let (_guard, _home, cwd) = test_env("sdk-after-iteration-errors");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let hook: Hook = Arc::new(move |_ctx| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(IterationAction::Continue)
    });

    let cancelled = session_with(
        &cwd,
        FakeProvider::new(vec![vec![
            tc_start(0, "c1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ]])
        .cancels_on(1),
        Arc::clone(&hook),
    )
    .expect("create_agent_session");
    assert_eq!(
        cancelled.prompt("go").expect("prompt"),
        StopReason::Cancelled
    );

    let failed = session_with(
        &cwd,
        FakeProvider::new(vec![vec![
            tc_start(0, "c1", "probe"),
            tc_args(0, "{}"),
            done_tools(),
        ]])
        .fails_on(0),
        hook,
    )
    .expect("create_agent_session");
    assert!(failed.prompt("go").is_err(), "provider error propagates");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "post_iteration must not run on cancel or provider error"
    );
}

#[test]
fn hook_settings_are_sticky_resettable_and_reject_non_finite_temperature() {
    let (_guard, _home, cwd) = test_env("sdk-after-iteration-settings");
    let iterations = Arc::new(Mutex::new(Vec::new()));
    let i = Arc::clone(&iterations);
    let hook: Hook = Arc::new(move |ctx| {
        i.lock().expect("iterations lock").push(ctx.iteration);
        match ctx.iteration {
            1 => {
                ctx.set_thinking(false);
                ctx.set_temperature(0.1).expect("finite temperature");
                assert!(ctx.set_temperature(f32::NAN).is_err());
                assert!(ctx.set_temperature(f32::INFINITY).is_err());
            }
            2 => {
                ctx.reset_thinking();
                ctx.set_temperature(0.2).expect("finite temperature");
            }
            _ => panic!("unexpected iteration"),
        }
        Ok(IterationAction::Continue)
    });
    let script = vec![
        vec![tc_start(0, "c1", "probe"), tc_args(0, "{}"), done_tools()],
        vec![tc_start(0, "c2", "probe"), tc_args(0, "{}"), done_tools()],
        vec![text("done"), done_stop()],
    ];
    let configs = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(script).records_config_into(Arc::clone(&configs));
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");
    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);
    assert_eq!(*iterations.lock().expect("iterations lock"), vec![1, 2]);

    let configs = configs.lock().expect("configs lock").clone();
    assert_eq!(configs.len(), 3);
    assert!(configs[0].enable_thinking);
    assert_eq!(configs[0].temperature, None);
    assert!(!configs[1].enable_thinking, "iteration 1's sticky override");
    assert_eq!(configs[1].temperature, Some(0.1));
    assert!(configs[2].enable_thinking, "reset restores the base flag");
    assert_eq!(configs[2].temperature, Some(0.2));
}

#[test]
fn hook_error_fails_without_turn_finished_and_discards_every_change() {
    let (_guard, home, cwd) = test_env("sdk-after-iteration-error");
    let calls = AtomicUsize::new(0);
    let hook: Hook = Arc::new(move |ctx| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            ctx.append_user_message("APPENDED::discard-me");
            ctx.set_thinking(false);
            ctx.set_temperature(0.9).expect("finite temperature");
            return Err("hook exploded".to_string());
        }
        Ok(IterationAction::Continue)
    });
    let configs = Arc::new(Mutex::new(Vec::new()));
    let provider = FakeProvider::new(vec![
        vec![tc_start(0, "c1", "probe"), tc_args(0, "{}"), done_tools()],
        vec![text("answer"), done_stop()],
        vec![text("second answer"), done_stop()],
    ])
    .records_config_into(Arc::clone(&configs));
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    let err = session.prompt("go").expect_err("hook error propagates");
    assert!(err.contains("hook exploded"), "got: {err}");
    let events = recorder.events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SdkEvent::TurnFinished { .. })),
        "a failed turn emits no terminal event"
    );
    let path = crate::common::store_for(&home, &cwd)
        .session_path(session.session_id())
        .expect("session path");
    let log = std::fs::read_to_string(&path).expect("session log");
    let last: serde_json::Value =
        serde_json::from_str(log.lines().last().expect("closing record")).expect("json");
    assert_eq!(
        last["stop_reason"], "error",
        "log closes on an error boundary"
    );
    assert!(!log.contains("APPENDED::discard-me"));

    // A later turn proves the failed turn's config mutation was never applied.
    assert_eq!(
        session.prompt("again").expect("second prompt"),
        StopReason::Completed
    );
    let configs = configs.lock().expect("configs lock").clone();
    assert_eq!(configs.len(), 2);
    assert!(
        configs[1].enable_thinking,
        "no sticky leak from the failed turn"
    );
    assert_eq!(configs[1].temperature, None);
    assert!(
        !session
            .messages()
            .iter()
            .any(|m| m.text_content() == "APPENDED::discard-me"),
        "no staged append survived the error"
    );
}

#[test]
fn agent_session_is_send_sync_and_prompt_async_matches_prompt() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AgentSession>();

    fn script() -> Vec<Vec<slimcode_app::Delta>> {
        tool_then_answer()
    }
    fn hook() -> Hook {
        Arc::new(|ctx| {
            ctx.append_user_message(format!("APPENDED::{}", ctx.iteration));
            Ok(IterationAction::Continue)
        })
    }
    fn shape(events: &[SdkEvent]) -> Vec<String> {
        events.iter().map(|e| format!("{e:?}")).collect()
    }

    let (_guard, _home, cwd) = test_env("sdk-after-iteration-async");
    let sync_session =
        session_with(&cwd, FakeProvider::new(script()), hook()).expect("create_agent_session");
    let sync_recorder = Recorder::new();
    drop(sync_session.subscribe(sync_recorder.listener()));
    let sync_stop = sync_session.prompt("go").expect("sync prompt");

    let async_session = Arc::new(
        session_with(&cwd, FakeProvider::new(script()), hook()).expect("create_agent_session"),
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
    assert!(
        async_session
            .messages()
            .iter()
            .any(|m| m.text_content() == "APPENDED::1"),
        "the async facade must run the hook too"
    );
}

#[test]
fn a_pre_tool_abort_never_reaches_post_iteration() {
    use slimcode_sdk::{
        CancelToken, Context, DisplayItem, Engine, HookAction, PhaseHooks, PostIteration, PreTool,
        Preset, ProviderConfig, Renderer, ToolHookAction,
    };

    struct Null;
    impl Renderer for Null {
        fn render(&mut self, _item: &DisplayItem) -> Result<(), String> {
            Ok(())
        }
    }

    let script = vec![vec![
        tc_start(0, "c1", "probe"),
        tc_args(0, "{}"),
        done_tools(),
    ]];
    let mut provider: Box<dyn slimcode_sdk::Provider + Send> = Box::new(FakeProvider::new(script));
    let tools = vec![probe_tool()];
    let config = ProviderConfig::new("k", "https://example.invalid/v1", "m");
    let hook_runs = Arc::new(AtomicUsize::new(0));
    let runs = Arc::clone(&hook_runs);
    let mut phases = PhaseHooks::default();
    phases
        .pre_tool
        .push(PreTool(Box::new(|_spec, _state, _index| {
            Ok(ToolHookAction::Abort {
                reason: "no tools today".to_string(),
            })
        })));
    phases.post_iteration.push(PostIteration(Box::new(
        move |_spec: &slimcode_sdk::RunSpec, _state: &mut slimcode_sdk::RunState| {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok(HookAction::Continue)
        },
    )));
    let mut engine =
        Engine::new(&mut provider, &tools, &config).with_preset(Preset::Custom(phases));
    let (_, stop) = engine
        .run_turn(
            Context {
                system: slimcode_sdk::Message::text(slimcode_sdk::Role::System, "sys"),
                messages: vec![AgentMessage::text(slimcode_sdk::Role::User, "go")],
            },
            &CancelToken::new(),
            &mut Null,
            &mut |_, _| Ok(()),
        )
        .expect("run turn");
    assert_eq!(stop, StopReason::Completed);
    assert_eq!(hook_runs.load(Ordering::SeqCst), 0);
}
