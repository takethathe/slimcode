//! The one turn-result → C return-code mapping shared by every turn entry.
//!
//! The ABI keeps a deliberately small contract: `0` for a turn that ended
//! under control, `1` for cancellation, `-1` plus `last_error` for a failure.
//! A guardrail stop (`max_iterations` / `timeout`) is a control stop, so it
//! returns `0` just like a completed turn; the exact reason is carried by the
//! queued `stop` / `turn_finished` events, not by the return code.

use slimcode_sdk::StopReason;

use crate::error;

/// Map one SDK turn result to the C ABI return code, setting `last_error` on
/// the error path. Internal helper: no exported C symbol and no ABI change.
pub(crate) fn turn_result(result: Result<StopReason, String>) -> i32 {
    match result {
        Ok(StopReason::Cancelled) => 1,
        Ok(_) => 0,
        Err(message) => {
            error::set(message);
            -1
        }
    }
}
