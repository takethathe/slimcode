//! Consolidation behavior tests (ticket 08): a budget-triggered turn-end
//! component summarizes the old span into the history store, evicts it from
//! the session, records a cursor in meta, and leaves everything untouched on
//! failure. It never touches compaction state.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use slimcode_app::bot_session::{BotMessage, BotSession, BotSessionStore};
use slimcode_app::consolidation::{apply_consolidation, consolidate, should_consolidate};
use slimcode_app::governance::PressureAnchor;
use slimcode_app::memory::HistoryStore;
use slimcode_app::{
    CancelToken, Delta, FinishReason, Message, Provider, ProviderConfig, Role, TokenUsage, ToolSpec,
};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "slimcode-consolidation-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&path);
    path
}

#[derive(Clone, Default)]
struct Calls {
    count: usize,
    seen: Vec<Message>,
}

struct Summarizer {
    reply: String,
    fail: bool,
    calls: Arc<Mutex<Calls>>,
}

impl Summarizer {
    fn replying(reply: &str) -> (Self, Arc<Mutex<Calls>>) {
        let calls = Arc::new(Mutex::new(Calls::default()));
        (
            Self {
                reply: reply.to_string(),
                fail: false,
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
    fn failing() -> Self {
        Self {
            reply: String::new(),
            fail: true,
            calls: Arc::new(Mutex::new(Calls::default())),
        }
    }
}

impl Provider for Summarizer {
    fn chat(
        &mut self,
        messages: &[Message],
        _tools: &[ToolSpec],
        _config: &ProviderConfig,
        _cancel: &CancelToken,
        on_delta: &mut dyn FnMut(Delta) -> Result<(), String>,
    ) -> Result<Option<TokenUsage>, String> {
        {
            let mut calls = self.calls.lock().unwrap();
            calls.count += 1;
            calls.seen = messages.to_vec();
        }
        if self.fail {
            return Err("provider exploded".to_string());
        }
        on_delta(Delta::Text(self.reply.clone()))?;
        on_delta(Delta::Done(FinishReason::Stop))?;
        Ok(None)
    }
}

fn config() -> ProviderConfig {
    ProviderConfig::new("k", "https://example.invalid/v1", "m")
}

fn run_consolidation(
    messages: &[BotMessage],
    provider: &mut Box<dyn Provider + Send>,
    previous: Option<&str>,
    protected: usize,
) -> Result<Option<slimcode_app::consolidation::ConsolidationOutcome>, String> {
    consolidate(
        messages,
        provider,
        &config(),
        &CancelToken::new(),
        &PressureAnchor::new(2_000),
        previous,
        protected,
        false,
    )
}

/// A history well above a small window's consolidation trigger.
fn big_history(turns: usize) -> Vec<BotMessage> {
    let mut messages = Vec::new();
    for i in 0..turns {
        messages.push(BotMessage::user(format!("question {i}")));
        messages.push(BotMessage::assistant(
            Some(format!("answer {i} {}", "y".repeat(400))),
            None,
        ));
    }
    messages
}

#[test]
fn consolidation_fires_only_at_the_budget() {
    let anchor = PressureAnchor::new(2_000);
    let small = vec![
        BotMessage::user("hi"),
        BotMessage::assistant(Some("hello".into()), None),
    ];
    assert!(!should_consolidate(&small, &anchor));
    assert!(should_consolidate(&big_history(20), &anchor));
}

#[test]
fn consolidation_evicts_the_old_span_and_reports_the_summary() {
    let messages = big_history(20);
    let before = messages.len();
    let (summarizer, calls) = Summarizer::replying("## Goal\nremember this");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&messages, &mut provider, None, 0)
        .unwrap()
        .expect("the budget fired");

    assert!(outcome.evicted_lines > 0);
    assert!(outcome.messages.len() < before, "old messages were evicted");
    assert_eq!(outcome.summary, "## Goal\nremember this");
    assert_eq!(outcome.messages.len(), before - outcome.evicted_lines);
    let request = &calls.lock().unwrap().seen;
    assert_eq!(request[0].role, Role::System);
    assert!(request[1].text_content().contains("question 0"));
}

#[test]
fn consolidation_below_budget_does_not_call_the_provider() {
    let messages = vec![
        BotMessage::user("hi"),
        BotMessage::assistant(Some("hello".into()), None),
    ];
    let (summarizer, calls) = Summarizer::replying("summary");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&messages, &mut provider, None, 0).unwrap();
    assert!(outcome.is_none());
    assert_eq!(calls.lock().unwrap().count, 0);
}

#[test]
fn consolidation_failure_preserves_the_original_history() {
    let messages = big_history(20);
    let original = messages.clone();
    let mut provider: Box<dyn Provider + Send> = Box::new(Summarizer::failing());
    let result = run_consolidation(&messages, &mut provider, None, 0);
    assert!(result.is_err(), "provider failure propagates");
    assert_eq!(messages, original, "caller history is untouched");
}

#[test]
fn consolidation_protects_the_prefix_from_eviction() {
    let mut messages = vec![BotMessage::system("protected system")];
    messages.extend(big_history(20));
    let (summarizer, _calls) = Summarizer::replying("summary");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&messages, &mut provider, None, 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        outcome.messages[0].role(),
        "system",
        "pinned prefix survives"
    );
}

#[test]
fn apply_writes_cursor_summary_and_history_sink() {
    let dir = temp_dir("apply");
    let store = BotSessionStore::new(dir.join("sessions"));
    let id = BotSessionStore::session_id("cli", "default").unwrap();
    let mut session = BotSession::new(&id);
    let (summarizer, _calls) = Summarizer::replying("## Summary\nkept");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&big_history(20), &mut provider, None, 0)
        .unwrap()
        .unwrap();

    let history_path = dir.join("memory/history.jsonl");
    let cursor_path = dir.join("memory/.cursor");
    let mut history = HistoryStore::new(&history_path, &cursor_path);
    apply_consolidation(
        &mut session,
        &store,
        &mut |entry| history.append_history(entry),
        outcome,
    )
    .unwrap();

    let reloaded = store.load(&id).unwrap();
    assert!(
        reloaded.meta().consolidated_lines > 0,
        "cursor recorded in meta"
    );
    assert_eq!(
        reloaded.meta().last_summary.as_deref(),
        Some("## Summary\nkept")
    );
    let entries = history.read_unprocessed_history(0);
    assert!(
        entries.iter().any(|e| e.content.contains("## Summary")),
        "summary written to the history store"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apply_leaves_session_unchanged_when_history_write_fails() {
    let dir = temp_dir("failure");
    let store = BotSessionStore::new(dir.join("sessions"));
    let id = BotSessionStore::session_id("cli", "default").unwrap();
    let mut session = BotSession::new(&id);
    let (summarizer, _calls) = Summarizer::replying("summary");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&big_history(20), &mut provider, None, 0)
        .unwrap()
        .unwrap();
    let before_cursor = session.meta().consolidated_lines;
    let before_len = session.messages().len();

    let result = apply_consolidation(
        &mut session,
        &store,
        &mut |_entry| Err("history store offline".to_string()),
        outcome,
    );
    assert!(result.is_err());
    assert_eq!(session.meta().consolidated_lines, before_cursor);
    assert_eq!(session.messages().len(), before_len);
    assert!(session.meta().last_summary.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_protected_prefix_survives_a_reload_after_apply() {
    let dir = temp_dir("protected-reload");
    let store = BotSessionStore::new(dir.join("sessions"));
    let id = BotSessionStore::session_id("cli", "default").unwrap();
    let mut session = BotSession::new(&id);
    let mut messages = vec![BotMessage::system("protected system")];
    messages.extend(big_history(20));
    for message in &messages {
        store.append(&mut session, message.clone()).unwrap();
    }
    let (summarizer, _calls) = Summarizer::replying("## Summary\nkept");
    let mut provider: Box<dyn Provider + Send> = Box::new(summarizer);
    let outcome = run_consolidation(&messages, &mut provider, None, 1)
        .unwrap()
        .unwrap();
    let expected = outcome.messages.clone();
    assert_eq!(expected[0].role(), "system", "pinned prefix survives");

    apply_consolidation(&mut session, &store, &mut |_entry| Ok(()), outcome).unwrap();

    let reloaded = store.load(&id).unwrap();
    assert_eq!(
        reloaded.messages(),
        expected.as_slice(),
        "reload matches the in-memory survivors after a kept-prefix eviction"
    );
    assert_eq!(reloaded.meta().consolidated_lines, 0);
    assert!(reloaded.meta().last_summary.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
