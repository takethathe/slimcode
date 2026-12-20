//! Agent definition loading and validation (ticket 10): `agents/*.md`
//! frontmatter is parsed into a registry, unknown or reserved tools are
//! rejected, and the registry renders an `# Available Agents` section for
//! context injection.

use std::fs;

use slimcode_app::agent_definition::{
    AgentDefError, FORBIDDEN_AGENT_TOOLS, default_tool_set, load_registry, parse_agent,
    validate_tools,
};

fn known() -> Vec<String> {
    vec![
        "read".into(),
        "write".into(),
        "bash".into(),
        "memory_search".into(),
        "message".into(),
    ]
}

fn write_agent(dir: &std::path::Path, file: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(file), body).unwrap();
}

#[test]
fn loads_a_valid_definition_from_an_agent_markdown_file() {
    let tmp = std::env::temp_dir().join(format!("slimcode-agent-def-{}-ok", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    write_agent(
        &tmp,
        "news.md",
        "---\nname: news\ndescription: Fetch and summarize news.\ntools: read, memory_search\ndeliver: false\nthinking: false\ntimeout_secs: 120\n---\n\nYou are a news agent.\n",
    );
    let registry = load_registry(&tmp, &known());
    let def = registry.get("news").expect("a valid agent must load");
    assert_eq!(def.name, "news");
    assert_eq!(def.description, "Fetch and summarize news.");
    assert_eq!(
        def.tools,
        vec!["read".to_string(), "memory_search".to_string()]
    );
    assert!(!def.deliver);
    assert_eq!(def.thinking, Some(false));
    assert_eq!(def.timeout_secs, 120);
    assert_eq!(def.system_prompt, "You are a news agent.");
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn missing_required_frontmatter_is_rejected() {
    let no_name = "---\ndescription: d\n---\nbody\n";
    assert_eq!(
        parse_agent(no_name, "x", std::path::Path::new("x.md"))
            .err()
            .unwrap(),
        AgentDefError::MissingName
    );
    let no_desc = "---\nname: x\n---\nbody\n";
    assert_eq!(
        parse_agent(no_desc, "x", std::path::Path::new("x.md"))
            .err()
            .unwrap(),
        AgentDefError::MissingDescription
    );
}

#[test]
fn invalid_thinking_is_rejected() {
    let content = "---\nname: x\ndescription: d\nthinking: maybe\n---\nbody\n";
    assert_eq!(
        parse_agent(content, "x", std::path::Path::new("x.md"))
            .err()
            .unwrap(),
        AgentDefError::InvalidThinking("maybe".into())
    );
}

#[test]
fn unknown_and_reserved_tools_are_rejected() {
    let known = known();
    let mut def = parse_agent(
        "---\nname: x\ndescription: d\ntools: nope\n---\nbody\n",
        "x",
        std::path::Path::new("x.md"),
    )
    .unwrap();
    assert_eq!(
        validate_tools(&def, &known),
        Err(AgentDefError::UnknownTool("nope".into()))
    );
    for reserved in FORBIDDEN_AGENT_TOOLS {
        def.tools = vec![reserved.to_string()];
        assert_eq!(
            validate_tools(&def, &known),
            Err(AgentDefError::ForbiddenTool(reserved.to_string()))
        );
    }
}

#[test]
fn one_broken_file_does_not_hide_the_rest_and_rejections_are_reported() {
    let tmp = std::env::temp_dir().join(format!("slimcode-agent-def-{}-mixed", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    write_agent(
        &tmp,
        "bad.md",
        "---\nname: bad\ndescription: d\ntools: cron\n---\nbody\n",
    );
    write_agent(
        &tmp,
        "good.md",
        "---\nname: good\ndescription: d\n---\nbody\n",
    );
    let registry = load_registry(&tmp, &known());
    assert!(registry.get("good").is_some());
    assert!(registry.get("bad").is_none());
    assert_eq!(registry.rejected().len(), 1);
    assert_eq!(registry.rejected()[0].0, "bad");
    assert_eq!(
        registry.rejected()[0].1,
        AgentDefError::ForbiddenTool("cron".into())
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn prompt_section_is_absent_when_empty_and_lists_agents_when_populated() {
    let tmp =
        std::env::temp_dir().join(format!("slimcode-agent-def-{}-prompt", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let empty = load_registry(&tmp, &known());
    assert!(empty.prompt_section().is_none());

    write_agent(
        &tmp,
        "scout.md",
        "---\nname: scout\ndescription: Scouts the area.\n---\nBody\n",
    );
    let registry = load_registry(&tmp, &known());
    let section = registry.prompt_section().expect("agents present");
    assert!(section.contains("# Available Agents"));
    assert!(section.contains("- **scout** — Scouts the area."));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn default_tool_set_adds_bot_tools_and_removes_reserved() {
    let mut tools = known();
    tools.push("cron".into());
    tools.push("subagent".into());
    let defaults = default_tool_set(&tools);
    assert!(defaults.contains(&"read".to_string()));
    assert!(defaults.contains(&"message".to_string()));
    assert!(defaults.contains(&"memory_search".to_string()));
    assert!(
        !defaults
            .iter()
            .any(|t| FORBIDDEN_AGENT_TOOLS.contains(&t.as_str()))
    );
    assert!(defaults.windows(2).all(|w| w[0] <= w[1]), "sorted");
}
