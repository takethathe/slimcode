//! ToolCatalog behavior (ticket 10): the catalog separates which tools exist
//! from which tools a run mounts, and a per-run override wins over the catalog
//! (and may name a tool the catalog does not know).

use std::sync::Arc;

use slimcode_app::Tool;
use slimcode_app::agent_definition::FORBIDDEN_AGENT_TOOLS;
use slimcode_app::tool_catalog::{ToolCatalog, ToolOverrides};

fn tool(name: &str, reply: &str) -> Tool {
    let reply = reply.to_string();
    Tool::new(name, "probe", serde_json::json!({}), move |_| {
        Ok(reply.clone())
    })
}

fn factory(name: &str, reply: &str) -> Arc<dyn Fn() -> Option<Tool> + Send + Sync> {
    let name = name.to_string();
    let reply = reply.to_string();
    Arc::new(move || Some(tool(&name, &reply)))
}

fn outcome_text(t: &Tool) -> String {
    let call = slimcode_app::ToolCall {
        id: "c".into(),
        name: t.spec.name.clone(),
        arguments: "{}".into(),
    };
    (t.run)(&[], &call, serde_json::json!({})).text
}

#[test]
fn builds_only_the_requested_tools_and_reports_membership() {
    let mut catalog = ToolCatalog::new();
    catalog.register("alpha", factory("alpha", "A"));
    catalog.register("beta", factory("beta", "B"));
    assert!(catalog.contains("alpha"));
    assert!(!catalog.contains("gamma"));
    assert_eq!(
        catalog.names(),
        vec!["alpha".to_string(), "beta".to_string()]
    );

    let built = catalog.build(&["beta".to_string()]);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].spec.name, "beta");
    assert_eq!(outcome_text(&built[0]), "B");
}

#[test]
fn per_run_overrides_win_and_can_name_a_catalog_absent_tool() {
    let mut catalog = ToolCatalog::new();
    catalog.register("alpha", factory("alpha", "catalog"));
    let mut overrides = ToolOverrides::new();
    overrides.insert("alpha", factory("alpha", "override"));
    overrides.insert("ephemeral", factory("ephemeral", "one-run"));
    assert!(!overrides.is_empty());
    assert!(overrides.get("alpha").is_some());

    let built =
        catalog.build_with_overrides(&["alpha".to_string(), "ephemeral".to_string()], &overrides);
    assert_eq!(built.len(), 2);
    assert_eq!(outcome_text(&built[0]), "override");
    assert_eq!(outcome_text(&built[1]), "one-run");
    assert!(!catalog.contains("ephemeral"), "override is per-run only");
}

#[test]
fn unknown_names_are_skipped_without_panicking() {
    let catalog = ToolCatalog::new();
    let built = catalog.build(&["missing".to_string()]);
    assert!(built.is_empty());
}

#[test]
fn reserved_tool_names_are_never_declared_by_agents() {
    assert!(FORBIDDEN_AGENT_TOOLS.contains(&"subagent"));
    assert!(FORBIDDEN_AGENT_TOOLS.contains(&"cron"));
}
