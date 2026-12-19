//! `slimcode_session_chat` — the multimodal turn entry (ADR-0035 / ADR-0037 D1).
//!
//! A host sends one user message as a JSON array of `Part` objects in the SDK
//! serde shape (`{"type":"text","text":"…"}` / `{"type":"image","data_url":"…"}`),
//! so the same decoder serves message events and the JSONL log. The array is
//! parsed with the SDK's public `Part` type and forwarded verbatim: no FFI
//! mime/base64 validation and no rewriting of `data_url`. Empty / all-empty-text
//! arrays are rejected by the SDK, not by a second FFI validation layer.
//!
//! Return codes and `last_error` conventions mirror `slimcode_session_prompt`.

use std::ffi::{c_char, c_void};

use slimcode_sdk::Part;

use crate::abi::result::turn_result;
use crate::{catch_panic, error, handle};

/// `int32_t slimcode_session_chat(void* session, const char* parts_json)`.
///
/// Runs one whole turn on the calling thread. `0` = the turn ended under
/// control (a guardrail stop also returns 0, with the exact reason on the
/// `turn_finished` event), `1` = Cancelled (not an error; `last_error` stays
/// empty), `-1` = invalid / disposed handle,
/// a `NULL` or non-UTF-8 `parts_json`, malformed JSON, an empty or all-empty-text
/// part array, a concurrent turn, or a provider / tool failure (the reason is
/// in `last_error`).
///
/// # Safety
///
/// `session` must be a handle from `slimcode_session_create` that has not been
/// disposed; `parts_json` must be a NUL-terminated UTF-8 C string that stays
/// valid for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slimcode_session_chat(
    session: *mut c_void,
    parts_json: *const c_char,
) -> i32 {
    error::clear();
    catch_panic(-1, || {
        let Some(handle) = handle::lookup(session) else {
            error::set("invalid or disposed session handle");
            return -1;
        };
        let Some(json) = (unsafe { crate::str_from_c(parts_json) }) else {
            error::set("parts_json must be a non-NULL UTF-8 C string");
            return -1;
        };
        let parts: Vec<Part> = match serde_json::from_str(json) {
            Ok(parts) => parts,
            Err(e) => {
                error::set(format!("invalid parts JSON: {e}"));
                return -1;
            }
        };
        turn_result(handle.session().chat(parts))
    })
}
