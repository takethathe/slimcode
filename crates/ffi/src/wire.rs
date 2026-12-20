//! The FFI-owned flat event wire contract (spec D3, ticket 02).
//!
//! Every [`SdkEvent`] becomes one flat JSON object with a `kind` field, ready
//! for a host `switch (event.kind)`, exactly as `include/slimcode.h` documents
//! them. The mapping is exhaustive by construction — no `_` arm over
//! [`SdkEvent`] or [`DisplayItem`] — so a new display variant is a compile
//! error here instead of a silently dropped event (spec user story 41: a new
//! `DisplayItem` variant must make a test notice at once that the wire
//! contract was not updated).
//!
//! Payloads reuse the SDK's own serde shapes where spec D3 pinned them:
//! `message` is the persisted session-log shape ([`AgentMessage`]), `usage` is
//! the derived [`TokenUsage`] serialization (so an endpoint that omitted
//! `prompt_tokens_details` yields `"prompt_tokens_details":null`, never a
//! normalized zero object), and the stop kinds carry the snake_case
//! [`StopReason`].

use serde::Serialize;
use slimcode_sdk::{AgentMessage, DisplayItem, EventExtensions, SdkEvent, StopReason, TokenUsage};

/// One event as the flat JSON object `include/slimcode.h` documents.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireEvent {
    /// A new turn of the agent loop started.
    Turn { turn: usize },
    /// A streamed reasoning (thinking) fragment.
    Reasoning { text: String },
    /// A streamed assistant text fragment.
    Text { text: String },
    /// A tool invocation started, with the raw JSON arguments string.
    ToolStart {
        tool_call_id: String,
        name: String,
        arguments: String,
    },
    /// A tool finished; `ok` distinguishes success from failure.
    ToolResult {
        tool_call_id: String,
        name: String,
        ok: bool,
        result: String,
    },
    /// The run ended (`completed` / `cancelled`).
    Stop { reason: StopReason },
    /// The request's token usage.
    Usage { usage: TokenUsage },
    /// A message entered history; the user prompt and tool results carry
    /// `usage: null`, assistant replies the request's usage.
    Message {
        message: AgentMessage,
        usage: Option<TokenUsage>,
    },
    /// The authoritative end of one prompt.
    TurnFinished { stop_reason: StopReason },
    /// A compaction replaced part of the history.
    Compacted { before: usize, after: usize },
    /// The run began. The new semantic lifecycle kinds are additive; the
    /// existing display `tool_result` keeps its own kind, so the semantic
    /// `SdkEvent::ToolResult` is `tool_result_event` here.
    TaskStarted {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
    },
    TaskCompleted {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        stop_reason: StopReason,
    },
    TaskFailed {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        error: String,
    },
    PreIteration {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        iteration: usize,
    },
    PostIteration {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        iteration: usize,
    },
    AssistantMessage {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        message: AgentMessage,
        usage: Option<TokenUsage>,
    },
    ToolCall {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        tool_call_id: String,
        name: String,
        arguments: String,
    },
    ToolResultEvent {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        tool_call_id: String,
        name: String,
        ok: bool,
        result: String,
    },
    ApprovalRedeemed {
        run_id: String,
        turn_kind: &'static str,
        extensions: EventExtensions,
        approval_id: String,
    },
}

impl From<&SdkEvent> for WireEvent {
    fn from(event: &SdkEvent) -> Self {
        match event {
            SdkEvent::Display(item) => Self::from(item),
            SdkEvent::Message { message, usage } => WireEvent::Message {
                message: message.clone(),
                usage: *usage,
            },
            SdkEvent::TurnFinished { stop_reason } => WireEvent::TurnFinished {
                stop_reason: stop_reason.clone(),
            },
            SdkEvent::Compacted { before, after } => WireEvent::Compacted {
                before: *before,
                after: *after,
            },
            SdkEvent::TaskStarted { meta } => WireEvent::TaskStarted {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
            },
            SdkEvent::TaskCompleted { meta, stop_reason } => WireEvent::TaskCompleted {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                stop_reason: stop_reason.clone(),
            },
            SdkEvent::TaskFailed { meta, error } => WireEvent::TaskFailed {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                error: error.clone(),
            },
            SdkEvent::PreIteration { meta, iteration } => WireEvent::PreIteration {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                iteration: *iteration,
            },
            SdkEvent::PostIteration { meta, iteration } => WireEvent::PostIteration {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                iteration: *iteration,
            },
            SdkEvent::AssistantMessage {
                meta,
                message,
                usage,
            } => WireEvent::AssistantMessage {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                message: message.clone(),
                usage: *usage,
            },
            SdkEvent::ToolCall {
                meta,
                tool_call_id,
                name,
                arguments,
            } => WireEvent::ToolCall {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            },
            SdkEvent::ToolResult {
                meta,
                tool_call_id,
                name,
                ok,
                result,
            } => WireEvent::ToolResultEvent {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                ok: *ok,
                result: result.clone(),
            },
            SdkEvent::ApprovalRedeemed { meta, approval_id } => WireEvent::ApprovalRedeemed {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                approval_id: approval_id.clone(),
            },
        }
    }
}

impl From<&DisplayItem> for WireEvent {
    fn from(item: &DisplayItem) -> Self {
        // Exhaustive on purpose: a new `DisplayItem` variant must break this
        // build so the wire contract (and the header) gets updated with it.
        match item {
            DisplayItem::Turn { turn } => WireEvent::Turn { turn: *turn },
            DisplayItem::Reasoning(text) => WireEvent::Reasoning { text: text.clone() },
            DisplayItem::Text(text) => WireEvent::Text { text: text.clone() },
            DisplayItem::ToolStart {
                tool_call_id,
                name,
                arguments,
            } => WireEvent::ToolStart {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            },
            DisplayItem::ToolResult {
                tool_call_id,
                name,
                ok,
                result,
            } => WireEvent::ToolResult {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                ok: *ok,
                result: result.clone(),
            },
            DisplayItem::Stop(reason) => WireEvent::Stop {
                reason: reason.clone(),
            },
            DisplayItem::Usage(usage) => WireEvent::Usage { usage: *usage },
        }
    }
}

/// Encode one SDK event as the flat JSON string the handle's queue carries.
///
/// The `Result` keeps the queue's listener path panic-free; the flat shapes
/// have no serialization failure mode (no non-string map keys, no fallible
/// custom impls), so `Err` is unreachable in practice.
pub fn encode(event: &SdkEvent) -> Result<String, serde_json::Error> {
    serde_json::to_string(&WireEvent::from(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slimcode_sdk::{AgentMessage, EventExtensions, EventMeta, Role, TurnKind};

    fn meta() -> EventMeta {
        EventMeta {
            run_id: "run-1".to_string(),
            turn_kind: TurnKind::Unattended,
            extensions: EventExtensions::from([("owner".to_string(), "bot-1".to_string())]),
        }
    }

    fn json(event: &SdkEvent) -> serde_json::Value {
        serde_json::from_str(&encode(event).expect("encode lifecycle event")).expect("wire JSON")
    }

    #[test]
    fn every_lifecycle_variant_has_a_distinct_additive_kind() {
        let cases: Vec<(SdkEvent, &str)> = vec![
            (SdkEvent::TaskStarted { meta: meta() }, "task_started"),
            (
                SdkEvent::TaskCompleted {
                    meta: meta(),
                    stop_reason: StopReason::Completed,
                },
                "task_completed",
            ),
            (
                SdkEvent::TaskFailed {
                    meta: meta(),
                    error: "boom".to_string(),
                },
                "task_failed",
            ),
            (
                SdkEvent::PreIteration {
                    meta: meta(),
                    iteration: 1,
                },
                "pre_iteration",
            ),
            (
                SdkEvent::PostIteration {
                    meta: meta(),
                    iteration: 2,
                },
                "post_iteration",
            ),
            (
                SdkEvent::AssistantMessage {
                    meta: meta(),
                    message: AgentMessage::text(Role::Assistant, "hello"),
                    usage: None,
                },
                "assistant_message",
            ),
            (
                SdkEvent::ToolCall {
                    meta: meta(),
                    tool_call_id: "call_1".to_string(),
                    name: "read".to_string(),
                    arguments: "{}".to_string(),
                },
                "tool_call",
            ),
            (
                SdkEvent::ToolResult {
                    meta: meta(),
                    tool_call_id: "call_1".to_string(),
                    name: "read".to_string(),
                    ok: true,
                    result: "body".to_string(),
                },
                "tool_result_event",
            ),
            (
                SdkEvent::ApprovalRedeemed {
                    meta: meta(),
                    approval_id: "approval-1".to_string(),
                },
                "approval_redeemed",
            ),
        ];
        let mut kinds = Vec::new();
        for (event, expected) in cases {
            let value = json(&event);
            assert_eq!(value["kind"], expected, "event: {value}");
            assert_eq!(value["run_id"], "run-1");
            assert_eq!(value["turn_kind"], "unattended");
            assert_eq!(value["extensions"]["owner"], "bot-1");
            kinds.push(value["kind"].as_str().unwrap().to_string());
        }
        kinds.sort();
        let unique: std::collections::BTreeSet<_> = kinds.into_iter().collect();
        assert_eq!(unique.len(), 9, "one distinct kind per lifecycle variant");
    }

    #[test]
    fn legacy_kinds_keep_their_flat_payloads() {
        let value = json(&SdkEvent::Display(DisplayItem::ToolResult {
            tool_call_id: "call_1".to_string(),
            name: "read".to_string(),
            ok: false,
            result: "Error: missing".to_string(),
        }));
        assert_eq!(value["kind"], "tool_result");
        assert_eq!(value["ok"], false);
        assert_eq!(value["result"], "Error: missing");
    }
}
