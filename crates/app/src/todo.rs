//! The app-layer Todo derivation seam (ADR-0032).
//!
//! The core crate owns the model and the fold (its runner needs them to build
//! tool results); this module is the boundary every frontend and the
//! compaction writer call. `save` folds a live history into the snapshot a
//! Compaction persists, `restore` rebuilds the list from that snapshot plus
//! the calls recorded after it, and `replay_todos` is the one-shot derivation
//! used by the TUI and GUI. There is deliberately no other state holder: a
//! resumed Session, the TUI and the GUI all derive the same list.

use crate::AgentMessage;

pub use slimcode_core::todo::{
    Todo, TodoAction, TodoList, TodoSnapshot, TodoStatus, WINDOW, replay, restore, save,
    window_start,
};

/// The current Todo list of a Session, derived from its Message history.
pub fn replay_todos(messages: &[AgentMessage]) -> TodoList {
    replay(messages)
}
