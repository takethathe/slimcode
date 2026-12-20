//! Hosts can select either store through `slimcode-sdk` alone (ADR-0038 D4):
//! the project-partitioned code store and the bot store stay independent.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use slimcode_sdk::{
    AgentMessage, BotMessage, BotSession, BotSessionStore, Role, Session, SessionStore, TokenUsage,
};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

fn temp_root() -> PathBuf {
    let n = NEXT_ROOT.fetch_add(1, Ordering::SeqCst);
    let root =
        std::env::temp_dir().join(format!("slimcode-sdk-bot-store-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

#[test]
fn sdk_reexports_both_stores_and_they_do_not_interfere() {
    let root = temp_root();
    let code_store = SessionStore::new(root.join("code/sessions"), "proj", root.join("code/home"));
    let bot_store = BotSessionStore::new(root.join("bot"));

    let code_message = AgentMessage::text(Role::Assistant, "code body");
    let code_session = Session {
        id: "code-1".into(),
        created_at: "2026-12-20T00:00:00Z".into(),
        messages: vec![code_message.clone()],
        title: None,
        usage: TokenUsage::default(),
    };
    code_store.append(&code_session, &code_message).unwrap();

    let bot_id = BotSessionStore::session_id("cli", "bot-1").unwrap();
    let mut bot_session = BotSession::new(&bot_id);
    bot_store
        .append(&mut bot_session, BotMessage::user("bot body"))
        .unwrap();
    bot_store.save_meta(&bot_session).unwrap();

    assert!(code_store.session_path("code-1").unwrap().exists());
    assert!(bot_store.session_path(&bot_id).unwrap().exists());
    assert_eq!(code_store.load("code-1").unwrap().session.messages.len(), 1);
    assert_eq!(
        bot_store.load(&bot_id).unwrap().messages()[0].text_content(),
        "bot body"
    );
    assert_eq!(
        std::fs::read_dir(root.join("code/sessions/proj"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(std::fs::read_dir(root.join("bot")).unwrap().count(), 2);

    std::fs::remove_dir_all(&root).unwrap();
}
