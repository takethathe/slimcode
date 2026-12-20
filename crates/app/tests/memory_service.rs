//! Behaviour tests for the SDK memory service and its `memory_search` tool.
//!
//! The host supplies every document path, template and storage path through
//! [`MemoryLayout`]; no product document name lives in the service itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use slimcode_app::Tool;
use slimcode_app::memory::{
    EditOutcome, MEMORY_SEARCH_TOOL_NAME, MemoryBackend, MemoryCategory, MemoryLayout,
    MemoryService, ScoredEntry, memory_search_tool,
};
use slimcode_core::agent::{ToolCall, ToolOutcome};
use slimcode_core::session::AgentMessage;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn workspace() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimcode-memory-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A host-owned layout using names unrelated to any product document.
fn host_layout() -> MemoryLayout {
    MemoryLayout::new("state/journal.jsonl", "state/cursor", "state/versions")
        .fixed(MemoryCategory::Core, "facts.md")
        .fixed(MemoryCategory::User, "profile.md")
        .dynamic(MemoryCategory::Skill, "workflows/{name}/SKILL.md")
        .dynamic(MemoryCategory::Custom, "notes/{name}.md")
        .template(
            MemoryCategory::Core,
            "# Facts\n\nAdd what you learn here.\n",
        )
        .search_category(MemoryCategory::Core)
        .search_category(MemoryCategory::User)
}

/// The slimbot-compatible layout the host passes for an existing workspace.
fn slimbot_layout() -> MemoryLayout {
    MemoryLayout::new(
        "memory/history.jsonl",
        "memory/.dream_cursor",
        "memory/.snapshots",
    )
    .fixed(MemoryCategory::Core, "memory/MEMORY.md")
    .fixed(MemoryCategory::Soul, "SOUL.md")
    .fixed(MemoryCategory::User, "USER.md")
    .fixed(MemoryCategory::Agent, "AGENTS.md")
    .fixed(MemoryCategory::Tools, "TOOLS.md")
    .dynamic(MemoryCategory::Skill, "skills/{name}/SKILL.md")
    .dynamic(MemoryCategory::Custom, "memory/{name}.md")
    .template(MemoryCategory::Soul, "# Soul\n")
    .search_category(MemoryCategory::Soul)
    .search_category(MemoryCategory::User)
    .search_category(MemoryCategory::Agent)
    .search_category(MemoryCategory::Tools)
    .search_category(MemoryCategory::Core)
}

#[test]
fn category_documents_use_host_supplied_paths_and_templates() {
    let root = workspace();
    let service = MemoryService::new(&root, host_layout());
    service.init().unwrap();

    assert_eq!(service.get(&MemoryCategory::Core, None).unwrap(), None);
    assert_eq!(
        service.get_effective(&MemoryCategory::Core, None).unwrap(),
        None
    );

    service
        .set(
            &MemoryCategory::Core,
            None,
            "# Facts\n\nDeployment at 02:00.\n",
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("facts.md")).unwrap(),
        "# Facts\n\nDeployment at 02:00.\n"
    );
    assert!(
        service
            .get_effective(&MemoryCategory::Core, None)
            .unwrap()
            .is_some()
    );

    let template = service.backend().template(&MemoryCategory::Core).unwrap();
    service.set(&MemoryCategory::Core, None, &template).unwrap();
    assert_eq!(
        service.get_effective(&MemoryCategory::Core, None).unwrap(),
        None
    );
    service.set(&MemoryCategory::Core, None, "   \n  ").unwrap();
    assert_eq!(
        service.get_effective(&MemoryCategory::Core, None).unwrap(),
        None
    );

    service
        .set(&MemoryCategory::Custom, Some("incidents"), "note body")
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("notes/incidents.md")).unwrap(),
        "note body"
    );
    assert_eq!(
        service
            .edit(&MemoryCategory::Custom, Some("incidents"), "note", "brief")
            .unwrap(),
        EditOutcome::Replaced
    );
    assert_eq!(
        service
            .get(&MemoryCategory::Custom, Some("incidents"))
            .unwrap()
            .as_deref(),
        Some("brief body")
    );
    assert_eq!(
        service
            .edit(&MemoryCategory::Custom, Some("incidents"), "absent", "x")
            .unwrap(),
        EditOutcome::NotFound
    );
    assert!(
        service
            .remove(&MemoryCategory::Custom, Some("incidents"))
            .unwrap()
    );
    assert!(!root.join("notes/incidents.md").exists());
}

#[test]
fn markdown_backend_is_compatible_with_the_slimbot_directory_layout() {
    let root = workspace();
    let mut service = MemoryService::new(&root, slimbot_layout());
    service.init().unwrap();

    // A file written by slimbot reads back verbatim without migration.
    fs::write(
        root.join("memory/MEMORY.md"),
        "# Deployment\n\nNightly deploy at 02:00.\n",
    )
    .unwrap();
    assert_eq!(
        service.get(&MemoryCategory::Core, None).unwrap().as_deref(),
        Some("# Deployment\n\nNightly deploy at 02:00.\n")
    );

    service
        .set(
            &MemoryCategory::Core,
            None,
            "# Deployment\n\nNightly deploy at 03:00.\n",
        )
        .unwrap();
    let snapshots = service.snapshots().snapshots("memory/MEMORY.md").unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(
        service.snapshots().read(&snapshots[0]).unwrap().as_deref(),
        Some("# Deployment\n\nNightly deploy at 02:00.\n")
    );
    service
        .snapshots()
        .restore("memory/MEMORY.md", &snapshots[0].run)
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("memory/MEMORY.md")).unwrap(),
        "# Deployment\n\nNightly deploy at 02:00.\n"
    );

    service.append_history("a turn happened").unwrap();
    let history = fs::read_to_string(root.join("memory/history.jsonl")).unwrap();
    assert!(history.contains("\"content\":\"a turn happened\""));
    let record: serde_json::Value = serde_json::from_str(history.trim()).unwrap();
    let stamp = record["timestamp"].as_str().unwrap();
    assert_eq!(
        stamp.len(),
        16,
        "timestamp must be YYYY-MM-DD HH:MM: {stamp}"
    );
    assert_eq!(&stamp[4..5], "-");
    assert_eq!(&stamp[7..8], "-");
    assert_eq!(&stamp[10..11], " ");
    assert_eq!(&stamp[13..14], ":");
}

#[test]
fn keyword_search_hits_misses_filters_and_handles_empty_documents() {
    let root = workspace();
    let mut service = MemoryService::new(&root, slimbot_layout());
    service.init().unwrap();

    service
        .set(
            &MemoryCategory::Core,
            None,
            "# Deployment\n\nThe nightly deploy runs at 02:00.\n\nUnrelated fact.\n",
        )
        .unwrap();
    service
        .set(&MemoryCategory::User, None, "部署流程需要先构建镜像。\n")
        .unwrap();
    service
        .set(
            &MemoryCategory::Skill,
            Some("release"),
            "Tag and push the release.\n",
        )
        .unwrap();
    service.set(&MemoryCategory::Tools, None, "").unwrap();

    let hits: Vec<ScoredEntry> = service.search("deploy", None, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.category, MemoryCategory::Core);
    assert_eq!(hits[0].entry.source, "memory/MEMORY.md");
    assert_eq!(hits[0].entry.heading.as_deref(), Some("Deployment"));

    assert_eq!(service.search("部署", None, None).unwrap().len(), 1);
    assert_eq!(service.search("release", None, None).unwrap().len(), 1);
    assert!(service.search("absentword", None, None).unwrap().is_empty());
    assert!(service.search("   ", None, None).unwrap().is_empty());
    assert!(
        service
            .search("anything", None, Some(&MemoryCategory::Daily))
            .unwrap()
            .is_empty()
    );

    service
        .set(&MemoryCategory::Core, None, "the old keyword was removed\n")
        .unwrap();
    assert!(service.search("nightly", None, None).unwrap().is_empty());
}

#[test]
fn history_appends_cursors_and_compacts_only_the_processed_prefix() {
    let root = workspace();
    let mut service = MemoryService::new(&root, slimbot_layout());
    service.init().unwrap();

    assert_eq!(service.get_history_cursor(), 0);
    for i in 1..=2100 {
        service.append_history(&format!("entry {i}")).unwrap();
    }
    assert_eq!(service.read_entries().len(), 2100);
    assert_eq!(service.read_unprocessed_history(2098).len(), 2);
    assert_eq!(service.read_recent_history(3)[0].content, "entry 2098");

    service.set_history_cursor(2000).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("memory/.dream_cursor")).unwrap(),
        "2000"
    );
    service.compact_history_after_processing().unwrap();
    let entries = service.read_entries();
    assert_eq!(entries.len(), 100);
    assert_eq!(entries[0].content, "entry 2001");
    assert_eq!(service.get_history_cursor(), 0);
}

#[test]
fn memory_search_tool_returns_tool_outcomes_and_never_writes() {
    let root = workspace();
    let service = MemoryService::new(&root, slimbot_layout());
    service.init().unwrap();
    service
        .set(
            &MemoryCategory::Core,
            None,
            "# Deployment\n\nThe nightly deploy runs at 02:00.\n",
        )
        .unwrap();
    let before: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    let tool = memory_search_tool(Arc::new(Mutex::new(service)));
    assert_eq!(tool.spec.name, MEMORY_SEARCH_TOOL_NAME);
    assert_eq!(tool.spec.parameters["required"], json!(["query"]));

    let hit = run_tool(&tool, json!({"query": "deploy", "limit": 2}));
    assert!(hit.ok, "{}", hit.text);
    assert!(hit.text.contains("[core]"));
    assert!(hit.text.contains("memory/MEMORY.md"));
    assert!(hit.text.contains("Deployment"));

    let miss = run_tool(&tool, json!({"query": "absentword"}));
    assert!(
        miss.ok && miss.text.contains("No memory entries matched"),
        "{}",
        miss.text
    );

    let empty = run_tool(&tool, json!({"query": "   "}));
    assert!(
        empty.ok && empty.text.contains("query is empty"),
        "{}",
        empty.text
    );

    for bad in [
        json!({}),
        json!({"query": "x", "category": "nope"}),
        json!({"query": "x", "limit": 0}),
    ] {
        let outcome = run_tool(&tool, bad);
        assert!(
            !outcome.ok && outcome.text.starts_with("Error: "),
            "{}",
            outcome.text
        );
    }

    let after: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(before, after, "memory_search must not create files");
}

fn run_tool(tool: &Tool, args: serde_json::Value) -> ToolOutcome {
    let call = ToolCall {
        id: "call_1".to_string(),
        name: tool.spec.name.clone(),
        arguments: args.to_string(),
    };
    (tool.run)(&[] as &[AgentMessage], &call, args)
}

/// A host-owned in-memory backend proves the service is backend-agnostic.
struct FakeBackend {
    docs: Mutex<std::collections::BTreeMap<String, String>>,
}

impl MemoryBackend for FakeBackend {
    fn name(&self) -> &str {
        "fake"
    }

    fn document_path(&self, category: &MemoryCategory, name: Option<&str>) -> Option<String> {
        Some(match name {
            Some(name) => format!("{}/{name}", category.as_str()),
            None => category.as_str().to_string(),
        })
    }

    fn template(&self, _category: &MemoryCategory) -> Option<String> {
        None
    }

    fn search_categories(&self) -> Vec<MemoryCategory> {
        vec![MemoryCategory::Core]
    }

    fn dynamic_categories(&self) -> Vec<MemoryCategory> {
        Vec::new()
    }

    fn get(&self, category: &MemoryCategory, name: Option<&str>) -> Result<Option<String>, String> {
        Ok(self
            .docs
            .lock()
            .unwrap()
            .get(&Self::key(category, name))
            .cloned())
    }

    fn set(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        content: &str,
    ) -> Result<(), String> {
        self.docs
            .lock()
            .unwrap()
            .insert(Self::key(category, name), content.to_string());
        Ok(())
    }

    fn edit(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        old: &str,
        new: &str,
    ) -> Result<EditOutcome, String> {
        let mut docs = self.docs.lock().unwrap();
        let key = Self::key(category, name);
        let Some(content) = docs.get(&key).cloned() else {
            return Ok(EditOutcome::NotFound);
        };
        let count = content.matches(old).count();
        match count {
            0 => Ok(EditOutcome::NotFound),
            1 => {
                docs.insert(key, content.replacen(old, new, 1));
                Ok(EditOutcome::Replaced)
            }
            n => Ok(EditOutcome::Ambiguous(n)),
        }
    }

    fn remove(&self, category: &MemoryCategory, name: Option<&str>) -> Result<bool, String> {
        Ok(self
            .docs
            .lock()
            .unwrap()
            .remove(&Self::key(category, name))
            .is_some())
    }

    fn list_names(&self, _category: &MemoryCategory) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn sync(&self) -> Result<(), String> {
        Ok(())
    }
}

impl FakeBackend {
    fn key(category: &MemoryCategory, name: Option<&str>) -> String {
        match name {
            Some(name) => format!("{category}/{name}"),
            None => category.as_str().to_string(),
        }
    }
}

#[test]
fn a_host_backend_can_replace_the_default_markdown_store() {
    let root = workspace();
    let backend = Box::new(FakeBackend {
        docs: Mutex::new(std::collections::BTreeMap::new()),
    });
    let layout = MemoryLayout::new("state/journal.jsonl", "state/cursor", "state/versions");
    let mut service = MemoryService::with_backend(
        backend,
        slimcode_app::memory::HistoryStore::new(
            root.join("state/journal.jsonl"),
            root.join("state/cursor"),
        ),
        slimcode_app::memory::SnapshotStore::new(&root, Path::new("state/versions")),
        layout,
    );

    service
        .set(&MemoryCategory::Core, None, "backend agnostic fact")
        .unwrap();
    assert_eq!(
        service.get(&MemoryCategory::Core, None).unwrap().as_deref(),
        Some("backend agnostic fact")
    );
    assert_eq!(
        service.search("agnostic", None, None).unwrap().len(),
        1,
        "search must read through whatever backend the host supplied"
    );
    assert!(
        !root.join("core").exists(),
        "the fake backend writes no files"
    );
}
