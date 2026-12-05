//! Provider-boundary tests for the host-owned exact system prompt seam.
//!
//! The injected recording provider sees the same message list the real
//! provider sees, so these tests assert wire shape instead of builder calls.

use std::fs;
use std::sync::{Arc, Mutex};

use slimcode_app::context::{ContextBuilder, Environment};
use slimcode_app::context_files::load_context_files;
use slimcode_app::skills::SkillStore;
use slimcode_app::{Message, Role};
use slimcode_sdk::{AgentSessionOptions, create_agent_session};

use crate::common::{FakeProvider, done_stop, scratch, text};

fn fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let (home, cwd) = scratch(tag);
    fs::write(home.join("AGENTS.md"), "GLOBAL_AGENTS_MARKER\n").expect("global context file");
    fs::write(cwd.join("AGENTS.md"), "PROJECT_AGENTS_MARKER\n").expect("project context file");
    let skill = home.join("skills").join("probe").join("SKILL.md");
    fs::create_dir_all(skill.parent().expect("skill dir")).expect("skill dir");
    fs::write(
        skill,
        "---\nname: probe\ndescription: probe skill\n---\nbody\n",
    )
    .expect("skill file");
    (home, cwd)
}

fn run_turn(
    home: &std::path::Path,
    cwd: &std::path::Path,
    configure: impl FnOnce(AgentSessionOptions) -> AgentSessionOptions,
) -> Vec<Message> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider =
        FakeProvider::new(vec![vec![text("ok"), done_stop()]]).records_into(Arc::clone(&seen));
    let options = configure(
        AgentSessionOptions::new(Some(cwd.to_path_buf()))
            .with_home(home.to_path_buf())
            .with_persist(false)
            .with_api_key("sk-test")
            .with_base_url("https://example.invalid/v1")
            .with_model("test-model")
            .with_provider(Box::new(provider))
            .with_tools(vec![]),
    );
    let session = create_agent_session(options).expect("create_agent_session");
    session.prompt("turn").expect("prompt");
    let calls = seen.lock().expect("recording lock");
    assert_eq!(calls.len(), 1, "one provider call per turn");
    calls[0].clone()
}

fn expected_default_system(home: &std::path::Path, cwd: &std::path::Path) -> String {
    ContextBuilder::new()
        .with_environment(Environment {
            os: std::env::consts::OS.to_string(),
            global_home: home.to_path_buf(),
            project_home: cwd.to_path_buf(),
        })
        .with_context_files(&load_context_files(home, cwd))
        .with_skills(&SkillStore::new(home, cwd).list().expect("skills"))
        .with_user_prompt("turn")
        .build()
        .expect("context")
        .system
        .text_content()
}

#[test]
fn default_session_keeps_environment_context_files_and_skills_byte_for_byte() {
    let (home, cwd) = fixture("default-system");
    let messages = run_turn(&home, &cwd, |options| options);

    assert_eq!(messages[0].role, Role::System);
    assert_eq!(
        messages[0].text_content(),
        expected_default_system(&home, &cwd),
        "the default system prompt must stay byte-for-byte unchanged"
    );
    assert!(messages[0].text_content().contains("## Environment"));
    assert!(messages[0].text_content().contains("PROJECT_AGENTS_MARKER"));
    assert!(messages[0].text_content().contains("## Skills"));
}

#[test]
fn exact_session_sends_only_the_host_system_prompt() {
    let (home, cwd) = fixture("exact-system");
    let host_prompt = "You are the owner's PA. Answer from memory only.";
    let messages = run_turn(&home, &cwd, |options| {
        options
            .with_system_prompt(host_prompt)
            .with_system_exact(true)
    });

    assert_eq!(messages[0].role, Role::System, "system message comes first");
    assert_eq!(messages[0].text_content(), host_prompt);
    for section in ["## Environment", "## Project context", "## Skills"] {
        assert!(
            !messages[0].text_content().contains(section),
            "exact mode dropped {section}"
        );
    }
    assert!(!messages[0].text_content().contains("GLOBAL_AGENTS_MARKER"));
    assert_eq!(messages.last().expect("user prompt").text_content(), "turn");
}

#[test]
fn non_exact_session_keeps_sections_with_a_custom_base_prompt() {
    let (home, cwd) = fixture("custom-base");
    let host_prompt = "You are the owner's PA.";
    let messages = run_turn(&home, &cwd, |options| {
        options.with_system_prompt(host_prompt)
    });

    assert_eq!(messages[0].role, Role::System);
    assert!(messages[0].text_content().starts_with(host_prompt));
    for section in ["## Environment", "## Project context", "## Skills"] {
        assert!(
            messages[0].text_content().contains(section),
            "default mode keeps {section}"
        );
    }
}

#[test]
fn exact_session_preserves_empty_long_and_cjk_prompts_verbatim() {
    let (home, cwd) = fixture("exact-edges");
    let long_prompt = "long prefix ".repeat(8_000);
    for host_prompt in ["", &long_prompt, "你是一位长期记忆管家。请只依据档案回答。"]
    {
        let messages = run_turn(&home, &cwd, |options| {
            options
                .with_system_prompt(host_prompt)
                .with_system_exact(true)
        });
        assert_eq!(messages[0].role, Role::System);
        assert_eq!(messages[0].text_content(), host_prompt);
    }
}
