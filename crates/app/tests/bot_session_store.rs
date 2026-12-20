//! Bot session store behaviour through `slimcode_app::bot_session`'s public
//! API (ADR-0038 D4): slimbot-compatible JSONL replay, meta, append-only
//! writes and memory-only ephemeral sessions.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use slimcode_app::bot_session::{
    BotMessage, BotSession, BotSessionMeta, BotSessionStore, DEFAULT_CHAR_PER_TOKEN_RATIO,
};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

fn temp_root(label: &str) -> PathBuf {
    let n = NEXT_ROOT.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "slimcode-bot-session-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
}

#[test]
fn legacy_slimbot_files_replay_messages_and_meta() {
    let root = temp_root("legacy");
    let id = BotSessionStore::session_id("cli", "123").unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        BotSessionStore::new(&root).session_path(&id).unwrap(),
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-12-20T10:00:00+08:00\",\"content\":\"skipped by cursor\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-12-20T10:00:01+08:00\",\"content\":\"thinking\",\"tool_calls\":[{\"id\":\"c1\",\"name\":\"read\",\"args\":{\"path\":\"a.txt\"}}],\"reasoning_content\":\"why\"}\n",
            "{\"role\":\"tool\",\"timestamp\":\"2026-12-20T10:00:02+08:00\",\"content\":\"file body\",\"tool_call_id\":\"c1\",\"name\":\"read\"}\n",
            "{\"role\":\"user\",\"timestamp\":\"2026-12-20T10:00:03+08:00\",\"content\":[{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image\",\"mime_type\":\"image/png\",\"base64_data\":\"AAAA\"}],\"approval_id\":\"a1\"}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        root.join(format!("{id}.meta.json")),
        r#"{"consolidated_lines":1,"total_persisted":4,"char_per_token_ratio":2.5,"last_summary":"earlier summary"}"#,
    )
    .unwrap();

    let session = BotSessionStore::new(&root).load(&id).unwrap();
    assert_eq!(session.messages().len(), 3);
    assert_eq!(session.messages()[0].role(), "assistant");
    assert_eq!(session.messages()[0].text_content(), "thinking");
    assert_eq!(session.messages()[0].tool_calls()[0].id, "c1");
    assert_eq!(session.messages()[0].tool_calls()[0].name, "read");
    assert_eq!(session.messages()[1].role(), "tool");
    assert_eq!(session.messages()[1].text_content(), "file body");
    assert_eq!(session.messages()[2].text_content(), "look");
    let value = serde_json::to_value(&session.messages()[2]).unwrap();
    assert_eq!(value["content"][1]["type"], "image");
    assert_eq!(value["content"][1]["mime_type"], "image/png");
    assert_eq!(value["approval_id"], "a1");

    let meta = session.meta();
    assert_eq!(meta.consolidated_lines, 1);
    assert_eq!(meta.total_persisted, 4);
    assert!((meta.char_per_token_ratio - 2.5).abs() < f64::EPSILON);
    assert_eq!(meta.last_summary.as_deref(), Some("earlier summary"));

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn legacy_meta_without_new_fields_uses_defaults() {
    let root = temp_root("defaults");
    let store = BotSessionStore::new(&root);
    let id = BotSessionStore::session_id("webui", "chat-9").unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        store.session_path(&id).unwrap(),
        "{\"role\":\"user\",\"timestamp\":\"\",\"content\":\"one\"}\n{\"role\":\"assistant\",\"timestamp\":\"\",\"content\":\"two\"}\n",
    )
    .unwrap();
    std::fs::write(
        root.join(format!("{id}.meta.json")),
        r#"{"consolidated_lines":0}"#,
    )
    .unwrap();

    let session = store.load(&id).unwrap();
    assert_eq!(session.messages().len(), 2);
    let meta = session.meta();
    assert_eq!(meta.total_persisted, 2);
    assert!((meta.char_per_token_ratio - DEFAULT_CHAR_PER_TOKEN_RATIO).abs() < f64::EPSILON);
    assert_eq!(meta.last_summary, None);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn append_writes_one_line_per_message_without_rewriting() {
    let root = temp_root("append");
    let store = BotSessionStore::new(&root);
    let id = BotSessionStore::session_id("cli", "abc").unwrap();
    let mut session = BotSession::new(&id);
    store
        .append(&mut session, BotMessage::user("first"))
        .unwrap();
    let after_first = std::fs::read(store.session_path(&id).unwrap()).unwrap();

    store
        .append(
            &mut session,
            BotMessage::assistant(Some("second".into()), None),
        )
        .unwrap();
    let bytes = std::fs::read(store.session_path(&id).unwrap()).unwrap();
    assert!(bytes.starts_with(&after_first));
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert_eq!(session.meta().total_persisted, 2);

    let loaded = store.load(&id).unwrap();
    assert_eq!(loaded.messages().len(), 2);
    assert_eq!(loaded.messages()[0].text_content(), "first");
    assert_eq!(loaded.messages()[1].text_content(), "second");

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn meta_updates_round_trip_through_the_store() {
    let root = temp_root("meta");
    let store = BotSessionStore::new(&root);
    let id = BotSessionStore::session_id("feishu", "chat-7").unwrap();
    let mut session = BotSession::new(&id);
    session.set_consolidation_cursor(3);
    session.set_last_summary("(nothing)");
    assert_eq!(session.meta().last_summary, None);
    session.set_last_summary("real summary");
    session.set_char_per_token_ratio(4.25);
    store.save_meta(&session).unwrap();

    let loaded_meta = store.load_meta(&id).unwrap().unwrap();
    assert_eq!(loaded_meta, *session.meta());
    assert_eq!(store.load(&id).unwrap().meta().consolidated_lines, 3);

    session.push_message(BotMessage::user("abcd"));
    session.push_message(BotMessage::assistant(Some("efgh".into()), None));
    session.update_token_ratio(4);
    assert!((session.meta().char_per_token_ratio - 2.0).abs() < f64::EPSILON);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ephemeral_session_never_touches_disk_and_is_dropped_on_finish() {
    let root = temp_root("ephemeral");
    let store = BotSessionStore::new(&root);
    let mut session = BotSession::ephemeral("subagent:run-1");
    store
        .append(&mut session, BotMessage::user("secret"))
        .unwrap();
    session.set_last_summary("must not be persisted");
    store.save_meta(&session).unwrap();
    assert!(!root.exists());
    assert!(store.load("subagent:run-1").unwrap().messages().is_empty());
    assert_eq!(session.messages().len(), 1);

    session.finish();
    assert!(session.messages().is_empty());
    assert_eq!(session.meta(), &BotSessionMeta::default());
}

#[test]
fn invalid_session_ids_are_rejected() {
    let store = BotSessionStore::new(temp_root("invalid"));
    assert!(BotSessionStore::session_id("cli", "bad/id").is_err());
    assert!(store.session_path("../escape").is_err());
    assert!(store.session_path("").is_err());
}
