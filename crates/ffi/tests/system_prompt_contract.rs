//! Ticket 03: the system prompt options contract at the provider seam.
//!
//! The options JSON itself (accepted, rejected, omitted) is pinned in
//! `abi_contract.rs`; this file pins what the model then receives. Every
//! assertion reads the captured request of the existing mock endpoint, so no
//! FFI or SDK internals are touched.
//!
//! `slimcode-ffi` may not dev-depend on `slimcode-app` (`crates/cli/tests/
//! architecture.rs` reads dev-dependencies too), so the expected system text is
//! never recomputed with `ContextBuilder`: it is built from literals written
//! here — the section headings, and the `AGENTS.md` / skill markers this file
//! writes into its own fixture.

use crate::common;

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::common::{
    EXACT_PROMPT, MockServer, Options, PROJECT_MARKER, Reply, SECTIONS, SKILL_NAME, SSE_DONE,
    USER_PROMPT,
};

/// One plain-text assistant answer that closes the model's turn.
fn answer(text: &str) -> Reply {
    Reply::Sse(vec![
        common::sse_text(text, Some("stop")),
        SSE_DONE.to_string(),
    ])
}

/// Create a session from the hermetic options, pointed at `mock`, with
/// `configure`'s fields on top.
fn session(
    home: &Path,
    cwd: &Path,
    mock: &MockServer,
    configure: impl FnOnce(Options) -> Options,
) -> *mut c_void {
    let options = configure(common::options(home, cwd).base_url(&mock.base_url()));
    common::create_ok(&options.to_json())
}

/// Run one whole turn of [`USER_PROMPT`] on `handle`, failing loudly when the
/// prompt or the turn does not complete.
fn run_turn(handle: *mut c_void) {
    assert_eq!(
        common::prompt(handle, USER_PROMPT),
        0,
        "prompt failed: {:?}",
        common::last_error()
    );
    common::drain_until_turn_finished(handle);
}

/// The system message text of one captured provider request, which must be the
/// first message.
fn system_message(mock: &MockServer, index: usize) -> String {
    let messages = common::wire_messages(mock, index);
    assert_eq!(messages[0]["role"], "system", "request {index}");
    common::wire_text(&messages[0]["content"])
}

/// The user prompt is the last message of the request.
fn assert_user_prompt_last(mock: &MockServer, index: usize) {
    let messages = common::wire_messages(mock, index);
    let last = messages.last().expect("the request carries messages");
    assert_eq!(
        last["role"], "user",
        "request {index}: the user prompt stays last"
    );
    assert_eq!(
        common::wire_text(&last["content"]),
        USER_PROMPT,
        "request {index}"
    );
}

/// The three sections appear in assembly order, each with its own fixture
/// content: the project marker inside `## Project context`, the skill name
/// inside `## Skills`.
fn assert_sections_in_order(system: &str) {
    let indexes: Vec<usize> = SECTIONS
        .iter()
        .map(|section| {
            system
                .find(section)
                .unwrap_or_else(|| panic!("missing {section}: {system}"))
        })
        .collect();
    assert!(
        indexes.windows(2).all(|pair| pair[0] < pair[1]),
        "the sections are out of order ({indexes:?}): {system}"
    );
    let marker = system
        .find(PROJECT_MARKER)
        .unwrap_or_else(|| panic!("missing the project marker: {system}"));
    assert!(
        marker > indexes[1],
        "the project marker belongs to `## Project context`: {system}"
    );
    let skill = system
        .find(SKILL_NAME)
        .unwrap_or_else(|| panic!("missing the fixture skill: {system}"));
    assert!(
        skill > indexes[2],
        "the skill belongs to `## Skills`: {system}"
    );
}

/// The log records a session may carry: the mandatory `session` header plus the
/// two record kinds the store appends (`message` / `title`, ADR-0009 D4). A
/// record of any other kind is a wire-contract change, not this feature.
const LOG_RECORD_KINDS: [&str; 3] = ["session", "title", "message"];

/// The first line of [`EXACT_PROMPT`], greppable in the raw log file: the file
/// escapes the newline, so the whole text would never match even if it leaked.
fn exact_prompt_marker() -> &'static str {
    EXACT_PROMPT
        .lines()
        .next()
        .expect("the exact system prompt has a first line")
}

/// The one session log under `home` (a second log would mean the store's
/// project scoping broke).
fn single_log(home: &Path) -> PathBuf {
    let logs = common::persisted_logs(home);
    assert_eq!(logs.len(), 1, "expected exactly one session log: {logs:?}");
    logs.into_iter().next().expect("checked non-empty")
}

/// Omitting both new fields keeps the system message byte-for-byte: a session
/// that passes neither field and one that passes `system_prompt_exact: false`
/// with no prompt send the same text, and that text is the default base prompt
/// followed by Environment, project context and Skills, with the user prompt
/// last.
#[test]
fn the_default_path_is_byte_identical_with_and_without_the_explicit_false() {
    let (home, cwd) = common::skill_fixture("default-path");
    let mock = MockServer::start(vec![answer("nothing yet."), answer("nothing yet.")]);

    let omitted_options = common::options(&home, &cwd).base_url(&mock.base_url());
    let omitted_json = omitted_options.to_json();
    assert!(
        !omitted_json.contains("\"system_prompt\""),
        "the prompt field must be omitted: {omitted_json}"
    );
    let explicit_options = omitted_options.clone().system_prompt_exact(false);
    let explicit_json = explicit_options.to_json();
    assert!(
        !explicit_json.contains("\"system_prompt\""),
        "only the flag is passed, never a prompt: {explicit_json}"
    );
    assert!(
        explicit_json.contains("\"system_prompt_exact\":false"),
        "the flag is explicit: {explicit_json}"
    );

    let omitted = common::create_ok(&omitted_json);
    run_turn(omitted);
    common::dispose(omitted);

    let explicit = common::create_ok(&explicit_json);
    run_turn(explicit);
    common::dispose(explicit);

    let default_system = system_message(&mock, 0);
    assert_eq!(
        default_system,
        system_message(&mock, 1),
        "an explicit `system_prompt_exact: false` must not change a byte"
    );
    assert_sections_in_order(&default_system);
    assert_user_prompt_last(&mock, 0);
    assert_user_prompt_last(&mock, 1);
}

/// A custom base prompt without exact mode extends rather than replaces: the
/// host's text comes first, the usual three sections follow in order.
#[test]
fn a_custom_base_prompt_without_exact_mode_keeps_the_sections() {
    let (home, cwd) = common::skill_fixture("custom-base");
    let mock = MockServer::start(vec![answer("noted.")]);
    let handle = session(&home, &cwd, &mock, |options| {
        options.system_prompt(EXACT_PROMPT)
    });

    run_turn(handle);
    common::dispose(handle);

    let system = system_message(&mock, 0);
    assert!(
        system.starts_with(EXACT_PROMPT),
        "the host's base prompt comes first: {system}"
    );
    assert_sections_in_order(&system);
    assert_user_prompt_last(&mock, 0);
}

/// Exact mode with no supplied prompt sends the SDK default base prompt alone.
///
/// "The default base prompt alone" cannot be recomputed here without the app
/// crate, so it is pinned against the default path's own message: that message
/// is the same base prompt plus the sections, therefore the exact one must be
/// its byte-exact prefix and everything after it the injected sections. A JSON
/// `null` is the same absent prompt, so both exact sessions must agree.
#[test]
fn exact_mode_without_a_supplied_prompt_sends_the_base_prompt_alone() {
    let (home, cwd) = common::skill_fixture("exact-no-prompt");
    let mock = MockServer::start(vec![answer("ok."), answer("ok."), answer("ok.")]);

    let plain = session(&home, &cwd, &mock, |options| options);
    run_turn(plain);
    common::dispose(plain);

    let exact = session(&home, &cwd, &mock, |options| {
        options.system_prompt_exact(true)
    });
    run_turn(exact);
    common::dispose(exact);

    let explicit_null = session(&home, &cwd, &mock, |options| {
        options
            .system_prompt_exact(true)
            .set("system_prompt", Value::Null)
    });
    run_turn(explicit_null);
    common::dispose(explicit_null);

    let default_system = system_message(&mock, 0);
    let exact_system = system_message(&mock, 1);
    let null_system = system_message(&mock, 2);

    assert_eq!(
        exact_system, null_system,
        "an absent prompt and a JSON null are the same request"
    );
    assert!(
        !exact_system.is_empty(),
        "exact mode without a prompt still sends the SDK default base prompt"
    );
    for section in SECTIONS {
        assert!(
            !exact_system.contains(section),
            "exact mode without a prompt drops {section}: {exact_system}"
        );
    }
    let remainder = default_system
        .strip_prefix(&exact_system)
        .unwrap_or_else(|| {
            panic!(
                "the exact message is not the default path's prefix\n  exact: {exact_system:?}\n  default: {default_system:?}"
            )
        });
    assert!(
        remainder.starts_with("\n\n## Environment"),
        "everything the default path adds after the base prompt is the injected sections: {remainder:?}"
    );
    assert_sections_in_order(&default_system);
    assert_user_prompt_last(&mock, 1);
    assert_user_prompt_last(&mock, 2);
}

/// Empty, long and CJK prompt strings reach the provider unchanged in exact
/// mode: no trimming, no length cap, no escaping of the bytes the host wrote.
#[test]
fn exact_mode_passes_empty_long_and_cjk_prompts_through_verbatim() {
    let cases = [
        ("empty", String::new()),
        ("long", "long prefix ".repeat(8_000)),
        (
            "cjk",
            "你是一位长期记忆管家。请只依据档案回答。".to_string(),
        ),
    ];
    let (home, cwd) = common::skill_fixture("exact-edges");
    let mock = MockServer::start(cases.iter().map(|_| answer("ok.")).collect());

    for (index, (tag, prompt)) in cases.iter().enumerate() {
        let handle = session(&home, &cwd, &mock, |options| {
            options.system_prompt(prompt).system_prompt_exact(true)
        });
        run_turn(handle);
        common::dispose(handle);

        let system = system_message(&mock, index);
        assert_eq!(
            system, *prompt,
            "{tag}: the host's text must reach the provider verbatim"
        );
        for section in SECTIONS {
            assert!(
                !system.contains(section),
                "{tag}: exact mode must not append {section}"
            );
        }
    }
}

/// The system message is derived per turn, never stored: an exact-mode turn
/// leaves conversation records only in the log, resuming that session without
/// the prompt options gets the default message back, and resending them gets
/// the host's message back.
#[test]
fn the_prompt_is_not_persisted_and_resume_requires_resending_it() {
    let (home, cwd) = common::skill_fixture("exact-not-persisted");
    let mock = MockServer::start(vec![
        answer("Plain answer."),
        answer("Archived."),
        answer("Second answer."),
        answer("Third answer."),
    ]);
    let base_options = || common::options(&home, &cwd).base_url(&mock.base_url());

    // The reference default message for this fixture, from a session that
    // writes no log (so the resume below is compared against a fresh default
    // session, not against a recomputed string).
    let plain = common::create_ok(&base_options().persist(false).to_json());
    run_turn(plain);
    common::dispose(plain);

    let first = common::create_ok(
        &base_options()
            .system_prompt(EXACT_PROMPT)
            .system_prompt_exact(true)
            .to_json(),
    );
    let id = common::session_id(first).expect("session id");
    run_turn(first);
    common::dispose(first);

    // The log holds the conversation, and only the conversation: no record
    // carries a system role or the host's text. How many conversation records a
    // turn writes is the store's business, so only the record kinds are pinned.
    let log = single_log(&home);
    let records = common::log_records(&log);
    for record in &records {
        let kind = record["type"]
            .as_str()
            .unwrap_or_else(|| panic!("a log record has a string type: {record:#?}"));
        assert!(
            LOG_RECORD_KINDS.contains(&kind),
            "unknown log record kind {kind:?}: {record:#?}"
        );
        let role = record["message"]["role"].as_str().unwrap_or_default();
        assert_ne!(
            role, "system",
            "a stored message is conversation only, never the system message: {record:#?}"
        );
    }
    let stored_text = fs::read_to_string(&log).expect("read the log");
    for leaked in [exact_prompt_marker(), "## Environment"] {
        assert!(
            !stored_text.contains(leaked),
            "the derived system message must not reach the log: {leaked:?} in {log:?}"
        );
    }

    // Resume without the prompt options: the message reverts to the default,
    // byte-for-byte the one a fresh default session sends for this fixture.
    let resumed = common::create_ok(&base_options().session_id(&id).to_json());
    assert_eq!(common::session_id(resumed).as_deref(), Some(id.as_str()));
    run_turn(resumed);
    common::dispose(resumed);
    let resumed_system = system_message(&mock, 2);
    assert_sections_in_order(&resumed_system);
    assert_eq!(
        resumed_system,
        system_message(&mock, 0),
        "a resumed session derives the default message again; nothing was stored"
    );

    // Resend them: the host's message comes back for the resumed session.
    let resent = common::create_ok(
        &base_options()
            .session_id(&id)
            .system_prompt(EXACT_PROMPT)
            .system_prompt_exact(true)
            .to_json(),
    );
    run_turn(resent);
    common::dispose(resent);
    assert_eq!(
        system_message(&mock, 3),
        EXACT_PROMPT,
        "resending the options restores the host's system message"
    );

    // Still nothing stored, even after the prompt was supplied again.
    let records = common::log_records(&single_log(&home));
    assert!(
        records
            .iter()
            .all(|record| record["type"] != "message" || record["message"]["role"] != "system"),
        "log records: {records:#?}"
    );
    assert!(
        !fs::read_to_string(&log)
            .expect("read the log")
            .contains(exact_prompt_marker()),
        "the prompt stays out of the log after a resend"
    );
}
