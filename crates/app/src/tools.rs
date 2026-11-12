//! Build the eight-tool set bound to a working directory.
//!
//! read / write / edit / bash / grep / find / ls / todo — the v1 tool list
//! from the wayfinder destination plus the session Todo tool (ADR-0032).
//! Each factory captures the cwd so the model operates relative to the
//! directory the CLI was launched in.

use std::path::Path;

use serde_json::json;

use slimcode_core::agent::{CancelToken, Tool};
use slimcode_core::todo;
use slimcode_core::tools::files;

/// The `todo` tool declares that it needs Message history: the Todo list has no
/// in-memory authority, so the tool itself folds the history — stopping at its
/// own call — into the full list and the call's success flag (ADR-0032 D3).
/// `run` therefore returns the real outcome instead of a placeholder a runner
/// would have to recognise and overwrite.
fn todo_tool() -> Tool {
    Tool::with_history(
        todo::TOOL_NAME,
        "Manage the session Todo list: add, delete, update or list items.",
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["add", "delete", "update", "list"],
                    "description": "add (needs title), delete (needs id), update (needs id plus title or status), or list (optional query)"
                },
                "id": {"type": "integer", "description": "Todo id for delete / update; add assigns the next id"},
                "title": {"type": "string", "description": "Text for add, or the new text for update"},
                "status": {
                    "type": "string",
                    "enum": ["pending", "in_progress", "completed"],
                    "description": "State for add / update; defaults to pending on add"
                },
                "query": {"type": "string", "description": "Optional case-insensitive title filter for list; the result still returns the whole list"}
            },
            "required": ["action"]
        }),
        |history, call, args| {
            todo::tool_result(
                history,
                Some(call.id.as_str()),
                todo::parse_action(&args).err().as_deref(),
            )
        },
    )
}

/// The seven non-bash tools shared by the plain and the cancellable tool set
/// (the bash variant differs: cancellable for the TUI, plain for the CLI).
fn non_bash_tools(cwd: &Path) -> Vec<Tool> {
    vec![
        files::read_tool(cwd),
        files::write_tool(cwd),
        files::edit_tool(cwd),
        files::grep_tool(cwd),
        files::find_tool(cwd),
        files::ls_tool(cwd),
        todo_tool(),
    ]
}

/// The full v1 tool set for a working directory.
pub fn build_tools(cwd: &Path) -> Vec<Tool> {
    let mut tools = non_bash_tools(cwd);
    tools.insert(3, files::bash_tool(cwd));
    tools
}

/// The cancellable tool set for the interactive TUI (ticket 07): identical to
/// [`build_tools`] except `bash` is the token-aware variant, so a long
/// running command observes an Esc cancel and kills its child promptly.
pub fn build_tools_with_cancel(cwd: &Path, cancel: &CancelToken) -> Vec<Tool> {
    let mut tools = non_bash_tools(cwd);
    tools.insert(3, files::bash_tool_with_cancel(cwd, cancel.clone()));
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use slimcode_core::agent::{ToolCall, ToolOutcome};
    use slimcode_core::session::{AgentMessage, Message, Role};
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Call a tool the way the runner does — one call plus the history that
    /// precedes it — without going through `dispatch`. The synthetic call's
    /// arguments are the parsed value re-serialised, so a tool that reads
    /// `call.arguments` re-reads what it was handed.
    fn run_in(tool: &Tool, history: &[AgentMessage], args: Value) -> ToolOutcome {
        let call = ToolCall {
            id: "call_1".to_string(),
            name: tool.spec.name.clone(),
            arguments: args.to_string(),
        };
        (tool.run)(history, &call, args)
    }

    /// Call a tool that ignores history.
    fn run(tool: &Tool, args: Value) -> ToolOutcome {
        run_in(tool, &[], args)
    }

    /// The successful text of a call; panics when the call failed.
    fn ok(tool: &Tool, args: Value) -> String {
        let outcome = run(tool, args);
        assert!(outcome.ok, "expected success, got: {}", outcome.text);
        outcome.text
    }

    /// A one-call assistant message: the history shape a tool that declares it
    /// needs history reads its own effects from.
    fn call_message(id: &str, name: &str, args: &str) -> AgentMessage {
        let mut message = Message::text(Role::Assistant, "");
        message.tool_calls.push(ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments: args.to_string(),
        });
        AgentMessage::Llm(message)
    }

    #[test]
    fn build_tools_exposes_the_eight_tools() {
        let cwd = std::env::temp_dir();
        let tools = build_tools(&cwd);
        let names: Vec<&str> = tools.iter().map(|t| t.spec.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "read", "write", "edit", "bash", "grep", "find", "ls", "todo"
            ]
        );
        assert!(tools.iter().all(|t| !t.spec.description.is_empty()));
    }

    #[test]
    fn todo_tool_derives_its_result_from_message_history() {
        let tools = build_tools(&std::env::temp_dir());
        let todo = tools.iter().find(|t| t.spec.name == "todo").unwrap();
        assert!(
            todo.spec
                .description
                .starts_with("Manage the session Todo list")
        );

        // The history already carries this very call, so the fold applies the
        // `add` and the model reads the whole list as of the call.
        let history = vec![call_message(
            "call_1",
            "todo",
            r#"{"action":"add","title":"ship it"}"#,
        )];
        let outcome = run_in(
            todo,
            &history,
            serde_json::json!({"action": "add", "title": "ship it"}),
        );
        assert!(outcome.ok, "{}", outcome.text);
        assert!(
            outcome.text.starts_with("- [ ] 1. ship it\n"),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("\nnext: "), "{}", outcome.text);

        // Argument validation fails the call itself, with the shared prefix.
        for args in [
            serde_json::json!({}),
            serde_json::json!({"action": "add"}),
            serde_json::json!({"action": "nope"}),
        ] {
            let failed = run(todo, args);
            assert!(!failed.ok, "{}", failed.text);
            assert!(failed.text.starts_with("Error: "), "{}", failed.text);
        }
    }

    #[test]
    fn build_tools_tools_run_relative_to_cwd() {
        let dir = std::env::temp_dir().join(format!("slimcode-tools-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hello.txt"), "world").unwrap();

        let tools = build_tools(&dir);
        let read = tools.iter().find(|t| t.spec.name == "read").unwrap();
        assert_eq!(ok(read, serde_json::json!({"path": "hello.txt"})), "world");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tool_slices_by_offset_and_limit_via_build_tools() {
        let dir = std::env::temp_dir().join(format!("slimcode-tools-slice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hello.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();

        let tools = build_tools(&dir);
        let read = tools.iter().find(|t| t.spec.name == "read").unwrap();
        // Full read is byte-identical to the file.
        let full = ok(read, serde_json::json!({"path": "hello.txt"}));
        assert_eq!(full, "one\ntwo\nthree\nfour\nfive\n");
        // A 1-indexed offset/limit window returns exactly those lines.
        let sliced = ok(
            read,
            serde_json::json!({"path": "hello.txt", "offset": 3, "limit": 2}),
        );
        assert_eq!(sliced, "three\nfour");
        let _ = fs::remove_dir_all(&dir);
    }

    // --- cancellable tool set (ticket 07) ---------------------------------

    #[test]
    fn build_tools_with_cancel_exposes_the_eight_tools() {
        let cwd = std::env::temp_dir();
        let cancel = CancelToken::new();
        let tools = build_tools_with_cancel(&cwd, &cancel);
        let names: Vec<&str> = tools.iter().map(|t| t.spec.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "read", "write", "edit", "bash", "grep", "find", "ls", "todo"
            ]
        );
        // A cancel left unset must not change normal behavior.
        assert!(!cancel.is_cancelled());
    }

    #[test]
    fn cancellable_bash_kills_the_child_promptly_on_cancel() {
        let dir =
            std::env::temp_dir().join(format!("slimcode-tools-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cancel = CancelToken::new();
        let tools = build_tools_with_cancel(&dir, &cancel);
        let bash = tools.into_iter().find(|t| t.spec.name == "bash").unwrap();

        // Run `sleep 30` on a worker thread; cancel shortly after it starts.
        let handle =
            thread::spawn(move || run(&bash, serde_json::json!({ "command": "sleep 30" })));
        thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        cancel.cancel();
        let result = handle.join().expect("tool returns");
        let elapsed = started.elapsed();

        // No 30s wait: the tool observes the cancel, kills the child group,
        // and returns promptly with a cancelled marker.
        assert!(
            elapsed < Duration::from_secs(5),
            "cancel must not wait for `sleep 30`: took {elapsed:?}"
        );
        assert!(
            !result.ok && result.text.contains("cancelled"),
            "expected a cancelled marker, got: {}",
            result.text
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellable_bash_still_returns_normal_output_when_not_cancelled() {
        let dir = std::env::temp_dir().join(format!("slimcode-tools-bash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cancel = CancelToken::new();
        let tools = build_tools_with_cancel(&dir, &cancel);
        let bash = tools.into_iter().find(|t| t.spec.name == "bash").unwrap();
        let out = ok(&bash, serde_json::json!({ "command": "echo hi" }));
        assert_eq!(out.trim(), "hi");
        assert!(!cancel.is_cancelled());
        let _ = fs::remove_dir_all(&dir);
    }
}
