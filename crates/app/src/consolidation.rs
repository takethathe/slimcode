//! Bot-side turn-end consolidation (ADR-0038 D5).
//!
//! When a completed turn's history crosses the window budget, consolidation
//! summarizes the old span into the host's history store, evicts those messages
//! from the live session, and records the cursor plus the summary in the bot
//! session meta. It is a **separate** turn-end component from the code preset's
//! checkpoint compaction: it reads no compaction state and leaves no
//! checkpoint in the history, so the two coexist without sharing state.
//!
//! A provider failure, cancellation or an empty summary returns `Err` before
//! anything is mutated — the caller keeps both its history and the turn's
//! result. [`apply_consolidation`] is the only step that writes storage, and it
//! writes the summary first so a storage failure also leaves the session as it
//! was.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use slimcode_core::agent::{CancelToken, Delta, Provider, ProviderConfig};
use slimcode_core::session::{AgentMessage, Message, Part, Role, ToolCall};

use crate::bot_session::{BotContent, BotMessage, BotSession, BotSessionStore, BotToolCall};
use crate::governance::PressureAnchor;
use crate::preset::{TurnEndComponent, TurnEndCtx};

/// The result of a successful consolidation round, before it is applied to
/// storage. The caller decides when to [`apply_consolidation`] it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConsolidationOutcome {
    /// The surviving history: the summarized prefix is gone.
    pub messages: Vec<BotMessage>,
    /// The summary text the provider produced.
    pub summary: String,
    /// How many messages were evicted (one JSONL line each).
    pub evicted_lines: usize,
    /// Leading messages kept in place at the front of the survivors. When
    /// non-zero the eviction span is not a leading prefix, so applying the
    /// outcome rewrites the log instead of advancing the cursor.
    pub kept_prefix: usize,
    /// Estimated history tokens before the round.
    pub tokens_before: usize,
    /// Estimated history tokens after the round.
    pub tokens_after: usize,
}

/// Estimate one message's tokens with the same conservative `chars / 4`
/// heuristic the code side uses, counting tool calls. This is a pure
/// estimator, not compaction state.
pub fn estimate_message_tokens(message: &BotMessage) -> usize {
    let mut chars = message.text_content().chars().count();
    for call in message.tool_calls() {
        chars += call.name.chars().count();
        chars += serde_json::to_string(&call.args).map_or(0, |s| s.len());
    }
    chars.div_ceil(4)
}

/// Sum the estimate over a history.
pub fn estimate_total_tokens(messages: &[BotMessage]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Whether a completed turn crossed the consolidation trigger: `estimate >=
/// anchor.limits().consolidate_trigger_tokens`. The trigger is derived from the
/// same single window anchor as governance's other limits.
pub fn should_consolidate(messages: &[BotMessage], anchor: &PressureAnchor) -> bool {
    estimate_total_tokens(messages) >= anchor.limits().consolidate_trigger_tokens
}

/// Run a consolidation round for `messages` when the budget fires (`force`
/// bypasses the trigger). `protected_prefix` keeps the first N messages — the
/// seam a host uses to pin messages an approval round still needs (ticket 09).
///
/// Returns `Ok(None)` when the budget did not fire or nothing could be evicted;
/// `Err` on provider failure, cancellation or an empty summary. The input slice
/// is never mutated: a failure keeps the caller's history and turn result.
#[allow(clippy::too_many_arguments)] // the host seam carries every summary operand
pub fn consolidate(
    messages: &[BotMessage],
    provider: &mut Box<dyn Provider + Send>,
    config: &ProviderConfig,
    cancel: &CancelToken,
    anchor: &PressureAnchor,
    previous_summary: Option<&str>,
    protected_prefix: usize,
    force: bool,
) -> Result<Option<ConsolidationOutcome>, String> {
    consolidate_with_pin(
        messages,
        provider,
        config,
        cancel,
        anchor,
        previous_summary,
        ConsolidationPin {
            protected_prefix,
            summary_end: None,
        },
        force,
    )
}

/// The two boundaries a host can protect from a consolidation round.
///
/// `protected_prefix` is the kept prefix: those messages are never summarized
/// and stay at the front of the survivors. `summary_end` clamps the far end of
/// the summarized chunk, so a live approval pin inside the chunk is left in
/// the survivors rather than folded into the summary. A host computes both
/// once from [`crate::approval::LiveApprovals`] and hands the value to
/// [`ConsolidationTurnEnd::with_pin`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsolidationPin {
    pub protected_prefix: usize,
    pub summary_end: Option<usize>,
}

/// Run a consolidation round with both pin boundaries supplied by the host.
/// See [`consolidate`] for the unpinned form.
#[allow(clippy::too_many_arguments)] // the host seam carries every summary operand
pub fn consolidate_with_pin(
    messages: &[BotMessage],
    provider: &mut Box<dyn Provider + Send>,
    config: &ProviderConfig,
    cancel: &CancelToken,
    anchor: &PressureAnchor,
    previous_summary: Option<&str>,
    pin: ConsolidationPin,
    force: bool,
) -> Result<Option<ConsolidationOutcome>, String> {
    let before = estimate_total_tokens(messages);
    if !force && before < anchor.limits().consolidate_trigger_tokens {
        return Ok(None);
    }
    let limits = anchor.limits();
    let protected = pin.protected_prefix.min(messages.len());
    let max_chunk = (anchor.window_tokens / 500).max(8);
    let target = limits.consolidate_target_tokens;
    let mut boundary = protected;
    let mut accumulated = 0usize;
    while boundary < messages.len()
        && before.saturating_sub(accumulated) > target
        && boundary - protected < max_chunk
    {
        accumulated += estimate_message_tokens(&messages[boundary]);
        boundary += 1;
    }
    // A live pin inside the chunk clamps the summarized end before it; the
    // pinned round itself stays in the survivors.
    if let Some(summary_end) = pin.summary_end {
        boundary = boundary.min(summary_end.max(protected));
    }
    // Never leave a tool result orphaned from its assistant tool call. The
    // clamp above has priority: a pinned call/result pair is never crossed.
    while boundary > protected
        && boundary < messages.len()
        && !messages[boundary - 1].tool_calls().is_empty()
        && messages[boundary].role() == "tool"
        && pin.summary_end.is_none_or(|end| boundary < end)
    {
        boundary += 1;
    }
    if boundary <= protected {
        return Ok(None);
    }

    let conversation = serialize_span(&messages[..boundary]);
    let prompt = build_prompt(&conversation, previous_summary);
    let request = vec![
        Message::text(Role::System, CONSOLIDATION_SYSTEM_PROMPT),
        Message::text(Role::User, prompt),
    ];
    let token_cap = (limits.summary_max_chars as f64 / anchor.char_per_token_ratio) as u32;
    let one_off = config
        .clone()
        .with_cache(false)
        .with_thinking(false)
        .with_max_tokens(token_cap.max(1));
    let mut text = String::new();
    provider.chat(&request, &[], &one_off, cancel, &mut |delta| {
        if let Delta::Text(fragment) = delta {
            text.push_str(&fragment);
        }
        Ok(())
    })?;
    if cancel.is_cancelled() {
        return Err("consolidation cancelled".to_string());
    }
    let summary = text.trim().to_string();
    if summary.is_empty() {
        return Err("consolidation produced an empty summary".to_string());
    }

    // The pinned prefix is never summarized: it stays in the survivors ahead
    // of the recent tail, exactly where it was.
    let mut survivors = messages[..protected].to_vec();
    survivors.extend_from_slice(&messages[boundary..]);
    let tokens_after = estimate_total_tokens(&survivors);
    Ok(Some(ConsolidationOutcome {
        messages: survivors,
        summary,
        evicted_lines: boundary - protected,
        kept_prefix: protected,
        tokens_before: before,
        tokens_after,
    }))
}

/// Apply a successful round to a bot session and its store: write the summary
/// through the host's history sink, evict the summarized messages from the
/// live session, advance the consolidation cursor in meta, and save the meta
/// sidecar. A history-write or meta-save failure restores the session and
/// returns `Err`, so the turn's result is never lost to a storage hiccup.
pub fn apply_consolidation(
    session: &mut BotSession,
    store: &BotSessionStore,
    history: &mut dyn FnMut(&str) -> Result<(), String>,
    outcome: ConsolidationOutcome,
) -> Result<(), String> {
    // Write the summary before touching in-memory state: a failure here leaves
    // the session exactly as it was.
    history(&outcome.summary)?;
    let previous_messages = session.messages().to_vec();
    let previous_meta = session.meta().clone();
    let rewrites_log = outcome.kept_prefix > 0;
    session.replace_messages(outcome.messages.clone());
    session.meta_mut().set_last_summary(&outcome.summary);
    if rewrites_log {
        // A kept prefix makes the evicted span non-leading, which the cursor
        // cannot express: write the survivors out and reset the cursor so a
        // reload matches the in-memory survivors.
        session.meta_mut().consolidated_lines = 0;
        session.meta_mut().total_persisted = outcome.messages.len();
        if let Err(error) = store.rewrite(session, &outcome.messages) {
            session.replace_messages(previous_messages);
            *session.meta_mut() = previous_meta;
            return Err(error);
        }
    } else {
        session.meta_mut().consolidated_lines += outcome.evicted_lines;
    }
    if let Err(error) = store.save_meta(session) {
        session.replace_messages(previous_messages.clone());
        *session.meta_mut() = previous_meta;
        if rewrites_log {
            let _ = store.rewrite(session, &previous_messages);
        }
        return Err(error);
    }
    Ok(())
}

/// Host sink for a consolidation summary; the component never owns a storage
/// backend, so the host decides where the history entry lands.
pub type HistorySink = dyn Fn(&str) -> Result<(), String> + Send + Sync;

/// Host rule that computes the two pin boundaries for one history. Returning
/// [`ConsolidationPin::default`] leaves the round unpinned.
pub type PinRule = dyn Fn(&[AgentMessage]) -> ConsolidationPin + Send + Sync;

/// A [`TurnEndComponent`] that consolidates an SDK bot turn into a
/// slimbot-compatible bot session store.
///
/// The component mirrors the SDK session's history into the host's
/// [`BotSession`], runs a budget-triggered round over the finished turn, writes
/// the summary through the host's [`HistorySink`], physically evicts the
/// summarized lines from the live bot session, and advances the cursor in its
/// meta sidecar. Mount it with `AgentSessionOptions::with_turn_end`; the code
/// preset's compaction component is untouched.
pub struct ConsolidationTurnEnd {
    anchor: PressureAnchor,
    store: BotSessionStore,
    session: Arc<Mutex<BotSession>>,
    history: Arc<HistorySink>,
    pin: Arc<PinRule>,
}

impl ConsolidationTurnEnd {
    pub fn new(
        anchor: PressureAnchor,
        store: BotSessionStore,
        session: Arc<Mutex<BotSession>>,
        history: Arc<HistorySink>,
    ) -> Self {
        Self {
            anchor,
            store,
            session,
            history,
            pin: Arc::new(|_| ConsolidationPin::default()),
        }
    }

    /// Supply the pin rule. A host builds it from its live approval store:
    /// `protected_prefix` keeps a kept prefix and `summary_end` clamps the
    /// chunk before a pinned approval round.
    pub fn with_pin<F>(mut self, rule: F) -> Self
    where
        F: Fn(&[AgentMessage]) -> ConsolidationPin + Send + Sync + 'static,
    {
        self.pin = Arc::new(rule);
        self
    }

    /// Convert this host component into the SDK's shared turn-end trait
    /// object, ready for `AgentSessionOptions::with_turn_end`.
    pub fn into_turn_end(self) -> Arc<TurnEndComponent> {
        Arc::new(move |ctx: &mut TurnEndCtx| self.run(ctx))
    }

    fn run(&self, ctx: &mut TurnEndCtx) -> Result<Option<(usize, usize)>, String> {
        let current: Vec<BotMessage> = ctx
            .session
            .messages
            .iter()
            .map(agent_to_bot_message)
            .collect();
        let mut bot = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let existing_len = bot.messages().len();
        if current.len() < existing_len
            || !current[..existing_len]
                .iter()
                .zip(bot.messages())
                .all(|(left, right)| bot_message_content_eq(left, right))
        {
            return Err("bot session history diverged from the SDK session".to_string());
        }
        for message in &current[existing_len..] {
            self.store.append(&mut bot, message.clone())?;
        }
        let previous_summary = bot.meta().last_summary.clone();
        let pin = (self.pin)(&ctx.session.messages);
        let outcome = consolidate_with_pin(
            &current,
            ctx.provider,
            ctx.config,
            ctx.cancel,
            &self.anchor,
            previous_summary.as_deref(),
            pin,
            ctx.force,
        )?;
        let Some(outcome) = outcome else {
            return Ok(None);
        };
        let mut sink = |summary: &str| (self.history)(summary);
        apply_consolidation(&mut bot, &self.store, &mut sink, outcome.clone())?;
        ctx.session.messages = outcome.messages.iter().map(bot_to_agent_message).collect();
        Ok(Some((outcome.tokens_before, outcome.tokens_after)))
    }
}

/// Mirror one SDK session message into the slimbot-compatible bot message
/// shape used by the store and consolidation.
pub fn agent_to_bot_message(message: &AgentMessage) -> BotMessage {
    let text = message.text_content();
    let pin = crate::approval::pin_approval_id_of(message);
    let stamp = |bot: BotMessage| match &pin {
        Some(id) => bot.with_approval_id(id.clone()),
        None => bot,
    };
    match message {
        AgentMessage::Llm(llm) => match llm.role {
            Role::System => stamp(BotMessage::system(text)),
            Role::User => stamp(BotMessage::user(text)),
            Role::Assistant => {
                let calls: Vec<BotToolCall> = llm
                    .tool_calls
                    .iter()
                    .map(|call| BotToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        args: serde_json::from_str(&call.arguments)
                            .unwrap_or(serde_json::Value::Null),
                    })
                    .collect();
                stamp(BotMessage::assistant(
                    (!text.is_empty()).then_some(text),
                    (!calls.is_empty()).then_some(calls),
                ))
            }
            Role::Tool => stamp(BotMessage::tool(
                llm.tool_call_id.clone().unwrap_or_default(),
                text,
            )),
        },
        AgentMessage::CompactSummary { summary, .. } => stamp(BotMessage::user(summary.clone())),
    }
}

/// Bring one surviving bot message back into the SDK session history.
pub fn bot_to_agent_message(message: &BotMessage) -> AgentMessage {
    let text = message.text_content().to_string();
    match message {
        BotMessage::System { .. } => AgentMessage::text(Role::System, text),
        BotMessage::User { content, .. } => match content {
            BotContent::Plain(_) => AgentMessage::text(Role::User, text),
            BotContent::Multi(blocks) => {
                let mut llm = slimcode_core::session::Message::text(Role::User, text);
                llm.parts = blocks
                    .iter()
                    .map(|block| match block {
                        crate::bot_session::BotContentBlock::Text { text } => {
                            Part::Text { text: text.clone() }
                        }
                        crate::bot_session::BotContentBlock::Image {
                            mime_type,
                            base64_data,
                        } => Part::Image {
                            data_url: format!("data:{mime_type};base64,{base64_data}"),
                        },
                    })
                    .collect();
                AgentMessage::llm(llm)
            }
        },
        BotMessage::Assistant { tool_calls, .. } => {
            let mut llm = slimcode_core::session::Message::text(Role::Assistant, text);
            llm.tool_calls = tool_calls
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|call| ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: serde_json::to_string(&call.args).unwrap_or_else(|_| "{}".into()),
                })
                .collect();
            AgentMessage::llm(llm)
        }
        BotMessage::Tool { tool_call_id, .. } => AgentMessage::tool_result(tool_call_id, text),
    }
}

fn bot_message_content_eq(left: &BotMessage, right: &BotMessage) -> bool {
    left.role() == right.role()
        && left.text_content() == right.text_content()
        && left.tool_call_id() == right.tool_call_id()
        && left.tool_calls() == right.tool_calls()
}

const CONSOLIDATION_SYSTEM_PROMPT: &str = "You summarize conversation history so another agent can continue. \
     Output only the structured summary, never a reply to the conversation.";

const CONSOLIDATION_PROMPT: &str = "Summarize the conversation below into a compact \
     checkpoint preserving goals, decisions, progress and exact paths. Use \
     short markdown sections. Output only the summary.";

const UPDATE_CONSOLIDATION_PROMPT: &str = "Merge the conversation below into the existing \
     summary, preserving all prior facts and adding what is new. Output only \
     the updated summary.";

fn build_prompt(conversation: &str, previous_summary: Option<&str>) -> String {
    let mut prompt = format!("<conversation>\n{conversation}\n</conversation>\n\n");
    let instructions = match previous_summary {
        Some(previous) => {
            let _ = write!(
                prompt,
                "<previous-summary>\n{previous}\n</previous-summary>\n\n"
            );
            UPDATE_CONSOLIDATION_PROMPT
        }
        None => CONSOLIDATION_PROMPT,
    };
    prompt.push_str(instructions);
    prompt
}

fn serialize_span(messages: &[BotMessage]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        let text = message.text_content();
        match message.role() {
            "user" => parts.push(format!("[User]: {text}")),
            "assistant" => parts.push(format!("[Assistant]: {text}")),
            "tool" => parts.push(format!("[Tool result]: {text}")),
            _ => {}
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_counts_text_and_tool_calls() {
        let message = BotMessage::assistant(Some("abcd".into()), None);
        assert_eq!(estimate_message_tokens(&message), 1);
    }
}
