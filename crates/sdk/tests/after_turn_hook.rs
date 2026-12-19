//! SDK after-turn hook tests driven through the public `AgentSession` seam
//! with a scripted provider. Every assertion reads a host-observable surface:
//! the hook context, provider calls, `SdkEvent`s, stop reason and error return.

use crate::common::{
    FakeProvider, Recorder, done_stop, done_tools, probe_tool, tc_args, tc_start, test_env, text,
};

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures::executor::block_on;

use slimcode_sdk::{
    AfterTurnCtx, AgentSession, AgentSessionOptions, SdkEvent, StopReason, create_agent_session,
};

type Hook = Arc<dyn Fn(&AfterTurnCtx) -> Result<(), String> + Send + Sync>;

fn session_with(cwd: &Path, provider: FakeProvider, hook: Hook) -> Result<AgentSession, String> {
    create_agent_session(
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![probe_tool()])
            .with_after_turn(hook),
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

fn has_turn_finished(events: &[SdkEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, SdkEvent::TurnFinished { .. }))
}

#[test]
fn hook_runs_once_on_completed_before_turn_finished_with_read_only_context() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-completed");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let finished_at_hook = Arc::new(Mutex::new(false));
    let recorder = Recorder::new();
    let s = Arc::clone(&seen);
    let f = Arc::clone(&finished_at_hook);
    let r = recorder.clone();
    let hook: Hook = Arc::new(move |ctx| {
        *f.lock().expect("flag lock") = has_turn_finished(&r.events());
        s.lock().expect("seen lock").push((
            ctx.stop_reason.clone(),
            ctx.iterations,
            ctx.messages().to_vec(),
        ));
        Ok(())
    });

    let session = session_with(&cwd, FakeProvider::new(tool_then_answer()), hook)
        .expect("create_agent_session");
    drop(session.subscribe(recorder.listener()));

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Completed);

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1, "one after-turn hook per run");
    assert_eq!(seen[0].0, StopReason::Completed);
    assert_eq!(seen[0].1, 2, "two loop iterations completed");
    assert_eq!(
        seen[0].2.last().expect("final history").text_content(),
        "done"
    );
    assert!(
        !*finished_at_hook.lock().expect("flag lock"),
        "the hook must run before TurnFinished is emitted"
    );
    assert!(
        has_turn_finished(&recorder.events()),
        "TurnFinished still delivered"
    );
}

#[test]
fn hook_runs_on_cancel_with_cancelled_reason() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-cancel");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let hook: Hook = Arc::new(move |ctx| {
        s.lock().expect("seen lock").push(ctx.stop_reason.clone());
        Ok(())
    });
    let provider = FakeProvider::new(vec![vec![
        tc_start(0, "c1", "probe"),
        tc_args(0, "{}"),
        done_tools(),
    ]])
    .cancels_on(1);
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");

    assert_eq!(session.prompt("go").expect("prompt"), StopReason::Cancelled);
    assert_eq!(
        *seen.lock().expect("seen lock"),
        vec![StopReason::Cancelled],
        "after_turn runs on the cancel path"
    );
}

#[test]
fn hook_does_not_run_on_provider_error() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-provider-error");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let hook: Hook = Arc::new(move |_ctx| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let provider = FakeProvider::new(tool_then_answer()).fails_on(0);
    let session = session_with(&cwd, provider, hook).expect("create_agent_session");
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    assert!(session.prompt("go").is_err(), "provider error propagates");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "kernel skips after_turn on the error path"
    );
    assert!(!has_turn_finished(&recorder.events()));
}

#[test]
fn hook_error_fails_the_turn_without_turn_finished_or_compaction() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-hook-error");
    let hook: Hook = Arc::new(|_ctx| Err("wrap-up failed".to_string()));
    let session = session_with(&cwd, FakeProvider::new(tool_then_answer()), hook)
        .expect("create_agent_session");
    let recorder = Recorder::new();
    drop(session.subscribe(recorder.listener()));

    let err = session.prompt("go").expect_err("hook error propagates");
    assert!(err.contains("wrap-up failed"), "unexpected error: {err}");
    let events = recorder.events();
    assert!(
        !has_turn_finished(&events),
        "no TurnFinished on a failed turn"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SdkEvent::Compacted { .. })),
        "a failed turn never compacts"
    );
}

#[test]
fn hook_observes_max_iterations_stop_reason() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-guardrail");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let hook: Hook = Arc::new(move |ctx| {
        s.lock()
            .expect("seen lock")
            .push((ctx.stop_reason.clone(), ctx.iterations));
        Ok(())
    });
    let session = create_agent_session(
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(FakeProvider::new(tool_then_answer())))
            .with_tools(vec![probe_tool()])
            .with_after_turn(hook)
            .with_run_config(slimcode_sdk::RunConfig {
                max_iterations: Some(1),
                ..Default::default()
            }),
    )
    .expect("create_agent_session");

    assert_eq!(
        session.prompt("go").expect("prompt"),
        StopReason::MaxIterations
    );
    assert_eq!(
        *seen.lock().expect("seen lock"),
        vec![(StopReason::MaxIterations, 1)],
        "hook sees the guardrail stop and the iteration count"
    );
}

#[test]
fn hook_runs_on_the_async_facade_path() {
    let (_guard, _home, cwd) = test_env("sdk-after-turn-async");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let hook: Hook = Arc::new(move |_ctx| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let session = Arc::new(
        session_with(&cwd, FakeProvider::new(tool_then_answer()), hook)
            .expect("create_agent_session"),
    );

    assert_eq!(
        block_on(session.prompt_async("go")).expect("prompt_async"),
        StopReason::Completed
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
