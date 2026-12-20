//! Ticket 02: the SDK is the single frontend-facing surface for the session
//! catalog, skills, config and the two leaked turn-end/trace types. These
//! tests drive only `slimcode_sdk` public names — no frontend reaches into
//! `app` / `commands` for these services (ADR-0039 D4).

use crate::common::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slimcode_sdk::config::{self, ApiKeySource};
use slimcode_sdk::skills::{self, CompletionScope, SkillScope};
use slimcode_sdk::{
    AgentEvent, AgentMessage, AgentSessionOptions, Delta, DisplayItem, Message, Role,
    SessionCatalog, SpanRecorder, TokenUsage, ToolCall, TurnEndComponent,
    commands::{COMMANDS, CommandKind, find, suggest},
    compaction::{
        estimate_message_tokens, estimate_total_tokens, estimated_context_window, should_compact,
    },
    compaction_turn_end, create_agent_session,
    history::{HISTORY_DISPLAY, HISTORY_LIMIT, HistoryStore, render_history, resolve_replay_index},
    noop_turn_end,
    render::{map_event, usage_summary},
    todo::{TodoStatus, project},
};

/// Save and restore the four config env vars a test sets. `home_guard` holds
/// the process-wide ENV_LOCK for the test's lifetime, so these mutations are
/// serialized with every other env-touching SDK test.
struct ConfigEnv {
    old: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ConfigEnv {
    fn set(vars: &[(&'static str, &str)]) -> Self {
        let mut old = Vec::new();
        for (name, value) in vars {
            old.push((*name, std::env::var_os(name)));
            unsafe { std::env::set_var(name, value) };
        }
        Self { old }
    }
}

impl Drop for ConfigEnv {
    fn drop(&mut self) {
        for (name, old) in &self.old {
            match old {
                Some(v) => unsafe { std::env::set_var(name, v) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

fn source_skill(dir: &Path) -> PathBuf {
    let source = dir.join("demo-source");
    fs::create_dir_all(&source).expect("skill source dir");
    fs::write(
        source.join("SKILL.md"),
        "---\nname: demo\ndescription: a demo skill for tests\n---\nDo the demo thing.\n",
    )
    .expect("write SKILL.md");
    source
}

// --- session catalog ------------------------------------------------------

#[test]
fn catalog_lists_snapshots_resumes_and_deletes_sessions() {
    let (_guard, home, cwd) = test_env("catalog");
    let catalog = SessionCatalog::new(&home, &cwd);

    let session = make_session(
        &cwd,
        Box::new(FakeProvider::new(vec![vec![
            text("catalog reply"),
            done_stop(),
        ]])),
        Vec::new(),
    );
    session.prompt("catalog prompt").expect("prompt");
    let id = session.session_id().to_string();
    let messages = session.messages();
    let title = session.title();
    assert!(title.is_some(), "the first prompt infers a title");

    // list / title / snapshot are all read through the SDK catalog.
    let rows = catalog.list().expect("list sessions");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].title, title);
    assert_eq!(catalog.title(&id).expect("title"), title);
    assert_eq!(catalog.snapshot(&id).expect("snapshot").messages, messages);

    // resume builds a real AgentSession from the catalog's home/cwd and an
    // explicit id, replaying the persisted history.
    let resumed = catalog
        .resume(
            AgentSessionOptions::new(None)
                .with_api_key("sk-test")
                .with_base_url("https://example.invalid/v1")
                .with_model("test-model")
                .with_provider(Box::new(FakeProvider::new(vec![vec![
                    text("more"),
                    done_stop(),
                ]]))),
            &id,
        )
        .expect("resume");
    assert_eq!(resumed.session_id(), id);
    assert_eq!(resumed.messages(), messages);
    resumed.prompt("another").expect("resumed prompt");
    assert_eq!(catalog.snapshot(&id).expect("snapshot").messages.len(), 4);

    // delete removes the log; listing and snapshotting then see it gone, and
    // a second delete is a no-op rather than an error.
    resumed.dispose();
    catalog.delete(&id).expect("delete");
    assert!(catalog.list().expect("list after delete").is_empty());
    assert!(catalog.snapshot(&id).is_err());
    catalog.delete(&id).expect("delete is idempotent");
}

// --- skills ---------------------------------------------------------------

#[test]
fn skills_surface_installs_preprocesses_and_completes() {
    let (_guard, home, cwd) = test_env("skills-sdk");
    let source = source_skill(&home);
    let store = skills::SkillStore::new(&home, &cwd);
    store
        .install(&source, SkillScope::User)
        .expect("install skill");

    let installed = store.list().expect("list skills");
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "demo");

    let prepared = skills::prepare_user_prompt("/skill:demo do it", &installed, &[]);
    match prepared {
        skills::PreparedPrompt::Skill {
            name,
            model_text,
            display,
        } => {
            assert_eq!(name, "demo");
            assert!(model_text.contains("<skill "), "{model_text}");
            assert!(model_text.contains("do it"), "{model_text}");
            assert!(!display.is_empty());
        }
        other => panic!("expected a skill trigger, got {other:?}"),
    }

    // Completion candidates include commands and the installed skill. The GUI
    // scope drops commands without a GUI backing (ADR-0026 D2).
    let all = skills::complete("/install", &installed);
    assert!(
        all.iter().any(|item| item.value == "/install-skill"),
        "{all:?}"
    );
    let skill_hits = skills::complete_in(CompletionScope::All, "/skill:de", &installed);
    assert!(skill_hits.iter().any(|item| item.value == "/skill:demo"));
    let gui = skills::complete_in(CompletionScope::Gui, "/install", &installed);
    assert!(
        gui.iter().all(|item| item.value != "/install-skill"),
        "{gui:?}"
    );
}

// --- config ---------------------------------------------------------------

#[test]
fn config_resolves_four_layers_and_host_overrides() {
    let (_guard, home, _cwd) = test_env("config-sdk");
    let _env = ConfigEnv::set(&[
        (config::ENV_API_KEY, "sk-env"),
        (config::ENV_BASE_URL, "https://env.example.com/v1"),
        (config::ENV_MODEL, "env-model"),
        (config::ENV_CACHE, "false"),
    ]);
    fs::write(
        home.join("config.toml"),
        "[ai]\napi_key = \"sk-file\"\nbase_url = \"https://file.example.com/v1\"\nmodel = \"file-model\"\ncache = true\n",
    )
    .expect("write config.toml");

    // env beats file; the API key source reports where the secret came from.
    let resolved = config::load_app_config(config::Overrides::default()).expect("load config");
    assert_eq!(resolved.provider.api_key, "sk-env");
    assert_eq!(resolved.provider.base_url, "https://env.example.com/v1");
    assert_eq!(resolved.provider.model, "env-model");
    assert!(!resolved.provider.cache);
    assert_eq!(resolved.api_key_source, ApiKeySource::Env);

    // host overrides beat env on every field, including the cache flag.
    let overridden = config::load_app_config(config::Overrides {
        api_key: Some("sk-override".to_string()),
        base_url: Some("https://override.example.com/v1".to_string()),
        model: Some("override-model".to_string()),
        cache: Some(true),
    })
    .expect("load config with overrides");
    assert_eq!(overridden.provider.api_key, "sk-override");
    assert_eq!(
        overridden.provider.base_url,
        "https://override.example.com/v1"
    );
    assert_eq!(overridden.provider.model, "override-model");
    assert!(overridden.provider.cache);
    assert_eq!(overridden.api_key_source, ApiKeySource::Cli);
}

// --- leaked seam types ----------------------------------------------------

#[test]
fn turn_end_and_span_recorder_are_nameable_from_the_sdk() {
    // A host depending on `slimcode-sdk` alone can name both turn-end helpers
    // and the trace handle, and install a turn-end component on an options
    // value without a second app dependency.
    let _: &TurnEndComponent = &compaction_turn_end;
    let _: &TurnEndComponent = &noop_turn_end;
    let _: Option<SpanRecorder> = None;

    let (_guard, _home, cwd) = test_env("turn-end-sdk");
    let options = AgentSessionOptions::new(Some(cwd))
        .with_api_key("sk-test")
        .with_base_url("https://example.invalid/v1")
        .with_model("test-model")
        .with_provider(Box::new(FakeProvider::new(vec![vec![
            text("no compaction"),
            done_stop(),
        ]])))
        .with_tools(Vec::new())
        .with_turn_end(Arc::new(noop_turn_end));
    let session = create_agent_session(options).expect("create");
    session.prompt("hello").expect("prompt");
    assert_eq!(session.messages().len(), 2);
}

fn todo_call(id: &str, arguments: &str) -> AgentMessage {
    let mut message = Message::text(Role::Assistant, "");
    message.tool_calls.push(ToolCall {
        id: id.to_string(),
        name: "todo".to_string(),
        arguments: arguments.to_string(),
    });
    AgentMessage::llm(message)
}

#[test]
fn todo_projection_is_derived_from_sdk_message_history() {
    let history = vec![
        todo_call("c1", r#"{"action":"add","title":"write tests"}"#),
        todo_call("c2", r#"{"action":"add","title":"run gates"}"#),
        todo_call("c3", r#"{"action":"update","id":2,"status":"completed"}"#),
    ];

    let projection = project(&history);
    assert_eq!(projection.total, 2);
    assert_eq!(projection.done, 1);
    assert_eq!(projection.rows.len(), 2);
    assert_eq!(projection.rows[0].id, 1);
    assert_eq!(projection.rows[0].mark, "- [ ]");
    assert_eq!(projection.rows[0].status, TodoStatus::Pending);
    assert_eq!(projection.rows[1].title, "run gates");
    assert_eq!(projection.rows[1].mark, "- [x]");
    assert_eq!(projection.rows[1].status, TodoStatus::Completed);

    // A history with no Todo calls replays to an empty projection, never the
    // previous panel state.
    let empty = project(&[AgentMessage::text(Role::User, "hello")]);
    assert_eq!(empty.total, 0);
    assert_eq!(empty.done, 0);
    assert!(empty.rows.is_empty());
}

#[test]
fn context_estimation_and_threshold_are_reachable_from_the_sdk() {
    let history = vec![
        AgentMessage::text(Role::User, "abcd"),
        AgentMessage::text(Role::Assistant, "abcdefgh"),
    ];
    let window = estimated_context_window();
    assert_eq!(window, 200_000);
    assert_eq!(estimate_message_tokens(&history[0]), 1);
    assert_eq!(estimate_total_tokens(&history), 3);
    assert!(!should_compact(&history));

    // The same helper drives the footer / HUD and the auto-compaction gate:
    // the 16k-headroom boundary is inclusive.
    let at_boundary = AgentMessage::text(Role::User, "x".repeat((window - 16_000) * 4));
    assert_eq!(
        estimate_total_tokens(std::slice::from_ref(&at_boundary)),
        window - 16_000
    );
    assert!(should_compact(std::slice::from_ref(&at_boundary)));
}

#[test]
fn display_mapping_and_usage_summary_are_reachable_from_the_sdk() {
    assert_eq!(
        map_event(&AgentEvent::Turn { turn: 2 }),
        Some(DisplayItem::Turn { turn: 2 })
    );
    assert_eq!(
        map_event(&AgentEvent::Stream(Delta::Text(" hi ".to_string()))),
        Some(DisplayItem::Text(" hi ".to_string()))
    );
    assert!(
        map_event(&AgentEvent::Message {
            message: AgentMessage::text(Role::User, "hello"),
            usage: None,
        })
        .is_none(),
        "message events are storage seams, never display units"
    );

    let usage = TokenUsage {
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
        ..Default::default()
    };
    assert_eq!(
        usage_summary(&usage),
        "tokens: 10 prompt (0 cached, 0%) + 5 completion = 15 total"
    );
}

#[test]
fn command_registry_exposes_aliases_usage_prediction_and_gui_flag() {
    let install = find("/install-skill").expect("registry has /install-skill");
    assert_eq!(
        install.usage, "/install-skill <path> --user|--project",
        "the usage string carries the argument placeholder"
    );
    assert!(!install.gui_applicable);
    assert!(find("/session").unwrap().gui_applicable);

    let quit = find("/quit").expect("aliases resolve");
    assert_eq!(quit.name, "/exit");
    assert_eq!(quit.aliases, &["/quit"]);

    let predicted: Vec<&str> = suggest("/hist").iter().map(|c| c.name).collect();
    assert_eq!(predicted, vec!["/history"]);
    let numbered = suggest("/!3");
    assert_eq!(numbered.len(), 1);
    assert_eq!(numbered[0].kind, CommandKind::Numbered);
    assert!(suggest("not-a-command").is_empty());
    assert!(COMMANDS.iter().any(|c| c.name == "/help"));
}

#[test]
fn input_history_store_roundtrips_through_the_sdk() {
    let (home, _cwd) = super::common::scratch("frontend-history");
    let root = home.parent().expect("scratch root").to_path_buf();
    let store = HistoryStore::new(home.join("history.json"));

    assert!(store.load().unwrap().is_empty());
    store.append("first").unwrap();
    store.append("second\nline").unwrap();
    let entries = store.load().unwrap();
    assert_eq!(entries, vec!["first", "second\nline"]);
    assert_eq!(resolve_replay_index(&entries, 1), Some("second\nline"));
    assert_eq!(resolve_replay_index(&entries, 3), None);
    assert_eq!(
        render_history(&entries, HISTORY_DISPLAY),
        vec!["2: first", "1: second…"]
    );
    assert_eq!(HISTORY_LIMIT, 500);

    let _ = std::fs::remove_dir_all(root);
}
