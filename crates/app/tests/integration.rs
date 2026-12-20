//! One integration-test binary for the whole crate.
//!
//! `cargo test` links one executable per file under `tests/`, and each freshly
//! linked executable pays a first-exec assessment on macOS before it may run.
//! Registering the files as modules of this single `integration` target keeps
//! one binary (and one assessment, one link) per crate.
//!
//! Add a new file here as `#[path = "<file>.rs"] mod <name>;` — the crate sets
//! `autotests = false`, so a file that is not listed never runs.

#[path = "bot_consolidation.rs"]
mod bot_consolidation;

#[path = "bot_governance.rs"]
mod bot_governance;

#[path = "approval.rs"]
mod approval;

#[path = "bot_preset.rs"]
mod bot_preset;

#[path = "bot_preset_composition.rs"]
mod bot_preset_composition;

#[path = "bot_session_store.rs"]
mod bot_session_store;

#[path = "engine_provider_patch.rs"]
mod engine_provider_patch;

#[path = "engine_trace.rs"]
mod engine_trace;

#[path = "equivalence_baseline.rs"]
mod equivalence_baseline;

#[path = "follow_up.rs"]
mod follow_up;

#[path = "guardrails_rollback.rs"]
mod guardrails_rollback;

#[path = "harness_small_items.rs"]
mod harness_small_items;

#[path = "memory_service.rs"]
mod memory_service;

#[path = "subagent_catalog.rs"]
mod subagent_catalog;

#[path = "subagent_definition.rs"]
mod subagent_definition;

#[path = "subagent_mount.rs"]
mod subagent_mount;

#[path = "subagent_runtime.rs"]
mod subagent_runtime;
