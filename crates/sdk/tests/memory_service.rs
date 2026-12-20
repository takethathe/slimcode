//! The memory service and its tool are reachable through the SDK's curated
//! public surface, and a host can mount `memory_search` on an AgentSession.

use std::fs;
use std::sync::{Arc, Mutex};

use slimcode_sdk::{
    Delta, FinishReason, MemoryCategory, MemoryLayout, MemoryService, Role, SdkEvent, StopReason,
    Tool, create_agent_session, memory_search_tool,
};

use crate::common::{FakeProvider, Recorder, make_session, scratch};

#[test]
fn sdk_reexports_memory_service_and_can_run_memory_search_in_a_turn() {
    let (_home, cwd) = scratch("memory-service");
    let root = cwd.join("memory-workspace");
    fs::create_dir_all(&root).expect("workspace");
    let layout = MemoryLayout::new("journal.jsonl", "cursor", "versions")
        .fixed(MemoryCategory::Core, "facts.md")
        .search_category(MemoryCategory::Core);
    let service = MemoryService::new(&root, layout);
    service.init().expect("init");
    service
        .set(
            &MemoryCategory::Core,
            None,
            "# Deploy\n\nNightly deployment at 02:00.\n",
        )
        .expect("set");

    let tool: Tool = memory_search_tool(Arc::new(Mutex::new(service)));
    let provider = FakeProvider::new(vec![
        vec![
            Delta::ToolCallStart {
                index: 0,
                id: "call_1".to_string(),
                name: "memory_search".to_string(),
            },
            Delta::ToolCallArgs {
                index: 0,
                fragment: r#"{"query":"deployment"}"#.to_string(),
            },
            Delta::Done(FinishReason::ToolCalls),
        ],
        vec![
            Delta::Text("done".to_string()),
            Delta::Done(FinishReason::Stop),
        ],
    ]);
    let session = make_session(&cwd, Box::new(provider), vec![tool]);
    let recorder = Recorder::new();
    let _unsubscribe = session.subscribe(recorder.listener());

    let stop = session
        .prompt("what time is the nightly deployment?")
        .expect("prompt");
    assert_eq!(stop, StopReason::Completed);
    let events = recorder.events();
    let tool_text = events.iter().find_map(|event| match event {
        SdkEvent::Message { message, .. } if message.role() == &Role::Tool => {
            Some(message.text_content())
        }
        _ => None,
    });
    assert!(
        tool_text
            .as_ref()
            .is_some_and(|text| text.contains("[core]") && text.contains("Nightly deployment")),
        "the mounted memory_search tool must return the stored fact: {tool_text:?}"
    );

    // The plain factory still works for hosts that keep their own session.
    let direct = create_agent_session(
        slimcode_sdk::AgentSessionOptions::new(Some(cwd.clone()))
            .with_api_key("sk-test")
            .with_persist(false),
    )
    .expect("direct session");
    assert!(!direct.session_id().is_empty());
}
