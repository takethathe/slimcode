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

#[path = "abi_contract.rs"]
mod abi_contract;

#[path = "chat_contract.rs"]
mod chat_contract;

#[path = "compact_now.rs"]
mod compact_now;

#[path = "exact_system_prompt.rs"]
mod exact_system_prompt;

#[path = "lifecycle.rs"]
mod lifecycle;

#[path = "persistence.rs"]
mod persistence;

#[path = "session_options_contract.rs"]
mod session_options_contract;

#[path = "steering.rs"]
mod steering;

#[path = "system_override_contract.rs"]
mod system_override_contract;

#[path = "system_prompt_contract.rs"]
mod system_prompt_contract;

#[path = "tool_turn_accessors.rs"]
mod tool_turn_accessors;

#[path = "turn_stream.rs"]
mod turn_stream;
