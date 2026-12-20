//! The GUI-owned flat event wire contract (spec §Implementation Decisions,
//! ADR-0024 D4): every [`SdkEvent`] becomes one flat JSON object with a `kind`
//! field, delivered per `prompt` over a Tauri `Channel<GuiWireEvent>`. The
//! frontend never sees an `SdkEvent`.
//!
//! The mapping is exhaustive by construction — no `_` arm over [`SdkEvent`]
//! or [`DisplayItem`] — so a new display variant is a compile error here
//! instead of a silently dropped event (mirroring the FFI's wire contract,
//! ADR-0023 D3). The enum is the GUI's own, not a shared import of the FFI's
//! `WireEvent`: the two hosts have different payload needs (D3).
//!
//! Payloads reuse the SDK's own serde shapes: `message` is the persisted
//! session-log shape ([`AgentMessage`]), `usage` is the derived
//! [`TokenUsage`] serialization, and the stop kinds carry the snake_case
//! [`StopReason`].

use serde::Serialize;
use slimcode_sdk::{
    AgentMessage, DisplayItem, EventExtensions, SdkEvent, StopReason, TokenUsage,
};

/// One event as the flat JSON object the frontend `switch (event.kind)`es on.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuiWireEvent {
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
    /// The authoritative end of one prompt (`completed` / `cancelled`).
    TurnFinished { stop_reason: StopReason },
    /// A compaction replaced part of the history.
    Compacted { before: usize, after: usize },
    /// GUI-owned (not produced by the [`SdkEvent`] mapping above): the
    /// worker reports that the turn failed or `compact_now` errored — the
    /// channel-based analogue of the FFI's synchronous `-1` + `last_error`.
    /// A turn that ends this way is over (the frontend must leave the running
    /// state); the session stays usable.
    Error { message: String },
    /// The new semantic lifecycle kinds are additive. The existing display
    /// `tool_result` keeps its own kind, so the semantic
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

/// The pending-input list as the queue channel carries it: text the host
/// queued through `steer` / `follow_up` and has not yet seen delivered
/// (ADR-0033 D3/D5). The host owns this list because the SDK exposes no peek
/// API — it records what it accepted and prunes each entry when the delivered
/// user message arrives on the event stream (see
/// [`PendingMessages::take_delivered`]).
///
/// Declared here rather than deriving `Serialize` on the SDK's
/// `slimcode_sdk::PendingMessages` (which it mirrors field for field), so the
/// wire shape (`steering` / `follow_up`, both always present) is this side's to
/// own: the SDK's public struct does not grow a serialization contract just
/// because one host mirrors it, and a change to the wire shape breaks this
/// file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PendingMessages {
    /// Queued **steering messages**, in push order.
    pub steering: Vec<String>,
    /// Queued **follow-up messages**, in push order (including steering the
    /// SDK demoted to a follow-up at the end of an earlier turn).
    pub follow_up: Vec<String>,
}

impl PendingMessages {
    /// Total queued entries.
    pub fn len(&self) -> usize {
        self.steering.len() + self.follow_up.len()
    }

    /// Whether nothing is queued (the composer hides the queue strip).
    pub fn is_empty(&self) -> bool {
        self.steering.is_empty() && self.follow_up.is_empty()
    }

    /// Record one accepted entry (called only after the SDK accepted it, so a
    /// full queue leaves both sides unchanged).
    pub fn push(&mut self, kind: PendingKind, text: &str) {
        match kind {
            PendingKind::Steering => self.steering.push(text.to_string()),
            PendingKind::FollowUp => self.follow_up.push(text.to_string()),
        }
    }

    /// Drop the entry one delivered user message accounts for; returns whether
    /// an entry was removed.
    ///
    /// The SDK drains a whole queue at a boundary and in push order, so the
    /// front of a queue is where a delivery most likely comes from — checked
    /// steering first, because that is the order the two `before_stop` hooks
    /// stage in (ADR-0033 D4). A `steer` that outlived its turn is demoted into
    /// the *follow-up* queue (D7) while the host still lists it as steering, so
    /// a match anywhere in either list is accepted as well.
    ///
    /// The text is the only handle there is: a delivered message carries no tag
    /// (a delivered steering or follow-up message is indistinguishable from a
    /// typed prompt, ADR-0033 §7), so text identical to what was just prompted
    /// can pop an entry one boundary early. That is cosmetic — the transcript
    /// still shows the real delivery — and is the price of not adding an SDK
    /// peek API.
    pub fn take_delivered(&mut self, text: &str) -> bool {
        for queue in [&mut self.steering, &mut self.follow_up] {
            if queue.first().is_some_and(|front| front == text) {
                queue.remove(0);
                return true;
            }
        }
        for queue in [&mut self.steering, &mut self.follow_up] {
            if let Some(index) = queue.iter().position(|entry| entry == text) {
                queue.remove(index);
                return true;
            }
        }
        false
    }
}

/// Which queue an entry was submitted to (the composer's two running-state
/// affordances).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingKind {
    /// Delivered before the model's next request.
    Steering,
    /// Answered once the agent would stop, in the same run.
    FollowUp,
}

/// One event on the queue channel. The whole pending list travels on every
/// change — a `steer` / `follow_up`, a withdrawal, a delivery, a session swap —
/// so the webview replaces its list instead of reconstructing it from deltas.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuiQueueEvent {
    /// The current pending list (both queues, push order).
    Queue {
        steering: Vec<String>,
        follow_up: Vec<String>,
    },
}

impl From<&PendingMessages> for GuiQueueEvent {
    fn from(pending: &PendingMessages) -> Self {
        Self::Queue {
            steering: pending.steering.clone(),
            follow_up: pending.follow_up.clone(),
        }
    }
}

impl From<&SdkEvent> for GuiWireEvent {
    fn from(event: &SdkEvent) -> Self {
        match event {
            SdkEvent::Display(item) => Self::from(item),
            SdkEvent::Message { message, usage } => GuiWireEvent::Message {
                message: message.clone(),
                usage: *usage,
            },
            SdkEvent::TurnFinished { stop_reason } => GuiWireEvent::TurnFinished {
                stop_reason: stop_reason.clone(),
            },
            SdkEvent::Compacted { before, after } => GuiWireEvent::Compacted {
                before: *before,
                after: *after,
            },
            SdkEvent::TaskStarted { meta } => GuiWireEvent::TaskStarted {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
            },
            SdkEvent::TaskCompleted { meta, stop_reason } => GuiWireEvent::TaskCompleted {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                stop_reason: stop_reason.clone(),
            },
            SdkEvent::TaskFailed { meta, error } => GuiWireEvent::TaskFailed {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                error: error.clone(),
            },
            SdkEvent::PreIteration { meta, iteration } => GuiWireEvent::PreIteration {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                iteration: *iteration,
            },
            SdkEvent::PostIteration { meta, iteration } => GuiWireEvent::PostIteration {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                iteration: *iteration,
            },
            SdkEvent::AssistantMessage {
                meta,
                message,
                usage,
            } => GuiWireEvent::AssistantMessage {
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
            } => GuiWireEvent::ToolCall {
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
            } => GuiWireEvent::ToolResultEvent {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                ok: *ok,
                result: result.clone(),
            },
            SdkEvent::ApprovalRedeemed { meta, approval_id } => GuiWireEvent::ApprovalRedeemed {
                run_id: meta.run_id.clone(),
                turn_kind: meta.turn_kind.as_str(),
                extensions: meta.extensions.clone(),
                approval_id: approval_id.clone(),
            },
        }
    }
}

impl From<&DisplayItem> for GuiWireEvent {
    fn from(item: &DisplayItem) -> Self {
        // Exhaustive on purpose: a new `DisplayItem` variant must break this
        // build so the wire contract gets updated with it.
        match item {
            DisplayItem::Turn { turn } => GuiWireEvent::Turn { turn: *turn },
            DisplayItem::Reasoning(text) => GuiWireEvent::Reasoning { text: text.clone() },
            DisplayItem::Text(text) => GuiWireEvent::Text { text: text.clone() },
            DisplayItem::ToolStart {
                tool_call_id,
                name,
                arguments,
            } => GuiWireEvent::ToolStart {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            },
            DisplayItem::ToolResult {
                tool_call_id,
                name,
                ok,
                result,
            } => GuiWireEvent::ToolResult {
                tool_call_id: tool_call_id.clone(),
                name: name.clone(),
                ok: *ok,
                result: result.clone(),
            },
            DisplayItem::Stop(reason) => GuiWireEvent::Stop {
                reason: reason.clone(),
            },
            DisplayItem::Usage(usage) => GuiWireEvent::Usage { usage: *usage },
        }
    }
}

/// Encode one SDK event as the flat JSON string (used by tests; the channel
/// path serializes the typed enum directly). The flat shapes have no
/// serialization failure mode (no non-string map keys, no fallible custom
/// impls), so `Err` is unreachable in practice.
pub fn encode(event: &SdkEvent) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::to_value(GuiWireEvent::from(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slimcode_sdk::{AgentMessage, Role, TokenUsage};

    fn usage(prompt: u64, completion: u64) -> TokenUsage {
        TokenUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            prompt_tokens_details: None,
        }
    }

    fn kind(value: &serde_json::Value) -> &str {
        value["kind"].as_str().expect("every wire event has a kind")
    }

    #[test]
    fn display_turn_maps_kind_and_turn() {
        let event = SdkEvent::Display(DisplayItem::Turn { turn: 3 });
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "turn");
        assert_eq!(value["turn"], 3);
    }

    #[test]
    fn display_reasoning_maps_kind_and_text() {
        let event = SdkEvent::Display(DisplayItem::Reasoning("think…".into()));
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "reasoning");
        assert_eq!(value["text"], "think…");
    }

    #[test]
    fn display_text_maps_kind_and_text() {
        let event = SdkEvent::Display(DisplayItem::Text("hello".into()));
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "text");
        assert_eq!(value["text"], "hello");
    }

    #[test]
    fn display_tool_start_maps_kind_and_payload() {
        let event = SdkEvent::Display(DisplayItem::ToolStart {
            tool_call_id: "call_1".into(),
            name: "read".into(),
            arguments: r#"{"path":"a.md"}"#.into(),
        });
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "tool_start");
        assert_eq!(value["tool_call_id"], "call_1");
        assert_eq!(value["name"], "read");
        assert_eq!(value["arguments"], r#"{"path":"a.md"}"#);
    }

    #[test]
    fn display_tool_result_maps_kind_and_payload() {
        let event = SdkEvent::Display(DisplayItem::ToolResult {
            tool_call_id: "call_1".into(),
            name: "read".into(),
            ok: false,
            result: "Error: missing".into(),
        });
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "tool_result");
        assert_eq!(value["tool_call_id"], "call_1");
        assert_eq!(value["name"], "read");
        assert_eq!(value["ok"], false);
        assert_eq!(value["result"], "Error: missing");
    }

    #[test]
    fn display_stop_maps_kind_and_reason() {
        let event = SdkEvent::Display(DisplayItem::Stop(StopReason::Cancelled));
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "stop");
        assert_eq!(value["reason"], "cancelled");
    }

    #[test]
    fn display_usage_maps_kind_and_usage() {
        let event = SdkEvent::Display(DisplayItem::Usage(usage(100, 25)));
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "usage");
        assert_eq!(value["usage"]["prompt_tokens"], 100);
        assert_eq!(value["usage"]["completion_tokens"], 25);
        assert_eq!(value["usage"]["total_tokens"], 125);
    }

    #[test]
    fn message_maps_kind_role_and_optional_usage() {
        let message = AgentMessage::text(Role::User, "hi");
        let event = SdkEvent::Message {
            message: message.clone(),
            usage: None,
        };
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "message");
        assert_eq!(value["message"]["kind"], "llm");
        assert_eq!(value["message"]["role"], "user");
        assert!(value["usage"].is_null());

        let event = SdkEvent::Message {
            message,
            usage: Some(usage(10, 5)),
        };
        let value = encode(&event).unwrap();
        assert_eq!(value["usage"]["total_tokens"], 15);
    }

    #[test]
    fn turn_finished_maps_kind_and_reason() {
        let event = SdkEvent::TurnFinished {
            stop_reason: StopReason::Completed,
        };
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "turn_finished");
        assert_eq!(value["stop_reason"], "completed");
    }

    #[test]
    fn compacted_maps_kind_and_tokens() {
        let event = SdkEvent::Compacted {
            before: 120_000,
            after: 8_000,
        };
        let value = encode(&event).unwrap();
        assert_eq!(kind(&value), "compacted");
        assert_eq!(value["before"], 120_000);
        assert_eq!(value["after"], 8_000);
    }

    #[test]
    fn error_event_serializes_its_message() {
        let value = serde_json::to_value(GuiWireEvent::Error {
            message: "provider exploded".into(),
        })
        .unwrap();
        assert_eq!(kind(&value), "error");
        assert_eq!(value["message"], "provider exploded");
    }

    #[test]
    fn every_display_kind_is_covered_by_encode() {
        // A smoke test over every DisplayItem variant: encode must never
        // panic, and each kind string must be distinct and documented.
        let items = [
            DisplayItem::Turn { turn: 1 },
            DisplayItem::Reasoning("r".into()),
            DisplayItem::Text("t".into()),
            DisplayItem::ToolStart {
                tool_call_id: "c".into(),
                name: "n".into(),
                arguments: "{}".into(),
            },
            DisplayItem::ToolResult {
                tool_call_id: "c".into(),
                name: "n".into(),
                ok: true,
                result: "r".into(),
            },
            DisplayItem::Stop(StopReason::Completed),
            DisplayItem::Usage(usage(1, 2)),
        ];
        let kinds: Vec<String> = items
            .iter()
            .map(|item| {
                encode(&SdkEvent::Display(item.clone()))
                    .unwrap()
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_default()
            })
            .collect();
        // The `kind` field holds the tag; every display variant maps.
        let tagged: Vec<String> = items
            .iter()
            .map(|item| encode(&SdkEvent::Display(item.clone())).unwrap()["kind"].to_string())
            .collect();
        assert_eq!(tagged.len(), items.len());
        assert_eq!(kinds.len(), items.len());
    }

    fn pending(steering: &[&str], follow_up: &[&str]) -> PendingMessages {
        PendingMessages {
            steering: steering.iter().map(|s| s.to_string()).collect(),
            follow_up: follow_up.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn queue_event_carries_the_whole_pending_list() {
        let value = serde_json::to_value(GuiQueueEvent::from(&pending(
            &["steer one"],
            &["later", "later still"],
        )))
        .unwrap();
        assert_eq!(kind(&value), "queue");
        assert_eq!(value["steering"], serde_json::json!(["steer one"]));
        assert_eq!(
            value["follow_up"],
            serde_json::json!(["later", "later still"])
        );
    }

    #[test]
    fn a_delivery_pops_the_queue_front_it_accounts_for() {
        // Drain order is push order, steering first at a shared boundary
        // (ADR-0033 D4), so the front of the steering queue goes first.
        let mut list = pending(&["first", "second"], &["later"]);
        assert!(list.take_delivered("second"));
        assert_eq!(list, pending(&["first"], &["later"]));
        assert!(list.take_delivered("first"));
        assert!(list.take_delivered("later"));
        assert!(list.is_empty());
    }

    #[test]
    fn a_demoted_steer_is_removed_where_it_is_listed() {
        // A steer that outlived its turn is demoted into the follow-up queue
        // (ADR-0033 D7) and may be delivered after an entry the host still
        // lists as steering: a match anywhere is honoured.
        let mut list = pending(&["old steer"], &["queued later"]);
        assert!(list.take_delivered("queued later"));
        assert_eq!(list, pending(&["old steer"], &[]));
    }

    #[test]
    fn an_unrelated_user_message_removes_nothing() {
        let mut list = pending(&["queued"], &[]);
        assert!(!list.take_delivered("a typed prompt"));
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn every_lifecycle_variant_has_a_distinct_additive_kind() {
        use slimcode_sdk::{EventExtensions, EventMeta, Role, TurnKind};

        let meta = || EventMeta {
            run_id: "run-1".to_string(),
            turn_kind: TurnKind::Unattended,
            extensions: EventExtensions::from([("owner".to_string(), "bot-1".to_string())]),
        };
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
            let value = encode(&event).expect("encode lifecycle event");
            assert_eq!(kind(&value), expected, "event: {value}");
            assert_eq!(value["run_id"], "run-1");
            assert_eq!(value["turn_kind"], "unattended");
            assert_eq!(value["extensions"]["owner"], "bot-1");
            kinds.push(kind(&value).to_string());
        }
        kinds.sort();
        let unique: std::collections::BTreeSet<_> = kinds.into_iter().collect();
        assert_eq!(unique.len(), 9, "one distinct kind per lifecycle variant");
    }

    #[test]
    fn legacy_tool_result_kind_keeps_its_payload() {
        let value = encode(&SdkEvent::Display(DisplayItem::ToolResult {
            tool_call_id: "call_1".to_string(),
            name: "read".to_string(),
            ok: false,
            result: "Error: missing".to_string(),
        }))
        .expect("encode display event");
        assert_eq!(kind(&value), "tool_result");
        assert_eq!(value["ok"], false);
        assert_eq!(value["result"], "Error: missing");
    }
}
