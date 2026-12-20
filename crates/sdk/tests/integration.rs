//! One integration-test binary for the whole crate.
//!
//! `cargo test` links one executable per file under `tests/`, and each freshly
//! linked executable pays a first-exec assessment on macOS before it may run.
//! Registering the files as modules of this single `integration` target keeps
//! one binary (and one assessment, one link) per crate.
//!
//! Add a new file here as `#[path = "<file>.rs"] mod <name>;` — the crate sets
//! `autotests = false`, so a file that is not listed never runs.
//!
//! `common` is declared here, once, so the `ENV_LOCK` inside it is a single
//! process-wide lock: with the files as separate binaries it only ever guarded
//! one binary, and the module ended up copied into each.

#[path = "common/mod.rs"]
mod common;

#[path = "approval.rs"]
mod approval;

#[path = "after_iteration_hook.rs"]
mod after_iteration_hook;

#[path = "after_turn_hook.rs"]
mod after_turn_hook;

#[path = "bot_harness.rs"]
mod bot_harness;

#[path = "bot_session_store.rs"]
mod bot_session_store;

#[path = "run_config_option.rs"]
mod run_config_option;

#[path = "async_facade.rs"]
mod async_facade;

#[path = "auto_compaction.rs"]
mod auto_compaction;

#[path = "cancellable_default_tools.rs"]
mod cancellable_default_tools;

#[path = "engine_seam.rs"]
mod engine_seam;

#[path = "equivalence_baseline.rs"]
mod equivalence_baseline;

#[path = "event_bus.rs"]
mod event_bus;

#[path = "exact_system_prompt.rs"]
mod exact_system_prompt;

#[path = "follow_up.rs"]
mod follow_up;

#[path = "in_memory_session.rs"]
mod in_memory_session;

#[path = "lifecycle_events.rs"]
mod lifecycle_events;

#[path = "memory_service.rs"]
mod memory_service;

#[path = "pending_lifecycle.rs"]
mod pending_lifecycle;

#[path = "provider_policy.rs"]
mod provider_policy;

#[path = "provider_settings.rs"]
mod provider_settings;

#[path = "persistent_session.rs"]
mod persistent_session;

#[path = "resources_and_config.rs"]
mod resources_and_config;

#[path = "session_lifecycle.rs"]
mod session_lifecycle;

#[path = "session_resume.rs"]
mod session_resume;

#[path = "steering.rs"]
mod steering;

#[path = "with_home.rs"]
mod with_home;

#[path = "part_reexport.rs"]
mod part_reexport;

#[path = "chat.rs"]
mod chat;

#[path = "frontend_services.rs"]
mod frontend_services;

#[path = "harness_small_items.rs"]
mod harness_small_items;

#[path = "subagent_reexport.rs"]
mod subagent_reexport;

#[path = "review_findings.rs"]
mod review_findings;
