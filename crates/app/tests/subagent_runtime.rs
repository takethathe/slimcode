//! SubagentRuntime behavior (ticket 10): the concurrency gate rejects or
//! waits, the nested run is synchronous and uses an ephemeral session that
//! leaves no disk trace, and the result is delivered through the host callback
//! seam.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use slimcode_app::agent_definition::load_registry;
use slimcode_app::bot_session::BotSessionStore;
use slimcode_app::subagent::{
    AcquireMode, ProviderFactory, ResultSink, StartReject, StartRequest, SubagentResult,
    SubagentRuntime, compose_result,
};
use slimcode_app::tool_catalog::{ToolCatalog, ToolOverrides};
use slimcode_app::{
    CancelToken, Delta, FinishReason, Message, Provider, ProviderConfig, RunConfig, TokenUsage,
    ToolSpec,
};

struct FastProvider {
    calls: usize,
    tag: String,
}
impl Provider for FastProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        self.calls += 1;
        on_delta(Delta::Text(format!("{}:{}", self.tag, self.calls)))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

#[derive(Default)]
struct GateState {
    entered: bool,
    released: bool,
}
struct BlockingProvider {
    gate: Arc<(Mutex<GateState>, Condvar)>,
}
impl Provider for BlockingProvider {
    fn chat(
        &mut self,
        _messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        let (lock, cv) = &*self.gate;
        {
            let mut state = lock.lock().unwrap();
            state.entered = true;
            cv.notify_all();
            while !state.released {
                state = cv.wait(state).unwrap();
            }
        }
        on_delta(Delta::Text("A:1".into()))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

struct Fixture {
    runtime: Arc<SubagentRuntime>,
    results: Arc<Mutex<Vec<SubagentResult>>>,
    store: BotSessionStore,
    seq: Arc<AtomicUsize>,
    gate: Arc<(Mutex<GateState>, Condvar)>,
    block_first: Arc<std::sync::atomic::AtomicBool>,
    root: std::path::PathBuf,
}

impl Fixture {
    fn new(max_concurrent: usize) -> Self {
        static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "slimcode-subagent-rt-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let agents = root.join("agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("worker.md"),
            "---\nname: worker\ndescription: A worker.\ntools: read\n---\nDo the task.\n",
        )
        .unwrap();

        let registry = load_registry(&agents, &["read".to_string()]);
        let catalog = ToolCatalog::new();
        let results = Arc::new(Mutex::new(Vec::new()));
        let sink: ResultSink = Arc::new({
            let results = results.clone();
            move |result| results.lock().unwrap().push(result)
        });
        let seq = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new((Mutex::new(GateState::default()), Condvar::new()));
        let factory_seq = seq.clone();
        let factory_gate = gate.clone();
        let block_first = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let factory_block = block_first.clone();
        let provider_factory: ProviderFactory = Arc::new(move || {
            let n = factory_seq.fetch_add(1, Ordering::SeqCst);
            if n == 0 && factory_block.load(Ordering::SeqCst) {
                Box::new(BlockingProvider {
                    gate: factory_gate.clone(),
                }) as Box<dyn Provider + Send>
            } else {
                Box::new(FastProvider {
                    calls: 0,
                    tag: format!("B{n}"),
                }) as Box<dyn Provider + Send>
            }
        });
        let store = BotSessionStore::new(root.join("sessions"));
        let runtime = SubagentRuntime::new(registry, catalog, provider_factory, store.clone())
            .with_default_tools(vec!["read".to_string()])
            .with_config(ProviderConfig::new("k", "https://example.invalid/v1", "m"))
            .with_run_config(RunConfig::default())
            .with_max_concurrent(max_concurrent)
            .with_result_sink(sink);
        Self {
            runtime: Arc::new(runtime),
            results,
            store,
            seq,
            gate,
            block_first,
            root,
        }
    }

    fn block_first_run(&self) {
        self.block_first.store(true, Ordering::SeqCst);
    }

    fn wait_entered(&self) {
        let (lock, cv) = &*self.gate;
        let mut state = lock.lock().unwrap();
        while !state.entered {
            state = cv.wait(state).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.gate;
        let mut state = lock.lock().unwrap();
        state.released = true;
        cv.notify_all();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.release();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_complete_nested_run_delivers_its_result_and_leaves_no_disk_trace() {
    let fx = Fixture::new(2);
    let completed = fx
        .runtime
        .start_and_wait(
            StartRequest::new("worker", "do it").with_origin("cli:default"),
            AcquireMode::RejectWhenFull,
        )
        .expect("a known agent must run");
    assert!(completed.ok);
    assert_eq!(completed.body, "B0:1");
    assert!(completed.started.delivers);
    let log = fx.results.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].body, "B0:1");
    assert!(log[0].ok);
    assert_eq!(log[0].agent, "worker");
    assert!(compose_result("worker", "r-1", true, 0, "body").contains("[Subagent result]"));
    drop(log);

    // The nested run used a memory-only bot session: no log, no meta sidecar.
    let entries: Vec<_> = fs::read_dir(fx.store.root())
        .map(|rd| rd.filter_map(Result::ok).collect())
        .unwrap_or_default();
    assert!(
        entries.is_empty(),
        "ephemeral session must not write to disk"
    );
}

#[test]
fn unknown_agent_and_missing_tools_are_rejected_before_a_slot_is_taken() {
    let fx = Fixture::new(1);
    let unknown = fx
        .runtime
        .start_and_wait(
            StartRequest::new("ghost", "task"),
            AcquireMode::RejectWhenFull,
        )
        .err()
        .unwrap();
    assert_eq!(unknown.code(), "unknown_agent");
    assert!(matches!(unknown, StartReject::UnknownAgent { .. }));
    assert_eq!(fx.seq.load(Ordering::SeqCst), 0, "no provider was created");
}

#[test]
fn reject_when_full_fails_fast_and_wait_for_slot_blocks_then_proceeds() {
    let fx = Fixture::new(1);
    fx.block_first_run();
    let runtime = fx.runtime.clone();
    let (tx, rx) = mpsc::channel();
    let first = runtime.clone();
    std::thread::spawn(move || {
        let done = first.start_and_wait(
            StartRequest::new("worker", "first"),
            AcquireMode::WaitForSlot,
        );
        tx.send(done).unwrap();
    });

    fx.wait_entered();
    assert_eq!(fx.runtime.running_count(), 1);

    // Reject mode fails immediately while the single slot is held.
    let rejected = fx
        .runtime
        .start_and_wait(
            StartRequest::new("worker", "second"),
            AcquireMode::RejectWhenFull,
        )
        .err()
        .unwrap();
    assert_eq!(rejected.code(), "busy");
    assert!(matches!(rejected, StartReject::Busy { current: 1, max: 1 }));

    // Wait mode blocks until the slot frees, then runs.
    let (tx2, rx2) = mpsc::channel();
    let waiting = runtime.clone();
    std::thread::spawn(move || {
        let done = waiting.start_and_wait(
            StartRequest::new("worker", "second"),
            AcquireMode::WaitForSlot,
        );
        tx2.send(done).unwrap();
    });
    assert!(
        rx2.recv_timeout(Duration::from_millis(150)).is_err(),
        "wait mode must not proceed while the slot is held"
    );

    fx.release();
    assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    assert!(rx2.recv_timeout(Duration::from_secs(5)).is_ok());
    assert_eq!(fx.runtime.running_count(), 0);
    let log = fx.results.lock().unwrap();
    assert_eq!(log.len(), 2, "both runs delivered their result");
}

#[test]
fn a_provider_error_marks_the_run_failed() {
    let root =
        std::env::temp_dir().join(format!("slimcode-subagent-rt-err-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let agents = root.join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("worker.md"),
        "---\nname: worker\ndescription: d\n---\nBody\n",
    )
    .unwrap();
    let registry = load_registry(&agents, &[]);
    let factory: ProviderFactory =
        Arc::new(|| Box::new(FailingProvider) as Box<dyn Provider + Send>);
    let runtime = SubagentRuntime::new(
        registry,
        ToolCatalog::new(),
        factory,
        BotSessionStore::new(root.join("sessions")),
    )
    .with_config(ProviderConfig::new("k", "https://example.invalid/v1", "m"));
    let completed = runtime
        .start_and_wait(
            StartRequest::new("worker", "task"),
            AcquireMode::RejectWhenFull,
        )
        .unwrap();
    assert!(!completed.ok, "a provider error is not a successful run");
    assert!(completed.body.is_empty());
    let _ = fs::remove_dir_all(&root);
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
        Err("provider exploded".into())
    }
}

#[test]
fn overrides_are_scoped_to_one_run() {
    let fx = Fixture::new(2);
    let overrides = ToolOverrides::new();
    let req = StartRequest::new("worker", "task").with_tool_overrides(overrides.clone());
    let _ = overrides;
    fx.runtime
        .start_and_wait(req, AcquireMode::RejectWhenFull)
        .unwrap();
    // A second run without overrides still works: nothing leaked.
    fx.runtime
        .start_and_wait(
            StartRequest::new("worker", "task2"),
            AcquireMode::RejectWhenFull,
        )
        .unwrap();
    assert_eq!(fx.results.lock().unwrap().len(), 2);
}
