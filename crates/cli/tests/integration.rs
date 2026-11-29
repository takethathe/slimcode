//! One integration-test binary for the whole crate.
//!
//! `cargo test` links one executable per file under `tests/`, and each freshly
//! linked executable pays a first-exec assessment on macOS before it may run.
//! Registering the files as modules of this single `integration` target keeps
//! one binary (and one assessment, one link) per crate.
//!
//! Add a new file here as `#[path = "<file>.rs"] mod <name>;` — the crate sets
//! `autotests = false`, so a file that is not listed never runs.

#[path = "architecture.rs"]
mod architecture;

#[path = "tui_smoke.rs"]
mod tui_smoke;
