//! Governance: loop maintenance before every provider request (ADR-0038 D1).
//!
//! The repairs and trims run at the kernel's `pre_chat` boundary — before
//! **each** provider request, including the iterations added by a tool batch —
//! so a model never sees an orphan tool result, a call with no result, a stale
//! oversized result, or a history past the window budget. Every limit is a
//! function of one [`PressureAnchor`] (the window plus its chars/token
//! calibration); there is no second independent budget.
//!
//! The operations are pure over [`AgentMessage`] histories, so a host can run
//! them over its own history without the Engine. [`governance_pre_chat`] is the
//! ready-made hook that runs the same sequence at the loop boundary. Nothing
//! here reads compaction state, so the code preset's checkpoint compaction and
//! this bot-side maintenance never share state (ADR-0038 D5).

use std::collections::HashSet;
use std::sync::Arc;

use slimcode_core::agent::{HookAction, PreChat, RunState};

use crate::AgentMessage;

/// The single window anchor all governance limits derive from. `window_tokens`
/// is the provider's context window; `char_per_token_ratio` calibrates the
/// char budgets against that same window (the observed ratio a bot session
/// records in its meta sidecar).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressureAnchor {
    pub window_tokens: usize,
    pub char_per_token_ratio: f64,
}

impl PressureAnchor {
    /// Anchor with the default chars-per-token ratio (3.0).
    pub fn new(window_tokens: usize) -> Self {
        Self::with_ratio(window_tokens, 3.0)
    }

    /// Anchor with an explicitly calibrated ratio. A non-positive ratio falls
    /// back to the default so the char budgets never collapse to zero.
    pub fn with_ratio(window_tokens: usize, char_per_token_ratio: f64) -> Self {
        Self {
            window_tokens,
            char_per_token_ratio: if char_per_token_ratio.is_finite() && char_per_token_ratio > 0.0
            {
                char_per_token_ratio
            } else {
                3.0
            },
        }
    }

    /// Derive every governance limit from this anchor.
    pub fn limits(&self) -> PressureLimits {
        PressureLimits::derive(self.window_tokens, self.char_per_token_ratio)
    }
}

/// Every limit governance applies, all derived from one window anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressureLimits {
    /// Prompt tokens above which the bot turn-end consolidation fires.
    pub consolidate_trigger_tokens: usize,
    /// Prompt tokens consolidation trims down to.
    pub consolidate_target_tokens: usize,
    /// Most recent tool results left intact by microcompact (one per 8k tokens).
    pub keep_recent_tool_results: usize,
    /// Char cap for a single tool result before head/tail truncation.
    pub single_tool_result_chars: usize,
    /// Preview chars kept for a result persisted to disk.
    pub persisted_preview_chars: usize,
    /// Char budget for a consolidation summary.
    pub summary_max_chars: usize,
    /// Max messages a governed history may hold.
    pub max_messages: usize,
}

impl PressureLimits {
    /// Derive all limits from the window and its chars/token calibration. Each
    /// figure is a fixed fraction of the one anchor, so a host changing the
    /// window changes all of them together and cannot tune one in isolation.
    pub fn derive(window_tokens: usize, char_per_token_ratio: f64) -> Self {
        let ratio = if char_per_token_ratio.is_finite() && char_per_token_ratio > 0.0 {
            char_per_token_ratio
        } else {
            3.0
        };
        let char_budget = window_tokens as f64 * ratio;
        let chars = |fraction: f64| -> usize { (char_budget * fraction) as usize };
        Self {
            consolidate_trigger_tokens: window_tokens * 80 / 100,
            consolidate_target_tokens: window_tokens * 50 / 100,
            keep_recent_tool_results: (window_tokens / 8_000).max(1),
            single_tool_result_chars: chars(0.02),
            persisted_preview_chars: chars(0.005),
            summary_max_chars: chars(0.01),
            max_messages: (window_tokens / 200).max(4),
        }
    }
}

/// Drop tool results whose `tool_call_id` has no matching assistant tool call.
/// A result without a call is the "orphan" half of a dangling tool batch.
pub fn drop_orphan_tool_results(messages: &mut Vec<AgentMessage>) {
    let called: HashSet<String> = messages
        .iter()
        .flat_map(|message| message.tool_calls())
        .map(|call| call.id.clone())
        .collect();
    messages.retain(|message| message.tool_call_id().is_none_or(|id| called.contains(id)));
}

/// Backfill a `Error: interrupted` tool result for every assistant tool call
/// that has no result. A skip still yields a paired result, because every
/// `tool_call` must be answered on the next provider request.
#[allow(clippy::ptr_arg)] // rebuilds the vector so paired results can be inserted
pub fn backfill_missing_tool_results(messages: &mut Vec<AgentMessage>) {
    let answered: HashSet<String> = messages
        .iter()
        .filter_map(|message| message.tool_call_id().map(str::to_string))
        .collect();
    let mut out = Vec::with_capacity(messages.len());
    for message in messages.drain(..) {
        let calls = message.tool_calls().to_vec();
        out.push(message);
        for call in calls {
            if !answered.contains(&call.id) {
                out.push(AgentMessage::tool_result(
                    &call.id,
                    "Error: interrupted tool call",
                ));
            }
        }
    }
    *messages = out;
}

/// Replace stale tool results with a persisted-path placeholder, keeping the
/// most recent [`PressureLimits::keep_recent_tool_results`] results intact.
/// `persist` is the host seam: it receives the tool call id and the full result
/// and returns `Some(reference)` when the result was persisted (the model then
/// sees a placeholder naming that reference) or `None` to leave the result
/// untouched (no persistence seam configured, or the write failed). Already-
/// persisted placeholders are left alone, so this is idempotent.
pub fn microcompact(
    messages: &mut [AgentMessage],
    limits: PressureLimits,
    persist: &mut dyn FnMut(&str, &str) -> Option<String>,
) {
    let total = messages
        .iter()
        .filter(|message| message.tool_call_id().is_some())
        .count();
    let mut seen = 0usize;
    for message in messages.iter_mut() {
        let Some(tool_call_id) = message.tool_call_id().map(str::to_string) else {
            continue;
        };
        seen += 1;
        if seen + limits.keep_recent_tool_results > total {
            continue;
        }
        let text = message.text_content();
        if text.contains("[tool result persisted to ") || text.contains("[tool output persisted]") {
            continue;
        }
        let Some(reference) = persist(&tool_call_id, &text) else {
            continue;
        };
        if let Some(llm) = message.llm_mut() {
            llm.parts = vec![crate::Part::Text {
                text: format!("[tool result persisted to {reference}]"),
            }];
        }
    }
}

/// Head/tail truncate oversized tool results to
/// [`PressureLimits::single_tool_result_chars`]. Results already carrying the
/// truncation marker are left alone, making the budget idempotent.
pub fn apply_tool_result_budget(messages: &mut [AgentMessage], limits: PressureLimits) {
    let cap = limits.single_tool_result_chars;
    if cap == 0 {
        return;
    }
    for message in messages.iter_mut() {
        if message.tool_call_id().is_none() {
            continue;
        }
        let text = message.text_content();
        if text.contains("[... truncated ")
            || text.contains("[tool result persisted to ")
            || text.contains("[tool output persisted]")
            || text.chars().count() <= cap
        {
            continue;
        }
        let chars = text.chars().count();
        let marker = format!("[truncated+{}]", chars - cap);
        let available = cap.saturating_sub(marker.chars().count());
        let (head, tail) = if available == 0 {
            (cap, 0)
        } else {
            (available / 2, available - available / 2)
        };
        let (head_text, tail_text) = crate::tool_result::split_head_tail(&text, head, tail);
        let truncated = format!("{head_text}{marker}{tail_text}");
        if let Some(llm) = message.llm_mut() {
            llm.parts = vec![crate::Part::Text { text: truncated }];
        }
    }
}

/// Cap the history at [`PressureLimits::max_messages`] messages, dropping the
/// oldest whole assistant/tool groups so a kept tool result never loses the
/// call it answers.
#[allow(clippy::ptr_arg)] // rebuilds the vector from whole assistant/tool groups
pub fn snip_messages(messages: &mut Vec<AgentMessage>, limits: PressureLimits) {
    if messages.len() <= limits.max_messages {
        return;
    }
    let mut groups: Vec<Vec<AgentMessage>> = Vec::new();
    let mut current: Vec<AgentMessage> = Vec::new();
    for message in messages.drain(..) {
        if message.tool_call_id().is_some() {
            current.push(message);
        } else {
            if !current.is_empty() {
                groups.push(std::mem::take(&mut current));
            }
            current.push(message);
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }
    let mut kept: Vec<Vec<AgentMessage>> = Vec::new();
    let mut count = 0usize;
    for group in groups.into_iter().rev() {
        if count + group.len() > limits.max_messages {
            break;
        }
        count += group.len();
        kept.push(group);
    }
    kept.reverse();
    *messages = kept.into_iter().flatten().collect();
}

/// Run the full governance sequence: repair the dangling halves, compact and
/// budget tool results, snip the history, then repair again (snipping can cut
/// a call away from its result).
pub fn govern(
    messages: &mut Vec<AgentMessage>,
    anchor: &PressureAnchor,
    persist: &mut dyn FnMut(&str, &str) -> Option<String>,
) {
    let limits = anchor.limits();
    drop_orphan_tool_results(messages);
    backfill_missing_tool_results(messages);
    microcompact(messages, limits, persist);
    apply_tool_result_budget(messages, limits);
    snip_messages(messages, limits);
    drop_orphan_tool_results(messages);
    backfill_missing_tool_results(messages);
}

/// The host persistence seam microcompact calls: given `(tool_call_id, content)`,
/// return `Some(reference)` when the full result was persisted, or `None` to
/// leave the stale result untouched.
pub type GovernancePersist = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// The `pre_chat` hook that runs [`govern`] over the live history before every
/// provider request. The persistence callback is host-supplied and shared
/// across requests; returning `None` leaves a stale result untouched (a host
/// with no persistence seam should not claim a path that does not exist).
pub fn governance_pre_chat(anchor: PressureAnchor, persist: GovernancePersist) -> PreChat<'static> {
    PreChat(Box::new(move |_spec, state: &mut RunState| {
        govern(&mut state.messages, &anchor, &mut |call_id, content| {
            persist(call_id, content)
        });
        Ok(HookAction::Continue)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_stable_for_a_zero_window() {
        let limits = PressureAnchor::new(0).limits();
        assert_eq!(limits.consolidate_trigger_tokens, 0);
        assert_eq!(limits.single_tool_result_chars, 0);
        assert_eq!(limits.keep_recent_tool_results, 1);
    }
}
