//! `slimcode_session_prompt_with_system` — the per-turn Exact system prompt
//! override (ticket 02, ADR-0037 D1).
//!
//! This is an additive mirror of `slimcode_sdk::AgentSession::prompt_with_system`:
//! the SDK alone decides which sessions accept an override, and the FFI forwards
//! its result and its error verbatim. The override is used to build this turn's
//! provider requests and is never stored in Message history.

use std::ffi::{c_char, c_void};

use crate::abi::result::turn_result;
use crate::{catch_panic, error, handle};

/// `int32_t slimcode_session_prompt_with_system(void* session, const char* text, const char* system)`.
///
/// Runs one whole turn with `system` replacing the session's base system
/// message for this turn only. Return codes match `slimcode_session_prompt`:
/// `0` for a turn that ended under control (a guardrail stop also returns 0,
/// with the exact reason on the `turn_finished` event), `1` Cancelled (not an
/// error), `-1` plus `last_error` for a NULL / disposed handle, a NULL or
/// non-UTF-8 C string, a non-exact session (the SDK's own rejection), a
/// competing turn, or a provider / tool failure.
/// An empty `system` is a valid exact system message.
///
/// # Safety
///
/// `session` must be a handle from `slimcode_session_create` that has not been
/// disposed; `text` and `system` must be NUL-terminated UTF-8 C strings that
/// stay valid for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slimcode_session_prompt_with_system(
    session: *mut c_void,
    text: *const c_char,
    system: *const c_char,
) -> i32 {
    error::clear();
    catch_panic(-1, || {
        let Some(handle) = handle::lookup(session) else {
            error::set("invalid or disposed session handle");
            return -1;
        };
        let Some(text) = (unsafe { crate::str_from_c(text) }) else {
            error::set("prompt text must be a non-NULL UTF-8 C string");
            return -1;
        };
        let Some(system) = (unsafe { crate::str_from_c(system) }) else {
            error::set("system prompt must be a non-NULL UTF-8 C string");
            return -1;
        };
        turn_result(handle.session().prompt_with_system(text, system))
    })
}
