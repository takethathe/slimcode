//! `slimcode_session_steer` / `slimcode_session_follow_up` /
//! `slimcode_session_clear_pending` — ticket 05's FFI part
//! (`05-frontend-entrypoints.md`, ADR-0033).
//!
//! The three additive symbols that let a non-Rust host use the SDK's queued
//! user input:
//!
//! * `steer` queues a **steering message** for the running turn — the text
//!   enters history before the model's next request, or at the would-stop
//!   boundary if the agent was already finishing;
//! * `follow_up` queues a **follow-up message** — consumed only when the agent
//!   would otherwise stop, so the same run takes one more iteration;
//! * `clear_pending` withdraws every undelivered entry and hands the text back.
//!
//! All three are thin wrappers in the house style (spec D4): clear
//! `last_error`, run under [`catch_panic`], look the handle up, and map the SDK
//! result onto the ABI's two shapes — `0` / a library-owned JSON string, or
//! `-1` / `NULL` plus `last_error`. None of them touches the session lock, so
//! they are callable from any thread while `prompt` is blocked in a provider or
//! tool call.
//!
//! The delivered text is an **ordinary user message**: the wire carries no tag
//! or metadata for it, so a host cannot tell a steering / follow-up message
//! from a typed prompt after the fact (pi has the same limitation, ADR-0033).
//! `tests/steering.rs` pins the delivery, and `demo/node/demo.mjs` proves the
//! three symbols over the wire against a local fake endpoint.

use std::ffi::{c_char, c_void};
use std::ptr;

use serde::Serialize;
use slimcode_sdk::AgentSession;

use crate::{catch_panic, error, handle, into_c_string, str_from_c};

/// The `clear_pending` wire payload: each queue's entries in push order.
///
/// Declared here rather than deriving `Serialize` on the SDK's
/// `PendingMessages`, so the header owns the wire shape (`steering` /
/// `follow_up`, both always present) and a change to it breaks this file.
#[derive(Debug, Serialize)]
struct PendingPayload {
    /// Withdrawn steering messages, in push order.
    steering: Vec<String>,
    /// Withdrawn follow-up messages, in push order (including steering demoted
    /// at the end of an earlier turn, which is where it waits).
    follow_up: Vec<String>,
}

/// The shared body of `steer` and `follow_up`: `0` when the SDK accepted the
/// text, `-1` plus `last_error` for a `NULL` / invalid `text`, a `NULL` /
/// unknown / disposed handle, a full queue (the SDK names its capacity) or the
/// disposed error.
///
/// # Safety
///
/// `session` must be `NULL` or a handle from `slimcode_session_create`;
/// `text` must be `NULL` or a NUL-terminated UTF-8 C string that stays valid
/// for the duration of the call.
unsafe fn queue_text(
    session: *mut c_void,
    text: *const c_char,
    push: impl Fn(&AgentSession, &str) -> Result<(), String>,
) -> i32 {
    error::clear();
    catch_panic(-1, || {
        if text.is_null() {
            error::set("text must not be NULL");
            return -1;
        }
        let Some(text) = (unsafe { str_from_c(text) }) else {
            error::set("text is not valid UTF-8");
            return -1;
        };
        let Some(handle) = handle::lookup(session) else {
            error::set("invalid or disposed session handle");
            return -1;
        };
        match push(handle.session(), text) {
            // `0` = queued. There is no "cancelled" state to report: queuing
            // never interferes with the request in flight (ADR-0033 D3).
            Ok(()) => 0,
            Err(message) => {
                error::set(message);
                -1
            }
        }
    })
}

/// `int32_t slimcode_session_steer(void* session, const char* text)`.
///
/// Queues one **steering message** for the session: it enters history as an
/// ordinary user message before the model's next request, and is picked up at
/// the would-stop boundary too, so text typed during the final answer is not
/// stranded. The request already in flight is never interrupted. Queued while
/// no turn runs, it follows the next prompt in that turn's first request.
///
/// Returns `0` when the text was queued and `-1` with `last_error` set when the
/// handle is NULL, unknown or disposed, `text` is NULL or not UTF-8, or the
/// queue is full — the error names its capacity, so nothing is dropped
/// silently.
///
/// # Safety
///
/// `session` must be a handle from `slimcode_session_create` that has not been
/// disposed; `text` must be a NUL-terminated UTF-8 C string that stays valid
/// for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slimcode_session_steer(session: *mut c_void, text: *const c_char) -> i32 {
    unsafe { queue_text(session, text, |session, text| session.steer(text)) }
}

/// `int32_t slimcode_session_follow_up(void* session, const char* text)`.
///
/// Queues one **follow-up message**: text the agent answers only after it
/// finishes what it is doing. The app layer's `before_stop` hook stages it at
/// the boundary where the model would otherwise stop, so the same run takes one
/// more iteration — no new prompt and no second turn boundary. Queued before the
/// prompt, it is answered after that turn's first answer.
///
/// Returns `0` when the text was queued and `-1` with `last_error` set for the
/// same reasons as `slimcode_session_steer` (including the full-queue error
/// that names the capacity).
///
/// # Safety
///
/// `session` must be a handle from `slimcode_session_create` that has not been
/// disposed; `text` must be a NUL-terminated UTF-8 C string that stays valid
/// for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slimcode_session_follow_up(
    session: *mut c_void,
    text: *const c_char,
) -> i32 {
    unsafe { queue_text(session, text, |session, text| session.follow_up(text)) }
}

/// `char* slimcode_session_clear_pending(void* session)`.
///
/// Withdraws every undelivered message and hands the text back as
/// `{"steering":["…"],"follow_up":["…"]}` — both arrays always present, entries
/// in push order, `follow_up` also carrying steering demoted at the end of an
/// earlier turn. Release the string with `slimcode_free_string`. Nothing
/// withdrawn is ever delivered; the messages already in history and the
/// provider request in flight are untouched, so a host may withdraw while a turn
/// runs and refill its composer with the returned text.
///
/// Returns `NULL` with `last_error` set for a NULL / unknown / disposed handle.
///
/// # Safety
///
/// `session` must be a handle from `slimcode_session_create` that has not been
/// disposed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slimcode_session_clear_pending(session: *mut c_void) -> *mut c_char {
    error::clear();
    catch_panic(ptr::null_mut(), || {
        let Some(handle) = handle::lookup(session) else {
            error::set("invalid or disposed session handle");
            return ptr::null_mut();
        };
        let pending = handle.session().clear_pending();
        let payload = PendingPayload {
            steering: pending.steering,
            follow_up: pending.follow_up,
        };
        // `Vec<String>` has no serialization failure mode; a hypothetical error
        // still surfaces as `NULL` + last_error rather than a panic.
        match serde_json::to_string(&payload) {
            Ok(json) => into_c_string(json),
            Err(e) => {
                error::set(format!("pending messages are not serializable: {e}"));
                ptr::null_mut()
            }
        }
    })
}
