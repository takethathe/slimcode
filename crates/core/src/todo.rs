//! The Todo list domain model and its single derivation seam (ADR-0032).
//!
//! There is no in-memory authority for Todos. `replay` folds the `todo` tool
//! calls carried by a Session's Message history into the current Todo list; a
//! Compaction folds the same state into a Todo snapshot on the CompactSummary,
//! so live, resumed, TUI and GUI consumers all see one derived list. `project`
//! is the single derivation exit for both Todo panels: it clips the list to
//! the five-row window and carries the literal markers, so no adapter or
//! frontend recomputes them. The tool itself only validates arguments — its
//! full-list result text is generated from the same replay, not the projection.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::AgentMessage;

/// The name of the one Todo tool. Also the replay predicate.
pub const TOOL_NAME: &str = "todo";

/// Maximum number of checklist rows a Todo panel shows when expanded. Private
/// implementation: consumers see only the finished Todo projection.
const WINDOW: usize = 5;

/// The three states a Todo can hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    /// The literal checklist marker. `- [*]` is deliberately not GFM: the Todo
    /// panel renders these itself, never through a Markdown renderer.
    pub const fn mark(self) -> &'static str {
        match self {
            Self::Pending => "- [ ]",
            Self::InProgress => "- [*]",
            Self::Completed => "- [x]",
        }
    }
}

/// One entry of a Todo list. The id is tool-assigned, monotonically
/// increasing and never reused after a delete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub id: u64,
    pub title: String,
    pub status: TodoStatus,
}

impl Todo {
    /// One checklist row: marker, id and title. The panel renders this shape
    /// itself (never through a Markdown renderer) and so does the tool result.
    pub fn line(&self) -> String {
        format!("{} {}. {}", self.status.mark(), self.id, self.title)
    }
}

/// The ordered Todos of one Session plus the id the next `add` will take.
/// `next_id` belongs to the snapshot so a resume cannot reuse a deleted id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoList {
    pub items: Vec<Todo>,
    pub next_id: u64,
}

impl Default for TodoList {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }
}

impl TodoList {
    /// Apply one action. An unknown id is an explicit error and leaves the
    /// list untouched; the tool never silently no-ops.
    pub fn apply(&mut self, action: TodoAction) -> Result<(), String> {
        match action {
            TodoAction::Add { title, status } => {
                let id = self.next_id;
                self.next_id = self.next_id.saturating_add(1);
                self.items.push(Todo { id, title, status });
                Ok(())
            }
            TodoAction::Delete { id } => {
                let index = self.index_of(id)?;
                self.items.remove(index);
                Ok(())
            }
            TodoAction::Update { id, title, status } => {
                let index = self.index_of(id)?;
                let todo = &mut self.items[index];
                if let Some(title) = title {
                    todo.title = title;
                }
                if let Some(status) = status {
                    todo.status = status;
                }
                Ok(())
            }
            TodoAction::List { .. } => Ok(()),
        }
    }

    fn index_of(&self, id: u64) -> Result<usize, String> {
        self.items
            .iter()
            .position(|todo| todo.id == id)
            .ok_or_else(|| format!("unknown Todo id {id}"))
    }

    /// The full list as three-state checklist lines, id and title included.
    pub fn render(&self) -> String {
        if self.items.is_empty() {
            return "todo list is empty".to_string();
        }
        self.items
            .iter()
            .map(Todo::line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Rows matching an optional `list` query (a case-insensitive title
    /// substring). Used only to count the `match:` line; state never changes.
    pub fn search(&self, query: Option<&str>) -> Vec<&Todo> {
        match query {
            Some(query) => {
                let needle = query.to_lowercase();
                self.items
                    .iter()
                    .filter(|todo| todo.title.to_lowercase().contains(&needle))
                    .collect()
            }
            None => self.items.iter().collect(),
        }
    }
}

/// One finished row of a Todo projection: the literal checklist marker, the
/// id and the title, plus the status a frontend may use for styling. The
/// marker is produced by [`TodoStatus::mark`], so no consumer recomputes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoProjectionRow {
    pub id: u64,
    pub title: String,
    pub mark: String,
    pub status: TodoStatus,
}

/// The read-only value a Todo panel paints: the rows already clipped to the
/// five-row window, plus the whole list's counts for the folded progress line.
/// It owns neither the fold state nor the full Todo list. Derived on every
/// call from the current Message history; never cached, persisted or carried
/// across Sessions (GLOSSARY: Todo projection).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoProjection {
    pub rows: Vec<TodoProjectionRow>,
    pub total: usize,
    pub done: usize,
}

/// One `todo` tool action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TodoAction {
    Add {
        title: String,
        status: TodoStatus,
    },
    Delete {
        id: u64,
    },
    Update {
        id: u64,
        title: Option<String>,
        status: Option<TodoStatus>,
    },
    List {
        query: Option<String>,
    },
}

fn parse_status(value: &Value) -> Result<TodoStatus, String> {
    let raw = value
        .as_str()
        .ok_or_else(|| "`status` must be a string".to_string())?;
    match raw {
        "pending" => Ok(TodoStatus::Pending),
        "in_progress" => Ok(TodoStatus::InProgress),
        "completed" => Ok(TodoStatus::Completed),
        other => Err(format!("unknown Todo status {other:?}")),
    }
}

fn parse_id(args: &Value) -> Result<u64, String> {
    args.get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing integer `id`".to_string())
}

fn optional_string(args: &Value, field: &str) -> Result<Option<String>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("`{field}` must be a string")),
    }
}

/// Validate the flat tool schema into an action. Per-action required fields
/// are checked here so the tool result can report a precise error.
pub fn parse_action(args: &Value) -> Result<TodoAction, String> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string `action`".to_string())?;
    match action {
        "add" => {
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| "add: missing string `title`".to_string())?;
            if title.trim().is_empty() {
                return Err("add: `title` must not be empty".to_string());
            }
            let status = match args.get("status") {
                None | Some(Value::Null) => TodoStatus::Pending,
                Some(value) => parse_status(value)?,
            };
            Ok(TodoAction::Add {
                title: title.to_string(),
                status,
            })
        }
        "delete" => Ok(TodoAction::Delete {
            id: parse_id(args)?,
        }),
        "update" => {
            let id = parse_id(args)?;
            let title = optional_string(args, "title")?;
            let status = match args.get("status") {
                None | Some(Value::Null) => None,
                Some(value) => Some(parse_status(value)?),
            };
            if title.is_none() && status.is_none() {
                return Err("update: supply `title` or `status`".to_string());
            }
            Ok(TodoAction::Update { id, title, status })
        }
        "list" => Ok(TodoAction::List {
            query: optional_string(args, "query")?,
        }),
        other => Err(format!("unknown action {other:?}")),
    }
}

/// Parse one call's raw JSON arguments string (the shape `dispatch` uses).
pub fn parse_action_str(arguments: &str) -> Result<TodoAction, String> {
    let value: Value =
        serde_json::from_str(arguments).map_err(|e| format!("invalid tool arguments: {e}"))?;
    parse_action(&value)
}

/// The Todo state persisted on a CompactSummary. It has the same shape as a
/// live list: `next_id` is part of the value, so a resumed Session keeps
/// allocating ids monotonically even when the highest id was deleted before
/// the checkpoint.
pub type TodoSnapshot = TodoList;

/// The saved Todo state at the head of a compacted history, and how many
/// entries to skip before replaying. The logical shape is
/// `[CompactSummary] [Kept tail] [new messages]`; `kept_count` lets the
/// checkpoint stand in for the Kept tail instead of applying it twice.
fn checkpoint(messages: &[AgentMessage]) -> (Option<TodoSnapshot>, usize) {
    match messages.first() {
        Some(AgentMessage::CompactSummary {
            todo_snapshot,
            kept_count,
            ..
        }) => (todo_snapshot.clone(), 1usize.saturating_add(*kept_count)),
        _ => (None, 0),
    }
}

/// Apply the `todo` calls of `messages` on top of `list`, optionally stopping
/// right after the call with `stop_at` (the call whose result is being
/// rendered). Malformed calls and failed actions are skipped: history is the
/// authority, not the tool's in-flight result. The two extra return values
/// serve the tool-result text; because the fold can stop at one call, an
/// error belongs to the call that raised it and never leaks into a sibling
/// call of the same batch.
fn fold(
    messages: &[AgentMessage],
    mut list: TodoList,
    stop_at: Option<&str>,
) -> (TodoList, Option<String>, Option<TodoAction>) {
    let mut last_error = None;
    let mut last_action = None;
    for message in messages {
        for call in message.tool_calls() {
            if call.name != TOOL_NAME {
                continue;
            }
            match parse_action_str(&call.arguments) {
                Ok(action) => {
                    last_action = Some(action.clone());
                    match list.apply(action) {
                        Ok(()) => last_error = None,
                        Err(error) => last_error = Some(error),
                    }
                }
                // A malformed call has no action and no outcome of its own: it
                // must not inherit the previous call's query or error.
                Err(_) => {
                    last_action = None;
                    last_error = None;
                }
            }
            if stop_at == Some(call.id.as_str()) {
                return (list, last_error, last_action);
            }
        }
    }
    (list, last_error, last_action)
}

/// Fold a live Message history into the Todo state a Compaction persists.
/// This is the write side of the checkpoint: the caller stores the returned
/// value (items **and** `next_id`) on the CompactSummary, and `restore` reads
/// it back on a resume.
pub fn save(messages: &[AgentMessage]) -> TodoSnapshot {
    replay(messages)
}

/// Rebuild the current Todo list from a saved snapshot and replay the `todo`
/// calls recorded after it. A missing snapshot means a legacy log and starts
/// from an empty list with the first id at 1; a saved `next_id` is never
/// recomputed from the surviving items, so deleted ids are not reused.
pub fn restore(snapshot: Option<&TodoSnapshot>, messages: &[AgentMessage]) -> TodoList {
    fold(messages, snapshot.cloned().unwrap_or_default(), None).0
}

/// Derive the current Todo list from Message history (the one derivation
/// seam): read the checkpoint's saved state, skip `1 + kept_count` entries,
/// then restore over the messages appended after the checkpoint.
pub fn replay(messages: &[AgentMessage]) -> TodoList {
    replay_scoped(messages, None).0
}

/// The one place that slices a history at the checkpoint. `stop_at` narrows
/// the fold to the call whose result is being rendered (see [`fold`]).
fn replay_scoped(
    messages: &[AgentMessage],
    stop_at: Option<&str>,
) -> (TodoList, Option<String>, Option<TodoAction>) {
    let (snapshot, skip) = checkpoint(messages);
    fold(
        &messages[skip.min(messages.len())..],
        snapshot.unwrap_or_default(),
        stop_at,
    )
}

/// The one derivation exit for both Todo panels: replay the current Message
/// history, count the whole list, then clip it to the five-row window. The
/// model's tool result deliberately uses a separate exit (`tool_result`),
/// which returns the full list. Nothing here is stored or reused: an emptied
/// Todo list yields an empty projection, never the previous counts.
pub fn project(messages: &[AgentMessage]) -> TodoProjection {
    let list = replay(messages);
    let total = list.items.len();
    let done = list
        .items
        .iter()
        .filter(|todo| todo.status == TodoStatus::Completed)
        .count();
    let start = window_start(&list.items, WINDOW);
    let end = start.saturating_add(WINDOW).min(total);
    let rows = list.items[start..end]
        .iter()
        .map(|todo| TodoProjectionRow {
            id: todo.id,
            title: todo.title.clone(),
            mark: todo.status.mark().to_string(),
            status: todo.status,
        })
        .collect();
    TodoProjection { rows, total, done }
}

/// The text of one finished `todo` call. See [`tool_result`] for the full
/// outcome, which also carries the success flag.
pub fn tool_result_text(
    history: &[AgentMessage],
    call_id: Option<&str>,
    error: Option<&str>,
) -> String {
    tool_result(history, call_id, error).text
}

/// The outcome of one finished `todo` call: the text the model reads and
/// whether the call succeeded. The tool itself only validates arguments, so a
/// replay failure (an unknown id) must fail the `ToolResult` event too —
/// otherwise the UI paints a success block around an `error:` line.
pub struct ToolReply {
    pub text: String,
    pub ok: bool,
}

/// Build the tool result for one finished call: the full current list plus one
/// `next:` hint, with an `error:` line first when validation or an unknown id
/// failed. Every action returns the same shape — the whole list, never a
/// filtered subset — so the model never needs a follow-up `list` to find an
/// id. A successful `list` with a query adds one `match:` line above the
/// rows; an error reply never carries an annotation from another call.
/// Replay stops at `call_id`, so a sibling call in the same batch can neither
/// leak its error into this result nor appear in it before it has run.
pub fn tool_result(
    history: &[AgentMessage],
    call_id: Option<&str>,
    error: Option<&str>,
) -> ToolReply {
    let (list, apply_error, last_action) = replay_scoped(history, call_id);
    let error = error.map(str::to_string).or(apply_error);
    let ok = error.is_none();
    let mut out = String::new();
    if let Some(error) = &error {
        out.push_str("error: ");
        out.push_str(error);
        out.push('\n');
    }
    if let Some(TodoAction::List { query: Some(query) }) = last_action.filter(|_| ok) {
        out.push_str(&format!(
            "match: {} of {} Todo(s) match {query:?}\n",
            list.search(Some(&query)).len(),
            list.items.len()
        ));
    }
    out.push_str(&list.render());
    out.push('\n');
    out.push_str("next: ");
    out.push_str(&next_hint(&list));
    ToolReply { text: out, ok }
}

fn next_hint(list: &TodoList) -> String {
    if list.items.is_empty() {
        return "add the first Todo for the remaining work".to_string();
    }
    if let Some(todo) = list
        .items
        .iter()
        .find(|todo| todo.status == TodoStatus::InProgress)
    {
        return format!(
            "mark Todo {} completed when done, or add the next step",
            todo.id
        );
    }
    if let Some(todo) = list
        .items
        .iter()
        .find(|todo| todo.status == TodoStatus::Pending)
    {
        return format!("mark Todo {} in_progress before starting it", todo.id);
    }
    "add the next Todo, or report the finished work".to_string()
}

/// First index of the five-row window. `in_progress` Todos drive it: the
/// window scrolls just enough to show every `in_progress` row, keeping one
/// row of context before the first, whenever they fit inside `size`; when
/// more than `size` are in progress it anchors on the first `size`; with none
/// in progress it shows the last `size`. Private implementation behind
/// `project`: no adapter or frontend computes a window of its own.
fn window_start(items: &[Todo], size: usize) -> usize {
    let total = items.len();
    if size == 0 || total <= size {
        return 0;
    }
    let in_progress: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, todo)| todo.status == TodoStatus::InProgress)
        .map(|(index, _)| index)
        .collect();
    let Some(&first) = in_progress.first() else {
        return total - size;
    };
    if in_progress.len() > size {
        return 0;
    }
    // One row of context above the first in-progress Todo.
    let context = first.saturating_sub(1);
    let last = in_progress[in_progress.len() - 1];
    // Show the last one too when the span still fits the window; otherwise
    // the context rule wins and the window starts as early as possible.
    let start = if last - first < size {
        context.max((last + 1).saturating_sub(size))
    } else {
        context
    };
    start.min(total - size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Message, Role, ToolCall};

    /// An assistant message carrying one `todo` tool call. `arguments` stays
    /// the raw JSON string the model emitted, exactly as history holds it.
    fn todo_call(arguments: &str) -> AgentMessage {
        todo_call_with_id("call_1", arguments)
    }

    /// The same, with an explicit call id: a batch of calls in one assistant
    /// message needs distinct ids for the per-call tool result.
    fn todo_call_with_id(id: &str, arguments: &str) -> AgentMessage {
        let mut message = Message::text(Role::Assistant, "");
        message.tool_calls.push(ToolCall {
            id: id.to_string(),
            name: TOOL_NAME.to_string(),
            arguments: arguments.to_string(),
        });
        AgentMessage::Llm(message)
    }

    fn checkpoint(snapshot: TodoList, kept_count: usize) -> AgentMessage {
        AgentMessage::compact_summary_with_todos(
            "## Goal\nkeep",
            1024,
            None,
            kept_count,
            Some(snapshot),
        )
    }

    fn add(title: &str) -> String {
        serde_json::json!({"action": "add", "title": title}).to_string()
    }

    #[test]
    fn replay_applies_add_calls_in_history_order() {
        let messages = vec![
            todo_call(r#"{"action":"add","title":"write the tool"}"#),
            AgentMessage::text(Role::User, "between"),
            todo_call(r#"{"action":"add","title":"render the panel","status":"in_progress"}"#),
        ];
        let list = replay(&messages);
        assert_eq!(
            list.items,
            vec![
                Todo {
                    id: 1,
                    title: "write the tool".into(),
                    status: TodoStatus::Pending
                },
                Todo {
                    id: 2,
                    title: "render the panel".into(),
                    status: TodoStatus::InProgress
                },
            ]
        );
        assert_eq!(list.next_id, 3);
    }

    #[test]
    fn replay_applies_crud_and_never_reuses_a_deleted_id() {
        let messages = vec![
            todo_call(&add("first")),
            todo_call(&add("second")),
            todo_call(r#"{"action":"update","id":1,"status":"completed"}"#),
            todo_call(r#"{"action":"update","id":2,"title":"renamed"}"#),
            todo_call(r#"{"action":"list","query":"ren"}"#),
            todo_call(r#"{"action":"delete","id":1}"#),
            todo_call(&add("third")),
        ];
        let list = replay(&messages);
        assert_eq!(
            list.items,
            vec![
                Todo {
                    id: 2,
                    title: "renamed".into(),
                    status: TodoStatus::Pending
                },
                Todo {
                    id: 3,
                    title: "third".into(),
                    status: TodoStatus::Pending
                },
            ]
        );
        assert_eq!(list.next_id, 4);
    }

    #[test]
    fn an_unknown_id_is_an_explicit_error_and_leaves_the_list_unchanged() {
        let mut list = TodoList::default();
        list.apply(TodoAction::Add {
            title: "only".into(),
            status: TodoStatus::Pending,
        })
        .unwrap();
        for action in [
            TodoAction::Delete { id: 99 },
            TodoAction::Update {
                id: 99,
                title: Some("changed".into()),
                status: None,
            },
        ] {
            assert_eq!(list.apply(action), Err("unknown Todo id 99".to_string()));
        }
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].title, "only");
    }

    #[test]
    fn malformed_calls_are_skipped_without_changing_state() {
        let messages = vec![
            todo_call(&add("kept")),
            todo_call("not json"),
            todo_call(r#"{"action":"nope"}"#),
            todo_call(r#"{"action":"add"}"#),
            todo_call(r#"{"action":"update","id":1}"#),
        ];
        assert_eq!(replay(&messages).items.len(), 1);
    }

    #[test]
    fn every_status_renders_its_own_literal_checklist_marker() {
        let list = TodoList {
            items: vec![
                Todo {
                    id: 1,
                    title: "wait".into(),
                    status: TodoStatus::Pending,
                },
                Todo {
                    id: 2,
                    title: "work".into(),
                    status: TodoStatus::InProgress,
                },
                Todo {
                    id: 3,
                    title: "done".into(),
                    status: TodoStatus::Completed,
                },
            ],
            next_id: 4,
        };
        assert_eq!(list.render(), "- [ ] 1. wait\n- [*] 2. work\n- [x] 3. done");
        assert_eq!(TodoList::default().render(), "todo list is empty");
    }

    #[test]
    fn search_filters_by_case_insensitive_title_substring() {
        let mut list = TodoList::default();
        for title in ["Write the tool", "Render the panel", "write tests"] {
            let _ = list.apply(TodoAction::Add {
                title: title.into(),
                status: TodoStatus::Pending,
            });
        }
        assert_eq!(list.search(None).len(), 3);
        assert_eq!(list.search(Some("WRITE")).len(), 2);
        assert!(list.search(Some("missing")).is_empty());
    }

    #[test]
    fn parse_action_checks_per_action_required_fields() {
        for (args, expected) in [
            (
                r#"{"action":"add","title":"x"}"#,
                Ok(TodoAction::Add {
                    title: "x".into(),
                    status: TodoStatus::Pending,
                }),
            ),
            (
                r#"{"action":"add","title":"x","status":"in_progress"}"#,
                Ok(TodoAction::Add {
                    title: "x".into(),
                    status: TodoStatus::InProgress,
                }),
            ),
            (
                r#"{"action":"delete","id":2}"#,
                Ok(TodoAction::Delete { id: 2 }),
            ),
            (r#"{"action":"list"}"#, Ok(TodoAction::List { query: None })),
            (
                r#"{"action":"list","query":"panel"}"#,
                Ok(TodoAction::List {
                    query: Some("panel".into()),
                }),
            ),
        ] {
            let value: Value = serde_json::from_str(args).unwrap();
            assert_eq!(parse_action(&value), expected, "arguments={args}");
        }
        for args in [
            r#"{}"#,
            r#"{"action":"add"}"#,
            r#"{"action":"add","title":"  "}"#,
            r#"{"action":"add","title":"x","status":"done"}"#,
            r#"{"action":"delete"}"#,
            r#"{"action":"update","id":1}"#,
            r#"{"action":"update","id":1,"status":"done"}"#,
            r#"{"action":"list","query":7}"#,
            r#"{"action":"nope"}"#,
            "not json",
        ] {
            assert!(
                parse_action_str(args).is_err(),
                "expected a validation error for {args}"
            );
        }
    }

    #[test]
    fn a_tool_result_returns_the_full_list_and_one_next_hint() {
        let history = vec![todo_call(&add("write the tool"))];
        let text = tool_result_text(&history, Some("call_1"), None);
        assert_eq!(
            text,
            "- [ ] 1. write the tool\nnext: mark Todo 1 in_progress before starting it"
        );
        let failed = tool_result_text(&history, Some("call_1"), Some("unknown Todo id 9"));
        assert!(failed.starts_with("error: unknown Todo id 9\n"));
        assert!(failed.contains("next: "));
        assert!(failed.contains("- [ ] 1. write the tool"));
    }

    #[test]
    fn a_tool_result_reports_an_unknown_id_without_changing_the_list() {
        let history = vec![
            todo_call_with_id("call_1", &add("write the tool")),
            todo_call_with_id("call_2", r#"{"action":"delete","id":9}"#),
        ];
        let text = tool_result_text(&history, Some("call_2"), None);
        assert!(text.starts_with("error: unknown Todo id 9\n"), "{text}");
        assert!(text.contains("- [ ] 1. write the tool"));
        assert!(text.contains("next: "));
    }

    #[test]
    fn a_sibling_call_in_the_same_batch_cannot_leak_its_error_or_effects() {
        // One assistant message, two calls: `add` succeeds, `delete` fails.
        // The result for `add` must not carry the other call's error, and the
        // list it shows is the list as of that call.
        let mut batch = Message::text(Role::Assistant, "");
        batch.tool_calls.push(ToolCall {
            id: "call_1".to_string(),
            name: TOOL_NAME.to_string(),
            arguments: add("first"),
        });
        batch.tool_calls.push(ToolCall {
            id: "call_2".to_string(),
            name: TOOL_NAME.to_string(),
            arguments: r#"{"action":"delete","id":9}"#.to_string(),
        });
        let history = vec![AgentMessage::Llm(batch)];

        let first = tool_result_text(&history, Some("call_1"), None);
        assert_eq!(
            first,
            "- [ ] 1. first\nnext: mark Todo 1 in_progress before starting it"
        );
        let second = tool_result_text(&history, Some("call_2"), None);
        assert!(second.starts_with("error: unknown Todo id 9\n"), "{second}");
        assert!(second.contains("- [ ] 1. first"), "{second}");
    }

    #[test]
    fn a_list_query_annotates_the_line_but_still_returns_the_whole_list() {
        let history = vec![
            todo_call_with_id("call_1", &add("write the tool")),
            todo_call_with_id("call_2", &add("render the panel")),
            todo_call_with_id("call_3", r#"{"action":"list","query":"panel"}"#),
        ];
        let text = tool_result_text(&history, Some("call_3"), None);
        assert!(
            text.starts_with("match: 1 of 2 Todo(s) match \"panel\"\n- [ ] 1. write the tool\n"),
            "{text}"
        );
        assert!(text.contains("- [ ] 2. render the panel"), "{text}");
        assert!(text.contains("\nnext: "), "{text}");

        let none = tool_result_text(
            &[
                todo_call_with_id("call_1", &add("write the tool")),
                todo_call_with_id("call_2", r#"{"action":"list","query":"missing"}"#),
            ],
            Some("call_2"),
            None,
        );
        assert!(
            none.starts_with("match: 0 of 1 Todo(s) match \"missing\"\n- [ ] 1. write the tool\n"),
            "{none}"
        );
    }

    #[test]
    fn a_malformed_call_does_not_inherit_the_previous_query_match_line() {
        let history = vec![
            todo_call_with_id("call_1", &add("render the panel")),
            todo_call_with_id("call_2", r#"{"action":"list","query":"panel"}"#),
            todo_call_with_id("call_3", r#"{"action":"nope"}"#),
        ];
        let text = tool_result_text(&history, Some("call_3"), Some("unknown action"));
        assert!(text.starts_with("error: unknown action\n"), "{text}");
        assert!(!text.contains("match:"), "{text}");
        assert!(text.contains("- [ ] 1. render the panel"), "{text}");
        assert!(text.contains("\nnext: "), "{text}");
    }

    #[test]
    fn a_tool_result_marks_replay_and_validation_failures_as_unsuccessful() {
        let history = vec![
            todo_call_with_id("call_1", &add("write the tool")),
            todo_call_with_id("call_2", r#"{"action":"delete","id":9}"#),
        ];
        let good = tool_result(&history, Some("call_1"), None);
        assert!(good.ok);
        assert!(good.text.contains("\nnext: "));

        let failed = tool_result(&history, Some("call_2"), None);
        assert!(!failed.ok);
        assert!(
            failed.text.starts_with("error: unknown Todo id 9\n"),
            "{}",
            failed.text
        );

        let validation = tool_result(&history, Some("call_1"), Some("bad arguments"));
        assert!(!validation.ok);
        assert!(
            validation.text.starts_with("error: bad arguments\n"),
            "{}",
            validation.text
        );
    }

    #[test]
    fn a_history_without_a_checkpoint_replays_from_empty() {
        let history = vec![
            AgentMessage::text(Role::User, "start"),
            todo_call(&add("one")),
            todo_call(&add("two")),
        ];
        assert_eq!(replay(&history).items.len(), 2);
    }

    #[test]
    fn replay_starts_at_the_snapshot_and_skips_the_kept_tail() {
        // A compaction wrote the full state at compaction time ("one" and
        // "two"); the Kept tail still physically carries those two `add`
        // calls. Replaying them again would duplicate both entries.
        let snapshot = replay(&[todo_call(&add("one")), todo_call(&add("two"))]);
        let history = vec![
            checkpoint(snapshot, 2),
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(&add("three")),
        ];
        let list = replay(&history);
        assert_eq!(
            list.items
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two", "three"]
        );
        assert_eq!(list.next_id, 4);
    }

    #[test]
    fn a_legacy_checkpoint_without_a_snapshot_starts_empty() {
        let legacy = AgentMessage::CompactSummary {
            summary: "## Goal\nold".into(),
            tokens_before: 10,
            previous_summary: None,
            kept_count: 0,
            todo_snapshot: None,
        };
        let history = vec![legacy, todo_call(&add("after"))];
        let list = replay(&history);
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].id, 1);
    }

    #[test]
    fn repeated_compactions_inherit_the_snapshot() {
        let first = replay(&[todo_call(&add("one")), todo_call(&add("two"))]);
        let live = vec![
            checkpoint(first, 2),
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(r#"{"action":"delete","id":1}"#),
        ];
        let second = replay(&live);
        assert_eq!(second.items.len(), 1);
        assert_eq!(second.next_id, 3);
        // The new checkpoint starts at `second`; its Kept tail is skipped.
        let resumed = vec![
            checkpoint(second, 3),
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(r#"{"action":"delete","id":1}"#),
            todo_call(&add("fourth")),
        ];
        let list = replay(&resumed);
        assert_eq!(
            list.items.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(list.next_id, 4);
    }

    #[test]
    fn save_persists_the_next_id_beyond_deleted_items() {
        let live = vec![
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(&add("three")),
            todo_call(r#"{"action":"delete","id":3}"#),
        ];
        let snapshot = save(&live);
        assert_eq!(snapshot.items.len(), 2);
        // The deleted id 3 must never be handed out again.
        assert_eq!(snapshot.next_id, 4);
    }

    #[test]
    fn restore_starts_from_the_saved_next_id_and_replays_new_calls() {
        let snapshot = TodoList {
            items: vec![Todo {
                id: 1,
                title: "kept".into(),
                status: TodoStatus::InProgress,
            }],
            next_id: 7,
        };
        let newer = vec![todo_call(&add("after resume"))];
        let list = restore(Some(&snapshot), &newer);
        assert_eq!(list.items.len(), 2);
        assert_eq!(list.items[1].id, 7);
        assert_eq!(list.next_id, 8);
    }

    #[test]
    fn save_then_restore_round_trips_items_and_next_id() {
        let live = vec![
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(r#"{"action":"update","id":1,"status":"completed"}"#),
            todo_call(r#"{"action":"delete","id":2}"#),
        ];
        let snapshot = save(&live);
        assert_eq!(restore(Some(&snapshot), &[]), snapshot);
        // A resumed log is `[checkpoint] [Kept tail] [new messages]`.
        let mut resumed = vec![checkpoint(snapshot.clone(), live.len())];
        resumed.extend(live.iter().cloned());
        resumed.push(todo_call(&add("three")));
        let list = replay(&resumed);
        assert_eq!(
            list.items.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(list.items[1].title, "three");
        assert_eq!(list.next_id, 4);
    }

    #[test]
    fn restore_without_a_snapshot_replays_from_empty() {
        let messages = vec![todo_call(&add("one")), todo_call(&add("two"))];
        assert_eq!(restore(None, &messages), replay(&messages));
        assert_eq!(restore(None, &[]), TodoList::default());
    }

    #[test]
    fn save_after_a_second_compaction_inherits_the_snapshot() {
        let first = save(&[todo_call(&add("one")), todo_call(&add("two"))]);
        let live = vec![
            checkpoint(first, 2),
            todo_call(&add("one")),
            todo_call(&add("two")),
            todo_call(r#"{"action":"delete","id":2}"#),
        ];
        let second = save(&live);
        assert_eq!(
            second.items.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(second.next_id, 3);
    }

    #[test]
    fn the_projection_is_the_only_derivation_exit_for_the_panels() {
        fn set_status(id: u64, status: &str) -> String {
            serde_json::json!({"action": "update", "id": id, "status": status}).to_string()
        }
        fn delete(id: u64) -> String {
            serde_json::json!({"action": "delete", "id": id}).to_string()
        }
        fn adds(count: u64) -> Vec<String> {
            (1..=count).map(|id| add(&format!("task{id}"))).collect()
        }

        struct Case {
            name: &'static str,
            args: Vec<String>,
            rows: Vec<(u64, &'static str, TodoStatus)>,
            total: usize,
            done: usize,
        }
        let mut no_progress = adds(9);
        no_progress.push(set_status(1, "completed"));
        let mut one_progress = adds(9);
        one_progress.push(set_status(3, "in_progress"));
        let mut late_progress = adds(9);
        late_progress.push(set_status(7, "in_progress"));
        let mut two_progress = adds(9);
        two_progress.push(set_status(2, "in_progress"));
        two_progress.push(set_status(6, "in_progress"));
        let mut eight_progress = adds(8);
        for id in 1..=8 {
            eight_progress.push(set_status(id, "in_progress"));
        }
        let mut cleared = adds(3);
        cleared.push(delete(1));
        cleared.push(delete(2));
        cleared.push(delete(3));

        let cases = vec![
            Case {
                name: "an empty history hides the panel",
                args: vec![],
                rows: vec![],
                total: 0,
                done: 0,
            },
            Case {
                name: "a short list keeps every row and all three literal markers",
                args: vec![
                    add("task1"),
                    add("task2"),
                    add("task3"),
                    set_status(2, "in_progress"),
                    set_status(3, "completed"),
                ],
                rows: vec![
                    (1, "- [ ]", TodoStatus::Pending),
                    (2, "- [*]", TodoStatus::InProgress),
                    (3, "- [x]", TodoStatus::Completed),
                ],
                total: 3,
                done: 1,
            },
            Case {
                name: "no in_progress shows the last five but counts the whole list",
                args: no_progress,
                rows: vec![
                    (5, "- [ ]", TodoStatus::Pending),
                    (6, "- [ ]", TodoStatus::Pending),
                    (7, "- [ ]", TodoStatus::Pending),
                    (8, "- [ ]", TodoStatus::Pending),
                    (9, "- [ ]", TodoStatus::Pending),
                ],
                total: 9,
                done: 1,
            },
            Case {
                name: "an anchored in_progress keeps one row of context above it",
                args: one_progress,
                rows: vec![
                    (2, "- [ ]", TodoStatus::Pending),
                    (3, "- [*]", TodoStatus::InProgress),
                    (4, "- [ ]", TodoStatus::Pending),
                    (5, "- [ ]", TodoStatus::Pending),
                    (6, "- [ ]", TodoStatus::Pending),
                ],
                total: 9,
                done: 0,
            },
            Case {
                name: "a late in_progress clamps to the tail and stays visible",
                args: late_progress,
                rows: vec![
                    (5, "- [ ]", TodoStatus::Pending),
                    (6, "- [ ]", TodoStatus::Pending),
                    (7, "- [*]", TodoStatus::InProgress),
                    (8, "- [ ]", TodoStatus::Pending),
                    (9, "- [ ]", TodoStatus::Pending),
                ],
                total: 9,
                done: 0,
            },
            Case {
                name: "two in_progress rows stay visible when the span fits",
                args: two_progress,
                rows: vec![
                    (2, "- [*]", TodoStatus::InProgress),
                    (3, "- [ ]", TodoStatus::Pending),
                    (4, "- [ ]", TodoStatus::Pending),
                    (5, "- [ ]", TodoStatus::Pending),
                    (6, "- [*]", TodoStatus::InProgress),
                ],
                total: 9,
                done: 0,
            },
            Case {
                name: "more than five in_progress shows the first five",
                args: eight_progress,
                rows: (1..=5)
                    .map(|id| (id, "- [*]", TodoStatus::InProgress))
                    .collect(),
                total: 8,
                done: 0,
            },
            Case {
                name: "clearing the list recomputes an empty projection",
                args: cleared,
                rows: vec![],
                total: 0,
                done: 0,
            },
        ];

        for case in cases {
            let messages: Vec<AgentMessage> =
                case.args.iter().map(|args| todo_call(args)).collect();
            let projection = project(&messages);
            let actual: Vec<(u64, String, TodoStatus)> = projection
                .rows
                .iter()
                .map(|row| (row.id, row.mark.clone(), row.status))
                .collect();
            let expected: Vec<(u64, String, TodoStatus)> = case
                .rows
                .iter()
                .map(|(id, mark, status)| (*id, (*mark).to_string(), *status))
                .collect();
            assert_eq!(actual, expected, "case: {}", case.name);
            assert_eq!(projection.total, case.total, "case: {}", case.name);
            assert_eq!(projection.done, case.done, "case: {}", case.name);
            for row in &projection.rows {
                assert_eq!(row.title, format!("task{}", row.id), "case: {}", case.name);
            }
        }
    }

    #[test]
    fn the_projection_is_recomputed_and_never_carries_a_previous_call() {
        let full: Vec<AgentMessage> = vec![
            todo_call(&add("first")),
            todo_call(&add("second")),
            todo_call(r#"{"action":"update","id":2,"status":"completed"}"#),
        ];
        assert_eq!(project(&full).total, 2);
        assert_eq!(project(&full).done, 1);
        assert!(project(&[]).rows.is_empty());
        assert_eq!(project(&[]).total, 0);
    }
}
