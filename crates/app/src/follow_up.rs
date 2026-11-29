//! Follow-up messages: the app layer's would-stop policy (ADR-0033 D3/D4,
//! spec §4).
//!
//! A **follow-up message** is text a host queued while a turn ran that the agent
//! should answer *after* it finishes what it is doing — never in front of the
//! request it did not address. The policy — the queue plus the hook that
//! consumes it — belongs to this layer, not to the kernel or the SDK, so a bot
//! host can compose or replace it like any other preset hook.
//!
//! The queue is core's bounded [`UserMessageQueue`] under its domain name; the
//! hook is a `before_stop` phase hook (ADR-0033 D1), so a follow-up buys one
//! more iteration of the *same* turn instead of a fabricated second turn
//! boundary. The SDK wires this hook into its per-turn bundle after steering's
//! own `before_stop` adapter, so a boundary where both are pending delivers the
//! steer first (ADR-0033 D4).

use slimcode_core::agent::{BeforeStop, UserMessageQueue, drain_user_messages_before_stop};

/// The bounded queue of **follow-up messages** (ADR-0033 D3). It may also hold
/// steering text the SDK demoted at the end of a previous turn (ADR-0033 D7);
/// the hook does not care where an entry came from.
pub type FollowUpQueue = UserMessageQueue;

/// Build the `before_stop` hook that stages every queued follow-up message, in
/// push order, as a user message (ADR-0033 D3/D4).
///
/// The kernel continues the run iff the phase staged something, so an empty
/// queue is a no-op stop: the hook returns `Continue` because the staging is the
/// actual signal, and the fail-safe (a bare `Continue` stops) lives in the
/// kernel. Registered after steering's `before_stop` adapter, it delivers a
/// pending follow-up behind a pending steer at the same boundary, in one
/// further provider request.
///
/// The body is core's queue-to-`before_stop` adapter, unchanged: the app owns
/// the *policy* (this hook is registered per turn, and app decides what a
/// follow-up means), while the draining and staging belong to the kernel seam
/// both layers share.
pub fn follow_up_when_stopped(queue: FollowUpQueue) -> BeforeStop<'static> {
    drain_user_messages_before_stop(queue)
}
