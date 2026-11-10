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

/// The `todo` tool only validates its flat arguments: the Todo list has no
/// in-memory authority, so the core runner derives both the result text and
/// the call's success flag from Message history (see
/// `slimcode_core::todo::tool_result`).
fn todo_tool() -> Tool {
    Tool::new(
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
        move |args| todo::parse_action(&args).map(|_| "recorded".to_string()),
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
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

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
    fn todo_tool_validates_its_flat_arguments() {
        let tools = build_tools(&std::env::temp_dir());
        let todo = tools.iter().find(|t| t.spec.name == "todo").unwrap();
        assert_eq!(
            (todo.run)(serde_json::json!({"action": "add", "title": "ship it"})).unwrap(),
            "recorded"
        );
        assert!(
            todo.spec
                .description
                .starts_with("Manage the session Todo list")
        );
        for args in [
            serde_json::json!({}),
            serde_json::json!({"action": "add"}),
            serde_json::json!({"action": "nope"}),
        ] {
            assert!((todo.run)(args).is_err());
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
        let out = (read.run)(serde_json::json!({"path": "hello.txt"})).unwrap();
        assert_eq!(out, "world");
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
        let full = (read.run)(serde_json::json!({"path": "hello.txt"})).unwrap();
        assert_eq!(full, "one\ntwo\nthree\nfour\nfive\n");
        // A 1-indexed offset/limit window returns exactly those lines.
        let sliced =
            (read.run)(serde_json::json!({"path": "hello.txt", "offset": 3, "limit": 2})).unwrap();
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
            thread::spawn(move || (bash.run)(serde_json::json!({ "command": "sleep 30" })));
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
            matches!(&result, Err(e) if e.contains("cancelled")),
            "expected a cancelled marker, got: {result:?}"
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
        let out = (bash.run)(serde_json::json!({ "command": "echo hi" })).unwrap();
        assert_eq!(out.trim(), "hi");
        assert!(!cancel.is_cancelled());
        let _ = fs::remove_dir_all(&dir);
    }
}
