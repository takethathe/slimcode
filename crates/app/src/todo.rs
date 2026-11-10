//! The app-layer Todo derivation seam (ADR-0032).
//!
//! The core crate owns the model and the fold (its runner needs them to build
//! tool results); this module is the boundary every frontend and the
//! compaction writer call. `save` folds a live history into the snapshot a
//! Compaction persists, `restore` rebuilds the list from that snapshot plus
//! the calls recorded after it, and `project` is the single derivation exit
//! the two Todo panels consume. There is deliberately no other state holder:
//! a resumed Session, the TUI and the GUI all derive the same value.

pub use slimcode_core::todo::{
    Todo, TodoAction, TodoList, TodoProjection, TodoProjectionRow, TodoSnapshot, TodoStatus,
    project, replay, restore, save,
};
