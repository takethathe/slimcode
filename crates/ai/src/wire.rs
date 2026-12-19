//! Wire model for the Bailian OpenAI-compatible endpoint, plus the mapping
//! between the agent's message model and the wire, and SSE parsing.
//!
//! Serde tolerance checklist (ticket 05 spike):
//! - models here do NOT use `deny_unknown_fields`, so unknown fields are
//!   automatically ignored (`reasoning_content`, `prompt_tokens_details`,
//!   `completion_tokens_details`, etc.);
//! - `usage` is `Option` because the `usage` key is present on every streaming
//!   chunk but `null` until the final one;
//! - `content` / `name` / `id` are `Option` because thinking-model and tool-call
//!   continuation chunks carry `""` / `null` there.

use serde::{Deserialize, Serialize};

use crate::llm::{Delta, FinishReason, ToolSpec};
use crate::message::{Message, Part, Role};

// ---------------------------------------------------------------------------
// Response (streaming chunks)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug, Default)]
pub struct WireChunk {
    #[serde(default)]
    pub choices: Vec<WireChoice>,
    #[serde(default)]
    pub usage: Option<TokenUsage>,
}

#[derive(Deserialize, Debug, Default)]
pub struct WireChoice {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub delta: Option<WireDelta>,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
pub struct WireDelta {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<WireToolCallDelta>,
}

#[derive(Deserialize, Debug, Default)]
pub struct WireToolCallDelta {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub function: Option<WireFunctionDelta>,
}

#[derive(Deserialize, Debug, Default)]
pub struct WireFunctionDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// Token usage reported by the endpoint (streamed with `include_usage=true`).
// Serialized for the FFI wire contract (ADR-0023).
#[derive(Deserialize, Serialize, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TokenUsage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    /// Cache-hit accounting (`usage.prompt_tokens_details`). Absent when the
    /// endpoint omits it (cache off, unsupported model, no hit); accessors
    /// treat absence as 0 so callers never need to unwrap.
    #[serde(default)]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
}

/// Cache-hit breakdown inside `usage.prompt_tokens_details`. Both fields are
/// optional on the wire; a missing field counts as 0.
// Serialized for the FFI wire contract (ADR-0023).
#[derive(Deserialize, Serialize, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PromptTokensDetails {
    /// Prompt tokens served from the cache (cache hits).
    #[serde(default)]
    pub cached_tokens: u64,
    /// Prompt tokens spent creating the cache entry.
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl TokenUsage {
    /// Cached (cache-hit) prompt tokens; `0` when the endpoint omitted the
    /// details (cache off, unsupported model, or no hit).
    pub fn cached_tokens(&self) -> u64 {
        self.prompt_tokens_details.map_or(0, |d| d.cached_tokens)
    }

    /// Prompt tokens spent creating the cache; `0` when details are absent.
    pub fn cache_creation_tokens(&self) -> u64 {
        self.prompt_tokens_details
            .map_or(0, |d| d.cache_creation_input_tokens)
    }

    /// Field-wise saturating addition, merging the cache details (absence on
    /// either side counts as zero). Used to add one turn's delta onto a
    /// session's own total (ADR-0018 D4).
    pub fn saturating_add(&self, other: &Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_add(other.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_add(other.completion_tokens),
            total_tokens: self.total_tokens.saturating_add(other.total_tokens),
            prompt_tokens_details: add_details(
                self.prompt_tokens_details,
                other.prompt_tokens_details,
            ),
        }
    }

    /// Field-wise saturating subtraction (`self - earlier`), the delta of a
    /// running counter: each field clamps at zero, so a counter that moved
    /// backwards yields zeros instead of wrapping. Cache details are kept only
    /// when either side carries them.
    pub fn saturating_sub(&self, earlier: &Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_sub(earlier.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_sub(earlier.completion_tokens),
            total_tokens: self.total_tokens.saturating_sub(earlier.total_tokens),
            prompt_tokens_details: sub_details(
                self.prompt_tokens_details,
                earlier.prompt_tokens_details,
            ),
        }
    }
}

/// Merge two optional cache-detail blocks, treating absence as zero.
fn add_details(
    a: Option<PromptTokensDetails>,
    b: Option<PromptTokensDetails>,
) -> Option<PromptTokensDetails> {
    if a.is_none() && b.is_none() {
        return None;
    }
    let (a, b) = (a.unwrap_or_default(), b.unwrap_or_default());
    Some(PromptTokensDetails {
        cached_tokens: a.cached_tokens.saturating_add(b.cached_tokens),
        cache_creation_input_tokens: a
            .cache_creation_input_tokens
            .saturating_add(b.cache_creation_input_tokens),
    })
}

/// Difference of two optional cache-detail blocks, treating absence as zero;
/// `None` when neither side has any.
fn sub_details(
    a: Option<PromptTokensDetails>,
    b: Option<PromptTokensDetails>,
) -> Option<PromptTokensDetails> {
    if a.is_none() && b.is_none() {
        return None;
    }
    let (a, b) = (a.unwrap_or_default(), b.unwrap_or_default());
    Some(PromptTokensDetails {
        cached_tokens: a.cached_tokens.saturating_sub(b.cached_tokens),
        cache_creation_input_tokens: a
            .cache_creation_input_tokens
            .saturating_sub(b.cache_creation_input_tokens),
    })
}

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct WireRequest<'a> {
    pub model: &'a str,
    pub messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<WireTool>>,
    /// Opt into several independent `tool_calls` in one response. Only
    /// meaningful — and only serialized — when `tools` is non-empty, so a
    /// plain-answer request keeps its pre-parallel byte shape.
    #[serde(skip_serializing_if = "is_false")]
    pub parallel_tool_calls: bool,
    /// Cap on the response length. Omitted when unset, so ordinary turns keep
    /// their byte shape; one-off requests (compaction summaries) set it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Answer without a reasoning pass when this is `false` (Bailian
    /// `enable_thinking`). `true` is what the provider does anyway, so it is
    /// omitted and an ordinary request keeps its byte shape; only a one-off
    /// request that must not spend thinking tokens — a Card spec stream — sends
    /// the flag.
    #[serde(skip_serializing_if = "is_true")]
    pub enable_thinking: bool,
    /// Optional sampling temperature. Omitted entirely when unset, so an
    /// ordinary request keeps its byte shape; a host that sets it gets a JSON
    /// number, serialized verbatim (the provider owns the valid range).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    pub stream: bool,
    pub stream_options: WireStreamOptions,
}

/// `skip_serializing_if` predicate: omit a `false` flag from the request.
fn is_false(b: &bool) -> bool {
    !*b
}

/// `skip_serializing_if` predicate: omit a `true` flag from the request.
fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Serialize)]
pub struct WireStreamOptions {
    pub include_usage: bool,
}

/// The `content` of a wire message: either a plain string (the pre-cache wire
/// shape, byte-identical) or a list of content blocks. `serde(untagged)` makes
/// the same field serialize as a JSON string or a JSON array depending on the
/// variant. Owned strings keep `message_to_wire` free of borrow gymnastics.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum WireContent {
    /// Plain string content (unchanged wire shape).
    Text(String),
    /// One text block array (Bailian's array-form content, required to carry
    /// `cache_control`). Emitted for every non-empty-text message when caching
    /// is on; the `cache_control` field is present only on marked blocks.
    Blocks(Vec<WireContentBlock>),
    /// Array-form content carrying image blocks, built by walking a user
    /// message's parts in order. Used in both cache modes: a string cannot
    /// carry an image. Text blocks reuse [`WireContentBlock`], so their bytes
    /// are identical to the text-only form.
    Multimodal(Vec<WireMultimodalBlock>),
}

/// A text content block. `cache_control` — the explicit-cache marker — is
/// only present on marked blocks (the system prefix and the last cache-able
/// conversation message); every other block omits it, so a message that stops
/// being "last" keeps byte-identical content and the cached prefix keeps
/// hitting.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct WireContentBlock {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<WireCacheControl>,
}

/// One block of an image-bearing message's array-form content. Text blocks
/// reuse [`WireContentBlock`] verbatim; image blocks carry an `image_url`
/// object. `serde(untagged)` flattens either shape into the parent array.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum WireMultimodalBlock {
    /// A text part, serialized exactly as in text-only array content.
    Text(WireContentBlock),
    /// An image part, serialized as `{"type":"image_url","image_url":{...}}`.
    ImageUrl(WireImageUrlBlock),
}

impl WireMultimodalBlock {
    /// Put the explicit-cache marker on this block, whichever kind it is.
    /// The caller applies this to the message's last block under one rule, so
    /// the final block's type never needs a branch at the call site.
    fn set_cache_control(&mut self, marker: WireCacheControl) {
        match self {
            WireMultimodalBlock::Text(block) => block.cache_control = Some(marker),
            WireMultimodalBlock::ImageUrl(block) => block.cache_control = Some(marker),
        }
    }
}

/// An `image_url` content block: the data URL travels in the nested `url`
/// field Bailian expects. `cache_control` is omitted unless this is the
/// message's last block and caching is on (ADR-0035 D4).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct WireImageUrlBlock {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub image_url: WireImageUrl,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<WireCacheControl>,
}

/// The `image_url` object inside an image block. The URL is the Image part's
/// data URL verbatim; the provider owns payload acceptance.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct WireImageUrl {
    pub url: String,
}

/// The explicit-cache marker (`{"type": "ephemeral"}`).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct WireCacheControl {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Serialize)]
pub struct WireMessage<'a> {
    pub role: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<WireContent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<WireToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<&'a str>,
}

#[derive(Serialize)]
pub struct WireToolCall {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: String,
    pub function: WireFunction,
}

#[derive(Serialize)]
pub struct WireFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Serialize)]
pub struct WireTool {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: WireToolFunction,
}

#[derive(Serialize)]
pub struct WireToolFunction {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

// ---------------------------------------------------------------------------
// Mapping: agent model <-> wire
// ---------------------------------------------------------------------------

pub fn role_to_wire(role: &Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Map one agent message to the wire shape. With `cache` on, every text-only
/// message carrying non-empty text serializes as a one-block array so the
/// prefix bytes stay stable across turns; the system message's block always
/// carries `cache_control` (Bailian only accepts the marker on array-form
/// content, and its explicit cache matches by content block). An image-bearing
/// user message is always array-form content.
///
/// Prefer [`messages_to_wire`] for a full conversation: this single-message
/// mapper never marks a conversation message as the last one.
pub fn message_to_wire(m: &Message, cache: bool) -> WireMessage<'_> {
    message_to_wire_inner(m, cache, false)
}

/// Whether a message emits image blocks on the wire: only a user message may
/// carry an image part. Shared by the mapper and the cache-markable predicate
/// so the two never drift on which messages are multimodal (ADR-0035 D3/D4).
fn emits_wire_image(m: &Message) -> bool {
    role_to_wire(&m.role) == "user" && m.parts.iter().any(|p| matches!(p, Part::Image { .. }))
}

/// Whether a conversation message can carry a cache mark: it has text, or it
/// is a user message with an image part (a pure-image message can therefore
/// be the prefix endpoint). Tool-call assistant messages (empty content on
/// the wire), empty tool results and any other empty-text non-image messages
/// are skipped, so the tail scan walks past them to the last cache-able one.
fn is_cache_markable(m: &Message) -> bool {
    let role = role_to_wire(&m.role);
    if role == "system" || (role == "assistant" && !m.tool_calls.is_empty()) {
        return false;
    }
    !m.text_content().is_empty() || emits_wire_image(m)
}

/// Map an agent message list to the wire shape (pi's
/// `addCacheControlToLastConversationMessage` pattern, adapted for Bailian):
/// with `cache` on, the system message and the **last** cache-able
/// conversation message (one holding text, or a user message with an image
/// part) both carry `cache_control` on their last content block, so the stable
/// system prefix and the full conversation prefix are cached by the endpoint;
/// the tail scan skips empty-text non-image messages (tool-call assistant
/// messages, empty tool results) and walks to the first cache-able one. Tool
/// definitions carry no mark (existing decision: `cache_control` only on
/// content — tools ride the system prefix). With `cache` off no message
/// carries a mark and the bytes are identical to the pre-cache client.
pub fn messages_to_wire(messages: &[Message], cache: bool) -> Vec<WireMessage<'_>> {
    let last_mark = if cache {
        messages.iter().rposition(is_cache_markable)
    } else {
        None
    };
    messages
        .iter()
        .enumerate()
        .map(|(i, m)| message_to_wire_inner(m, cache, Some(i) == last_mark))
        .collect()
}

/// The single-message mapper shared by [`message_to_wire`] and
/// [`messages_to_wire`]. `mark_last` marks this message as the conversation's
/// last cache-able message — the caller (the tail scan) decides which one
/// that is, so the scan result always matches the wire output.
///
/// With `cache` on, every text-only message that carries non-empty text
/// serializes its content as a one-block array (Bailian's explicit cache
/// compares messages as content blocks, and a message whose form changed
/// between turns — e.g. from marked array to plain string — breaks the prefix
/// match); the system message and the last cache-able conversation message
/// additionally carry `cache_control`, a comparison-exempt marker placed on
/// their last content block. An image-bearing user message is always an array
/// and gets the marker on its last block when marked. Empty-text non-image
/// messages keep the pre-cache shapes (omitted content, empty string for
/// tool-call assistant messages and empty tool results), and with `cache` off
/// the bytes are identical to the pre-cache client.
fn message_to_wire_inner(m: &Message, cache: bool, mark_last: bool) -> WireMessage<'_> {
    let role = role_to_wire(&m.role);
    let text = m.text_content();
    let has_tool_calls = !m.tool_calls.is_empty();
    // Only user messages may emit images: Bailian requires tool content to be
    // a string, and system/assistant images are outside the wire contract.
    // Every other role keeps its existing text-only path unchanged.
    let has_wire_image = emits_wire_image(m);
    // The system prefix is always marked; the last cache-able conversation
    // message is marked via `mark_last`. Gated by `cache` so the cache-off
    // path stays byte-identical, and shared by the text and multimodal forms.
    let mark = cache && (role == "system" || mark_last);
    let content = if role == "assistant" && has_tool_calls {
        // Tool-call assistant messages carry an empty content on the wire.
        Some(WireContent::Text(String::new()))
    } else if role == "tool" && text.is_empty() {
        // Tool messages must carry content on the wire; an empty result still
        // sends an empty string rather than omitting the field (400 risk).
        Some(WireContent::Text(String::new()))
    } else if has_wire_image {
        // A string cannot carry an image, so walking the parts yields array
        // form in both cache modes. Text parts reuse the exact text block
        // shape; image parts supply the nested data URL. When this message is
        // the cache endpoint, the marker goes on the last block under one
        // rule, whatever that block's kind (ADR-0035 D4).
        let mut blocks: Vec<WireMultimodalBlock> = m
            .parts
            .iter()
            .map(|part| match part {
                Part::Text { text } => WireMultimodalBlock::Text(WireContentBlock {
                    kind: "text",
                    text: text.clone(),
                    cache_control: None,
                }),
                Part::Image { data_url } => WireMultimodalBlock::ImageUrl(WireImageUrlBlock {
                    kind: "image_url",
                    image_url: WireImageUrl {
                        url: data_url.clone(),
                    },
                    cache_control: None,
                }),
            })
            .collect();
        if mark && let Some(last) = blocks.last_mut() {
            last.set_cache_control(WireCacheControl { kind: "ephemeral" });
        }
        Some(WireContent::Multimodal(blocks))
    } else if text.is_empty() {
        None
    } else if cache {
        // Array form for every message that carries text (stable across
        // turns); only the marked ones carry `cache_control`.
        Some(WireContent::Blocks(vec![WireContentBlock {
            kind: "text",
            text,
            cache_control: mark.then_some(WireCacheControl { kind: "ephemeral" }),
        }]))
    } else {
        Some(WireContent::Text(text))
    };
    let tool_calls = m
        .tool_calls
        .iter()
        .map(|tc| WireToolCall {
            kind: "function",
            id: tc.id.clone(),
            function: WireFunction {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            },
        })
        .collect();
    WireMessage {
        role,
        content,
        tool_calls,
        tool_call_id: m.tool_call_id.as_deref(),
    }
}

pub fn tool_to_wire(t: &ToolSpec) -> WireTool {
    WireTool {
        kind: "function",
        function: WireToolFunction {
            name: t.name.clone(),
            description: t.description.clone(),
            parameters: t.parameters.clone(),
        },
    }
}

// ---------------------------------------------------------------------------
// SSE parsing + chunk -> Delta
// ---------------------------------------------------------------------------

/// Split an SSE body into its `data:` event payloads (joined across multi-line
/// `data:` sequences). `[DONE]` markers are included verbatim.
pub fn parse_sse_events(body: &str) -> Vec<String> {
    let mut framer = SseFramer::new();
    let mut events = framer.push(body.as_bytes());
    events.extend(framer.finish());
    events
}

/// The incremental half of the same framing rules (ADR-0019): feed the raw
/// bytes as they come off the socket and get each event's payload back the
/// moment its terminating blank line arrives.
///
/// This is what lets the provider hand its caller deltas live instead of after
/// the body ends: a chunk boundary inside a line, inside a UTF-8 character or
/// inside an event is buffered, never emitted early and never lost. `finish`
/// flushes the tail at EOF (an unterminated final line still counts, matching
/// [`parse_sse_events`]); a cancelled read simply drops it, which is what makes
/// a torn event disappear without the old trim-the-body step.
#[derive(Debug, Default)]
pub struct SseFramer {
    /// Bytes received but not yet terminated by a newline.
    pending: Vec<u8>,
    /// The `data:` lines of the event currently being assembled.
    cur: Vec<String>,
}

impl SseFramer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one wire chunk; returns the events it completed, in order.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(nl) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=nl).collect();
            self.line(&decode_line(line, true), &mut events);
        }
        events
    }

    /// Flush at EOF: the unterminated final line, then any event still open
    /// (a stream whose last event had no trailing blank line).
    pub fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.line(&decode_line(line, false), &mut events);
        }
        if !self.cur.is_empty() {
            events.push(std::mem::take(&mut self.cur).join("\n"));
        }
        events
    }

    /// One complete line: `data:` accumulates, a blank line closes the event.
    fn line(&mut self, line: &str, events: &mut Vec<String>) {
        if let Some(data) = line.strip_prefix("data:") {
            self.cur.push(data.trim_start().to_string());
        } else if line.trim().is_empty() && !self.cur.is_empty() {
            events.push(std::mem::take(&mut self.cur).join("\n"));
        }
    }
}

/// Decode one received line. A `terminated` line carries its `\n` (and maybe a
/// `\r` before it); the unterminated tail flushed by `finish` carries neither.
/// Invalid UTF-8 inside a line is replaced rather than fatal, matching the
/// whole-body parser's lossy handling.
fn decode_line(mut line: Vec<u8>, terminated: bool) -> String {
    if terminated {
        line.pop(); // the `\n`
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    String::from_utf8_lossy(&line).into_owned()
}

/// Map one wire chunk's choices to agent deltas. Empty strings and nulls are
/// skipped; `finish_reason` maps to `Done`.
pub fn chunk_to_deltas(chunk: &WireChunk) -> Vec<Delta> {
    let mut out = Vec::new();
    for ch in &chunk.choices {
        if let Some(d) = &ch.delta {
            if let Some(rc) = &d.reasoning_content
                && !rc.is_empty()
            {
                out.push(Delta::Reasoning(rc.clone()));
            }
            if let Some(c) = &d.content
                && !c.is_empty()
            {
                out.push(Delta::Text(c.clone()));
            }
            for tc in &d.tool_calls {
                let f = tc.function.as_ref();
                let name = f.and_then(|f| f.name.clone());
                let args = f.and_then(|f| f.arguments.clone()).unwrap_or_default();
                if let Some(n) = name {
                    out.push(Delta::ToolCallStart {
                        index: tc.index,
                        id: tc.id.clone().unwrap_or_default(),
                        name: n,
                    });
                }
                if !args.is_empty() {
                    out.push(Delta::ToolCallArgs {
                        index: tc.index,
                        fragment: args,
                    });
                }
            }
        }
        if let Some(fr) = &ch.finish_reason {
            let finish = if fr == "tool_calls" {
                FinishReason::ToolCalls
            } else {
                FinishReason::Stop
            };
            out.push(Delta::Done(finish));
        }
    }
    out
}

/// Result of parsing a full SSE stream: the ordered deltas plus the token
/// usage carried by the final chunk (present when `include_usage` was set).
pub struct ParsedStream {
    pub deltas: Vec<Delta>,
    pub usage: Option<TokenUsage>,
}

/// One SSE event's payload: the deltas it carried plus the usage it reported
/// (only the final chunk carries usage). `[DONE]` yields `None`.
pub struct ParsedEvent {
    pub deltas: Vec<Delta>,
    pub usage: Option<TokenUsage>,
}

/// Parse one SSE event payload (ADR-0019). Shared by the whole-body
/// [`parse_stream`] and the provider's live read path, so a single event is
/// interpreted exactly one way however it reached us.
pub fn parse_event(event: &str) -> Result<Option<ParsedEvent>, String> {
    if event == "[DONE]" {
        return Ok(None);
    }
    let chunk: WireChunk =
        serde_json::from_str(event).map_err(|e| format!("bad chunk: {e}: {event}"))?;
    Ok(Some(ParsedEvent {
        deltas: chunk_to_deltas(&chunk),
        usage: chunk.usage,
    }))
}

/// Parse a full SSE stream body into an ordered list of agent deltas.
pub fn parse_stream(body: &str) -> Result<ParsedStream, String> {
    let mut deltas = Vec::new();
    let mut usage = None;
    for ev in parse_sse_events(body) {
        let Some(parsed) = parse_event(&ev)? else {
            continue;
        };
        deltas.extend(parsed.deltas);
        if parsed.usage.is_some() {
            usage = parsed.usage;
        }
    }
    Ok(ParsedStream { deltas, usage })
}

// ---------------------------------------------------------------------------
// Tests (fixtures mirror the live Bailian wire shapes captured in ticket 05)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Part, Role, ToolCall};

    const TEXT_STREAM: &str = concat!(
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Let me think...\",\"content\":\"\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"\",\"content\":\"Beijing is \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"25C.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    const TOOL_STREAM: &str = concat!(
        "data: {\"id\":\"c2\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\",\"reasoning_content\":\"\",",
        "\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"index\":0,",
        "\"function\":{\"name\":\"get_weather\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c2\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,",
        "\"function\":{\"name\":null,\"arguments\":\"{\\\"city\\\": \\\"Bei\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c2\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,",
        "\"function\":{\"name\":null,\"arguments\":\"jing\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    #[test]
    fn parse_sse_events_splits_and_keeps_done() {
        let evs = parse_sse_events(TEXT_STREAM);
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[3], "[DONE]");
    }

    // --- SseFramer: the incremental half of the same framing rules ---------

    /// Feed `body` in fixed-size byte chunks, collecting every event as the
    /// framer completes it (the live-read path).
    fn frame_in_chunks(body: &str, chunk: usize) -> Vec<String> {
        let mut framer = SseFramer::new();
        let mut evs = Vec::new();
        for piece in body.as_bytes().chunks(chunk) {
            evs.extend(framer.push(piece));
        }
        evs.extend(framer.finish());
        evs
    }

    #[test]
    fn framer_matches_whole_body_parsing_for_every_chunk_size() {
        // The incremental framer is the live path; `parse_sse_events` is the
        // whole-body path tests already pin. Both must agree byte for byte,
        // whatever the socket chunks look like (including 1-byte chunks).
        let expected = parse_sse_events(TEXT_STREAM);
        for chunk in 1..=TEXT_STREAM.len() {
            assert_eq!(
                frame_in_chunks(TEXT_STREAM, chunk),
                expected,
                "chunk={chunk}"
            );
        }
    }

    #[test]
    fn framer_emits_an_event_only_after_its_blank_line_arrives() {
        let mut framer = SseFramer::new();
        // A complete event arrives: it is emitted immediately.
        assert_eq!(framer.push(b"data: one\n\n"), vec!["one".to_string()]);
        // A torn event stays pending — nothing is emitted before its blank
        // line lands, which is what keeps a partial frame off the wire.
        assert!(framer.push(b"data: tw").is_empty());
        assert!(framer.push(b"o\n").is_empty());
        assert_eq!(framer.push(b"\n"), vec!["two".to_string()]);
        assert!(framer.finish().is_empty());
    }

    #[test]
    fn framer_joins_multi_line_data_and_survives_split_utf8() {
        let body = "data: ⇢ part\ndata: two\n\ndata: 終わり\n\n";
        for chunk in 1..=4 {
            assert_eq!(
                frame_in_chunks(body, chunk),
                vec!["⇢ part\ntwo".to_string(), "終わり".to_string()],
                "chunk={chunk}"
            );
        }
    }

    #[test]
    fn framer_finishes_a_final_event_without_a_blank_line() {
        let mut framer = SseFramer::new();
        assert!(framer.push(b"data: tail").is_empty());
        assert_eq!(framer.finish(), vec!["tail".to_string()]);
        assert!(framer.finish().is_empty());
    }

    #[test]
    fn framer_ignores_blank_lines_with_no_data_accumulated() {
        let mut framer = SseFramer::new();
        assert!(framer.push(b"\n\n: comment\n\n").is_empty());
        assert_eq!(framer.push(b"data: x\n\n"), vec!["x".to_string()]);
    }

    #[test]
    fn parse_stream_orders_reasoning_then_text_then_done() {
        let deltas = parse_stream(TEXT_STREAM).unwrap().deltas;
        let kinds: Vec<&str> = deltas
            .iter()
            .map(|d| match d {
                Delta::Reasoning(_) => "r",
                Delta::Text(_) => "t",
                Delta::Done(_) => "d",
                _ => "?",
            })
            .collect();
        assert_eq!(kinds, vec!["r", "t", "t", "d"]);
        match &deltas[0] {
            Delta::Reasoning(s) => assert_eq!(s, "Let me think..."),
            _ => panic!("first delta should be reasoning"),
        }
        let text: String = deltas
            .iter()
            .filter_map(|d| match d {
                Delta::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Beijing is 25C.");
        assert!(matches!(
            deltas.last(),
            Some(Delta::Done(FinishReason::Stop))
        ));
    }

    #[test]
    fn parse_stream_assembles_tool_call_fragments() {
        let deltas = parse_stream(TOOL_STREAM).unwrap().deltas;
        let mut start: Option<(usize, &str, &str)> = None;
        let mut args = String::new();
        let mut done = false;
        for d in &deltas {
            match d {
                Delta::ToolCallStart { index, id, name } => {
                    start = Some((*index, id, name));
                }
                Delta::ToolCallArgs { fragment, .. } => args.push_str(fragment),
                Delta::Done(FinishReason::ToolCalls) => done = true,
                _ => {}
            }
        }
        let (idx, id, name) = start.expect("tool_call start present");
        assert_eq!(idx, 0);
        assert_eq!(id, "call_1");
        assert_eq!(name, "get_weather");
        assert_eq!(args, "{\"city\": \"Beijing\"}");
        assert!(done, "tool_calls finish reason surfaced as Done(ToolCalls)");
    }

    #[test]
    fn parse_stream_tolerates_unknown_fields_and_null_usage() {
        // usage key present but null; reasoning_content unknown-but-expected
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}],\"usage\":null}\n\n",
            "data: [DONE]\n\n",
        );
        let deltas = parse_stream(body).unwrap().deltas;
        assert_eq!(deltas.len(), 1);
        assert!(matches!(deltas[0], Delta::Text(ref t) if t == "hi"));
    }

    #[test]
    fn parse_stream_ignores_final_usage_chunk_with_empty_choices() {
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
            "data: [DONE]\n\n",
        );
        let deltas = parse_stream(body).unwrap().deltas;
        assert_eq!(deltas.len(), 2); // text + done; usage chunk contributes nothing
        assert!(matches!(
            deltas.last(),
            Some(Delta::Done(FinishReason::Stop))
        ));
    }

    #[test]
    fn parse_stream_captures_final_usage() {
        // `include_usage` puts prompt/completion/total tokens in the final
        // chunk; parse_stream must surface them alongside the deltas.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
            "data: [DONE]\n\n",
        );
        let parsed = parse_stream(body).unwrap();
        let usage = parsed.usage.expect("usage captured from final chunk");
        assert_eq!(usage.prompt_tokens, 5);
        assert_eq!(usage.completion_tokens, 3);
        assert_eq!(usage.total_tokens, 8);
    }

    #[test]
    fn parse_stream_captures_cache_usage_details() {
        // The final chunk carries `usage.prompt_tokens_details` with the
        // cache-hit and cache-creation token counts; parse_stream must
        // surface them and the accessors must return them.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[],\"usage\":{\"prompt_tokens\":3019,\"completion_tokens\":104,\"total_tokens\":3123,",
            "\"prompt_tokens_details\":{\"cached_tokens\":2048,\"cache_creation_input_tokens\":1605}}}\n\n",
            "data: [DONE]\n\n",
        );
        let parsed = parse_stream(body).unwrap();
        let usage = parsed.usage.expect("usage captured from final chunk");
        assert_eq!(usage.prompt_tokens, 3019);
        assert_eq!(usage.completion_tokens, 104);
        assert_eq!(usage.total_tokens, 3123);
        let details = usage.prompt_tokens_details.expect("details parsed");
        assert_eq!(details.cached_tokens, 2048);
        assert_eq!(details.cache_creation_input_tokens, 1605);
        assert_eq!(usage.cached_tokens(), 2048);
        assert_eq!(usage.cache_creation_tokens(), 1605);
    }

    #[test]
    fn cache_accessors_return_zero_when_details_absent() {
        // No `prompt_tokens_details` in the payload (cache off / unsupported
        // model): the accessors must return 0, never panic.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
            "data: [DONE]\n\n",
        );
        let parsed = parse_stream(body).unwrap();
        let usage = parsed.usage.expect("usage captured");
        assert!(usage.prompt_tokens_details.is_none());
        assert_eq!(usage.cached_tokens(), 0);
        assert_eq!(usage.cache_creation_tokens(), 0);
    }

    #[test]
    fn cache_accessors_return_zero_for_default_usage() {
        // A zeroed TokenUsage (e.g. the provider's initial total) reports no
        // cache activity.
        let usage = TokenUsage::default();
        assert_eq!(usage.cached_tokens(), 0);
        assert_eq!(usage.cache_creation_tokens(), 0);
    }

    #[test]
    fn parse_stream_null_usage_yields_none() {
        // `usage:null` on a chunk must not fabricate a zeroed usage.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}],\"usage\":null}\n\n",
            "data: [DONE]\n\n",
        );
        let parsed = parse_stream(body).unwrap();
        assert!(parsed.usage.is_none());
    }

    #[test]
    fn message_to_wire_text_messages() {
        let m = Message::text(Role::User, "hello");
        let w = message_to_wire(&m, false);
        assert_eq!(w.role, "user");
        assert_eq!(w.content, Some(WireContent::Text("hello".to_string())));
        assert!(w.tool_calls.is_empty());
        assert!(w.tool_call_id.is_none());
    }

    #[test]
    fn message_to_wire_assistant_tool_calls() {
        let mut m = Message::text(Role::Assistant, "");
        m.tool_calls = vec![ToolCall {
            id: "call_1".to_string(),
            name: "get_weather".to_string(),
            arguments: "{\"city\":\"Beijing\"}".to_string(),
        }];
        let w = message_to_wire(&m, true);
        assert_eq!(w.role, "assistant");
        assert_eq!(w.content, Some(WireContent::Text(String::new()))); // empty content, not omitted
        assert_eq!(w.tool_calls.len(), 1);
        assert_eq!(w.tool_calls[0].id, "call_1");
        assert_eq!(w.tool_calls[0].function.name, "get_weather");
        assert_eq!(w.tool_calls[0].function.arguments, "{\"city\":\"Beijing\"}");
    }

    #[test]
    fn message_to_wire_tool_role() {
        let m = Message::tool_result("call_1", "{\"temp\":\"25C\"}");
        let w = message_to_wire(&m, false);
        assert_eq!(w.role, "tool");
        assert_eq!(
            w.content,
            Some(WireContent::Text("{\"temp\":\"25C\"}".to_string()))
        );
        assert_eq!(w.tool_call_id, Some("call_1"));
    }

    #[test]
    fn message_to_wire_carries_no_log_only_fields() {
        // The wire message has no `stop_reason`/`error` at all (ADR-0012 D4);
        // the failure-closing assistant message still goes out as plain
        // assistant text.
        let m = Message::text(Role::Assistant, "The turn ended with an error: boom");
        let w = message_to_wire(&m, false);
        assert_eq!(w.role, "assistant");
        assert_eq!(
            w.content,
            Some(WireContent::Text(
                "The turn ended with an error: boom".to_string()
            ))
        );
        let json = serde_json::to_value(&w).unwrap();
        assert!(json.get("stop_reason").is_none());
        assert!(json.get("error").is_none());
    }

    #[test]
    fn tool_to_wire_shapes_function() {
        let t = ToolSpec::new(
            "get_weather",
            "Get current weather for a city",
            serde_json::json!({"type": "object"}),
        );
        let w = tool_to_wire(&t);
        assert_eq!(w.kind, "function");
        assert_eq!(w.function.name, "get_weather");
        assert_eq!(w.function.description, "Get current weather for a city");
        assert_eq!(w.function.parameters["type"], "object");
    }

    #[test]
    fn parse_stream_tolerates_null_delta_finish_chunk() {
        // Some endpoints send the finish_reason on a chunk whose `delta` is
        // explicitly null rather than `{}`; that must still produce Done.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":null,\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let deltas = parse_stream(body).unwrap().deltas;
        assert_eq!(deltas.len(), 2); // text + done (null delta contributes nothing)
        assert!(matches!(
            deltas.last(),
            Some(Delta::Done(FinishReason::Stop))
        ));
    }

    #[test]
    fn parse_stream_keeps_arguments_when_name_and_args_share_chunk() {
        // If a tool-call fragment carries both name and non-empty arguments
        // (some endpoints), both the start and the args must be emitted.
        let body = concat!(
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",",
            "\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"index\":0,",
            "\"function\":{\"name\":\"get_weather\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: [DONE]\n\n",
        );
        let deltas = parse_stream(body).unwrap().deltas;
        let has_start = deltas
            .iter()
            .any(|d| matches!(d, Delta::ToolCallStart { name, .. } if name == "get_weather"));
        let args: String = deltas
            .iter()
            .filter_map(|d| match d {
                Delta::ToolCallArgs { fragment, .. } => Some(fragment.as_str()),
                _ => None,
            })
            .collect();
        assert!(has_start, "start delta present");
        assert_eq!(args, "{}");
    }

    #[test]
    fn message_to_wire_tool_role_always_has_content() {
        // An empty tool result must still send content (empty string) rather
        // than omit it — OpenAI-compatible endpoints require it on tool
        // messages and may reject otherwise.
        let m = Message::tool_result("call_1", "");
        let w = message_to_wire(&m, false);
        assert_eq!(w.role, "tool");
        assert_eq!(w.content, Some(WireContent::Text(String::new())));
    }

    // --- explicit cache marker (llm-cache ticket 03) ----------------------

    #[test]
    fn message_to_wire_system_with_cache_emits_block_array() {
        // cache=true + system message → content serializes as a one-block
        // array carrying `type=text`, the verbatim text and
        // `cache_control.type=ephemeral`.
        let m = Message::text(Role::System, "You are slimcode.");
        let w = message_to_wire(&m, true);
        let json = serde_json::to_string(&w).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let blocks = v["content"].as_array().expect("content is an array");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "You are slimcode.");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn message_to_wire_system_without_cache_stays_plain_string() {
        // cache=false + system message → byte-identical plain string.
        let m = Message::text(Role::System, "You are slimcode.");
        let w = message_to_wire(&m, false);
        assert_eq!(
            w.content,
            Some(WireContent::Text("You are slimcode.".to_string()))
        );
        let json = serde_json::to_string(&w).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["content"], "You are slimcode.");
    }

    #[test]
    fn message_to_wire_non_system_with_cache_uses_array_without_mark() {
        // cache=true + a non-system message: Bailian's explicit cache compares
        // messages as content blocks, so the content must serialize as a
        // one-block array (string form would break the prefix match when a
        // message stops being "last"). The block carries no `cache_control`
        // unless the caller marks it as last.
        let m = Message::text(Role::User, "hello");
        let w = message_to_wire(&m, true);
        assert_eq!(
            w.content,
            Some(WireContent::Blocks(vec![WireContentBlock {
                kind: "text",
                text: "hello".to_string(),
                cache_control: None,
            }]))
        );
        let json = serde_json::to_string(&w).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            v["content"],
            serde_json::json!([{"type": "text", "text": "hello"}])
        );
        assert!(v["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn message_to_wire_empty_system_with_cache_omits_content() {
        // An empty system message must not become a cache block; it keeps the
        // existing omit-content behavior.
        let m = Message::text(Role::System, "");
        let w = message_to_wire(&m, true);
        assert_eq!(w.content, None);
    }

    #[test]
    fn message_to_wire_cache_off_keeps_byte_shape_of_other_roles() {
        // Regression: assistant tool-call empty content, tool messages always
        // carry content, and empty text omission all hold with cache on.
        let m = Message::tool_result("call_1", "");
        let w = message_to_wire(&m, true);
        assert_eq!(w.content, Some(WireContent::Text(String::new())));
        let m = Message::text(Role::User, "");
        let w = message_to_wire(&m, true);
        assert_eq!(w.content, None);
    }

    // --- last-message cache mark (cache-last-message-mark ticket 01) ------

    /// Build the wire request shape the provider posts, for the byte-level
    /// tests below. `parallel_tool_calls` follows whether tools are declared,
    /// matching the provider.
    fn wire_request<'a>(
        messages: Vec<WireMessage<'a>>,
        tools: Option<Vec<WireTool>>,
    ) -> WireRequest<'a> {
        let parallel_tool_calls = tools.is_some();
        WireRequest {
            model: "qwen-plus",
            messages,
            tools,
            parallel_tool_calls,
            max_tokens: None,
            enable_thinking: true,
            temperature: None,
            stream: true,
            stream_options: WireStreamOptions {
                include_usage: true,
            },
        }
    }

    /// A three-message conversation: system + user + assistant reply.
    fn conversation() -> Vec<Message> {
        vec![
            Message::text(Role::System, "You are slimcode."),
            Message::text(Role::User, "hello"),
            Message::text(Role::Assistant, "hi there"),
        ]
    }

    #[test]
    fn messages_to_wire_marks_system_and_last_message() {
        // cache=true: the system message and the last cache-able conversation
        // message both serialize as one-block arrays carrying `cache_control`
        // (pi's `addCacheControlToLastConversationMessage` pattern); every
        // other message keeps the plain one-block array (Bailian requires
        // array-form content for the prefix match to stay stable).
        let msgs = conversation();
        let wire = messages_to_wire(&msgs, true);
        assert_eq!(wire.len(), 3);

        // system → array block with cache_control
        assert_eq!(
            wire[0].content,
            Some(WireContent::Blocks(vec![WireContentBlock {
                kind: "text",
                text: "You are slimcode.".to_string(),
                cache_control: Some(WireCacheControl { kind: "ephemeral" }),
            }]))
        );
        // middle user → array block without cache_control
        assert_eq!(
            wire[1].content,
            Some(WireContent::Blocks(vec![WireContentBlock {
                kind: "text",
                text: "hello".to_string(),
                cache_control: None,
            }]))
        );
        // last assistant → array block with cache_control
        assert_eq!(
            wire[2].content,
            Some(WireContent::Blocks(vec![WireContentBlock {
                kind: "text",
                text: "hi there".to_string(),
                cache_control: Some(WireCacheControl { kind: "ephemeral" }),
            }]))
        );
    }

    #[test]
    fn messages_to_wire_cache_off_keeps_pre_cache_bytes() {
        // cache=false: no marks anywhere, and every message serializes as the
        // plain-string shape of the pre-cache client.
        let msgs = conversation();
        let wire = messages_to_wire(&msgs, false);
        assert_eq!(
            wire[0].content,
            Some(WireContent::Text("You are slimcode.".to_string()))
        );
        assert_eq!(
            wire[1].content,
            Some(WireContent::Text("hello".to_string()))
        );
        assert_eq!(
            wire[2].content,
            Some(WireContent::Text("hi there".to_string()))
        );
    }

    #[test]
    fn messages_to_wire_cache_off_bytes_match_message_to_wire() {
        // The list mapper with cache off must be byte-identical to mapping
        // each message with the single-message mapper (regression: no
        // accidental last-message handling when caching is off).
        let msgs = conversation();
        let list = messages_to_wire(&msgs, false);
        let single: Vec<_> = msgs.iter().map(|m| message_to_wire(m, false)).collect();
        assert_eq!(
            serde_json::to_string(&list).unwrap(),
            serde_json::to_string(&single).unwrap()
        );
    }

    #[test]
    fn messages_to_wire_skips_empty_tail_and_marks_earlier_message() {
        // Tail messages with empty text (an assistant tool-call message and an
        // empty tool result) carry no mark and are skipped; the scan walks to
        // the last cache-able message (the user question) and marks it.
        let mut asst_tool = Message::text(Role::Assistant, "");
        asst_tool.tool_calls = vec![ToolCall {
            id: "call_1".to_string(),
            name: "get_weather".to_string(),
            arguments: "{}".to_string(),
        }];
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            Message::text(Role::User, "what's the weather?"),
            asst_tool.clone(),
            Message::tool_result("call_1", ""),
        ];
        let wire = messages_to_wire(&msgs, true);
        // system marked
        assert!(matches!(
            &wire[0].content,
            Some(WireContent::Blocks(blocks))
                if blocks[0].cache_control.is_some()
        ));
        // the user message is the last cache-able one → marked
        assert!(matches!(
            &wire[1].content,
            Some(WireContent::Blocks(blocks))
                if blocks[0].text == "what's the weather?" && blocks[0].cache_control.is_some()
        ));
        // assistant tool-call message: empty content, no mark
        assert_eq!(wire[2].content, Some(WireContent::Text(String::new())));
        // empty tool result: empty content, no mark
        assert_eq!(wire[3].content, Some(WireContent::Text(String::new())));
    }

    #[test]
    fn messages_to_wire_tool_result_with_content_is_markable() {
        // A tool result carrying text is a cache-able message: when it is the
        // last one, it gets the mark (pi's `addCacheControlToMessage` accepts
        // the tool role the same way).
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            Message::text(Role::User, "weather?"),
            Message::tool_result("call_1", "{\"temp\":\"25C\"}"),
        ];
        let wire = messages_to_wire(&msgs, true);
        assert!(matches!(
            &wire[2].content,
            Some(WireContent::Blocks(blocks))
                if blocks[0].text == "{\"temp\":\"25C\"}" && blocks[0].cache_control.is_some()
        ));
    }

    #[test]
    fn messages_to_wire_empty_tool_result_not_markable() {
        // The scan must never mark an empty tool result: its content stays the
        // empty string and the previous message (the user) gets the mark.
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            Message::text(Role::User, "weather?"),
            Message::tool_result("call_1", ""),
        ];
        let wire = messages_to_wire(&msgs, true);
        assert!(matches!(
            &wire[1].content,
            Some(WireContent::Blocks(blocks)) if blocks[0].cache_control.is_some()
        ));
        assert_eq!(wire[2].content, Some(WireContent::Text(String::new())));
    }

    #[test]
    fn messages_to_wire_only_system_marked_when_no_markable_message() {
        // A conversation whose tail is all empty-text messages leaves the
        // system message as the only marked one.
        let mut asst_tool = Message::text(Role::Assistant, "");
        asst_tool.tool_calls = vec![ToolCall {
            id: "call_1".to_string(),
            name: "get_weather".to_string(),
            arguments: "{}".to_string(),
        }];
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            asst_tool,
            Message::tool_result("call_1", ""),
        ];
        let wire = messages_to_wire(&msgs, true);
        assert!(matches!(
            &wire[0].content,
            Some(WireContent::Blocks(blocks)) if blocks[0].cache_control.is_some()
        ));
        assert_eq!(wire[1].content, Some(WireContent::Text(String::new())));
        assert_eq!(wire[2].content, Some(WireContent::Text(String::new())));
    }

    #[test]
    fn messages_to_wire_bytes_are_deterministic_and_locked() {
        // Byte-determinism contract: the same messages + tools + cache flag
        // must serialize to byte-identical requests (a cached prefix must stay
        // stable across turns — nothing time- or order-dependent may leak in).
        let msgs = conversation();
        let a = serde_json::to_string(&wire_request(messages_to_wire(&msgs, true), None)).unwrap();
        let b = serde_json::to_string(&wire_request(messages_to_wire(&msgs, true), None)).unwrap();
        assert_eq!(a, b);
        // Lock the full request shape: two `cache_control` markers (system +
        // last message), array-form content throughout, plain block for the
        // middle message.
        assert_eq!(
            a,
            "{\"model\":\"qwen-plus\",\"messages\":[{\"role\":\"system\",\"content\":[{\"type\":\"text\",\"text\":\"You are slimcode.\",\"cache_control\":{\"type\":\"ephemeral\"}}]},{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]},{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"hi there\",\"cache_control\":{\"type\":\"ephemeral\"}}]}],\"stream\":true,\"stream_options\":{\"include_usage\":true}}"
        );
    }

    #[test]
    fn request_bytes_are_deterministic_and_locked_with_tools() {
        // ADR-0016 D5 words the byte-determinism contract over "messages +
        // tools + cache flag": adding the tool declarations must stay
        // byte-stable too (same call shape, same order), so the cached prefix
        // including the tool block keeps matching.
        let msgs = conversation();
        let tools = || {
            vec![tool_to_wire(&ToolSpec::new(
                "get_weather",
                "Get the current weather for a city",
                serde_json::json!({"type": "object"}),
            ))]
        };
        let a = serde_json::to_string(&wire_request(messages_to_wire(&msgs, true), Some(tools())))
            .unwrap();
        let b = serde_json::to_string(&wire_request(messages_to_wire(&msgs, true), Some(tools())))
            .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            a,
            "{\"model\":\"qwen-plus\",\"messages\":[{\"role\":\"system\",\"content\":[{\"type\":\"text\",\"text\":\"You are slimcode.\",\"cache_control\":{\"type\":\"ephemeral\"}}]},{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"hello\"}]},{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"hi there\",\"cache_control\":{\"type\":\"ephemeral\"}}]}],\"tools\":[{\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"description\":\"Get the current weather for a city\",\"parameters\":{\"type\":\"object\"}}}],\"parallel_tool_calls\":true,\"stream\":true,\"stream_options\":{\"include_usage\":true}}"
        );
    }

    #[test]
    fn messages_to_wire_cache_off_request_bytes_match_pre_cache_shape() {
        // cache=false: the full request serializes to the exact pre-cache
        // plain-string shape (regression: no marks, no array-form content).
        let msgs = conversation();
        let bytes =
            serde_json::to_string(&wire_request(messages_to_wire(&msgs, false), None)).unwrap();
        assert_eq!(
            bytes,
            "{\"model\":\"qwen-plus\",\"messages\":[{\"role\":\"system\",\"content\":\"You are slimcode.\"},{\"role\":\"user\",\"content\":\"hello\"},{\"role\":\"assistant\",\"content\":\"hi there\"}],\"stream\":true,\"stream_options\":{\"include_usage\":true}}"
        );
    }

    // --- multimodal content blocks (provider image ticket 03) -------------

    #[test]
    fn message_to_wire_user_mixed_parts_emits_ordered_block_array() {
        // A user message's parts reach the provider in call order: text parts
        // become `text` blocks, image parts become `image_url` blocks carrying
        // their data URL. Array form is required even with cache off.
        let mut m = Message::text(Role::User, "");
        m.parts = vec![
            crate::message::Part::Text {
                text: "look".to_string(),
            },
            crate::message::Part::image("data:image/png;base64,AAA"),
            crate::message::Part::Text {
                text: "then explain".to_string(),
            },
        ];
        let w = message_to_wire(&m, false);
        let v = serde_json::to_value(&w).unwrap();
        assert_eq!(
            v["content"],
            serde_json::json!([
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}},
                {"type": "text", "text": "then explain"}
            ])
        );
    }

    #[test]
    fn message_to_wire_user_pure_image_emits_image_only_array() {
        // An image-only user message reaches the provider as an array holding
        // just the `image_url` block, in both cache modes.
        let m = Message {
            role: Role::User,
            parts: vec![crate::message::Part::image("data:image/png;base64,PURE")],
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        for cache in [false, true] {
            let v = serde_json::to_value(message_to_wire(&m, cache)).unwrap();
            assert_eq!(
                v["content"],
                serde_json::json!([
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,PURE"}}
                ]),
                "cache={cache}"
            );
            assert_eq!(v["role"], "user");
        }
    }

    #[test]
    fn message_to_wire_mixed_parts_are_array_in_both_cache_modes() {
        // Array form is not tied to caching: an image-bearing message must be
        // an array even with cache off, and stay an array with cache on.
        let m = Message {
            role: Role::User,
            parts: vec![
                crate::message::Part::Text {
                    text: "describe".to_string(),
                },
                crate::message::Part::image("data:image/jpeg;base64,AAA"),
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        for cache in [false, true] {
            let v = serde_json::to_value(message_to_wire(&m, cache)).unwrap();
            assert_eq!(v["content"].as_array().unwrap().len(), 2, "cache={cache}");
            assert_eq!(
                v["content"][1]["image_url"]["url"],
                "data:image/jpeg;base64,AAA"
            );
        }
    }

    #[test]
    fn message_to_wire_drops_image_parts_on_non_user_roles() {
        // An Image part on system/assistant/tool never reaches the wire; the
        // message's other content keeps its exact pre-image shape.
        let image = crate::message::Part::image("data:image/png;base64,DROP");

        let mut system = Message::text(Role::System, "sys");
        system.parts.push(image.clone());
        assert_eq!(
            serde_json::to_value(message_to_wire(&system, false)).unwrap()["content"],
            serde_json::json!("sys")
        );
        assert_eq!(
            serde_json::to_value(message_to_wire(&system, true)).unwrap()["content"],
            serde_json::json!([{"type":"text","text":"sys","cache_control":{"type":"ephemeral"}}])
        );

        let mut assistant = Message::text(Role::Assistant, "answer");
        assistant.parts.push(image.clone());
        assert_eq!(
            serde_json::to_value(message_to_wire(&assistant, false)).unwrap()["content"],
            serde_json::json!("answer")
        );
        assert_eq!(
            serde_json::to_value(message_to_wire(&assistant, true)).unwrap()["content"],
            serde_json::json!([{"type":"text","text":"answer"}])
        );

        let mut tool = Message::tool_result("call_1", "{\"ok\":true}");
        tool.parts.push(image);
        let v = serde_json::to_value(message_to_wire(&tool, false)).unwrap();
        assert_eq!(v["content"], serde_json::json!("{\"ok\":true}"));
        assert_eq!(v["tool_call_id"], "call_1");
        assert_eq!(
            serde_json::to_value(message_to_wire(&tool, true)).unwrap()["content"],
            serde_json::json!([{"type":"text","text":"{\"ok\":true}"}])
        );
    }

    #[test]
    fn message_to_wire_assistant_tool_call_with_image_keeps_empty_content() {
        // Tool-call assistant messages keep their empty-content shape even if
        // an Image part is present; neither the image nor content leaks out.
        let mut m = Message::text(Role::Assistant, "");
        m.parts
            .push(crate::message::Part::image("data:image/png;base64,DROP"));
        m.tool_calls = vec![ToolCall {
            id: "call_1".to_string(),
            name: "get_weather".to_string(),
            arguments: "{}".to_string(),
        }];
        let v = serde_json::to_value(message_to_wire(&m, true)).unwrap();
        assert_eq!(v["content"], serde_json::json!(""));
        assert_eq!(v["tool_calls"][0]["id"], "call_1");
    }

    #[test]
    fn message_to_wire_text_only_parts_keep_concatenated_shape() {
        // Walking parts for images must not split a text-only message into
        // several blocks: its wire bytes stay exactly as before.
        let m = Message {
            role: Role::User,
            parts: vec![
                crate::message::Part::Text {
                    text: "a".to_string(),
                },
                crate::message::Part::Text {
                    text: "b".to_string(),
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        assert_eq!(
            serde_json::to_value(message_to_wire(&m, false)).unwrap()["content"],
            serde_json::json!("ab")
        );
        assert_eq!(
            serde_json::to_value(message_to_wire(&m, true)).unwrap()["content"],
            serde_json::json!([{"type":"text","text":"ab"}])
        );
    }

    // --- cache marker on the last content block (ticket 04) ---------------

    /// A user message built from ordered parts (the shape `chat` produces).
    fn user_with_parts(parts: Vec<Part>) -> Message {
        Message {
            role: Role::User,
            parts,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    #[test]
    fn messages_to_wire_marks_final_image_block_of_multimodal_message() {
        // With caching on, the last cache-able message carries the marker on
        // its LAST content block. Here that block is an image_url block; the
        // preceding text block stays byte-identical to the unmarked form.
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            user_with_parts(vec![
                Part::Text {
                    text: "look".to_string(),
                },
                Part::image("data:image/png;base64,AAA"),
            ]),
        ];
        let wire = messages_to_wire(&msgs, true);
        let v = serde_json::to_value(&wire[1]).unwrap();
        let blocks = v["content"].as_array().expect("array content");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "text");
        assert!(blocks[0].get("cache_control").is_none());
        assert_eq!(blocks[1]["type"], "image_url");
        assert_eq!(blocks[1]["image_url"]["url"], "data:image/png;base64,AAA");
        assert_eq!(blocks[1]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn messages_to_wire_pure_image_message_is_cache_endpoint() {
        // A user message holding only an image has no text, yet it can still
        // be the cache endpoint; the widened predicate keeps it markable and
        // the tail scan still skips the empty tool result after it.
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            user_with_parts(vec![Part::image("data:image/png;base64,PURE")]),
            Message::tool_result("call_1", ""),
        ];
        let wire = messages_to_wire(&msgs, true);
        let v = serde_json::to_value(&wire[1]).unwrap();
        let blocks = v["content"].as_array().expect("array content");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "image_url");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
        // The empty tool result stays unmarked and keeps its empty string.
        assert_eq!(
            serde_json::to_value(&wire[2]).unwrap()["content"],
            serde_json::json!("")
        );
        // With caching off the same message has no marker.
        let off = messages_to_wire(&msgs, false);
        let off_v = serde_json::to_value(&off[1]).unwrap();
        assert!(
            off_v["content"][0].get("cache_control").is_none(),
            "cache off must not mark"
        );
    }

    #[test]
    fn messages_to_wire_marks_final_text_block_of_multimodal_message() {
        // The same one rule covers a text final block: the marker lands on the
        // last block whatever its kind, never on an earlier block.
        let msgs = vec![
            Message::text(Role::System, "You are slimcode."),
            user_with_parts(vec![
                Part::image("data:image/png;base64,AAA"),
                Part::Text {
                    text: "explain".to_string(),
                },
            ]),
        ];
        let wire = messages_to_wire(&msgs, true);
        let v = serde_json::to_value(&wire[1]).unwrap();
        let blocks = v["content"].as_array().expect("array content");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "image_url");
        assert!(blocks[0].get("cache_control").is_none());
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "explain");
        assert_eq!(blocks[1]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn messages_to_wire_demoted_multimodal_message_loses_only_marker() {
        // A message that stops being last changes by exactly one thing: the
        // marker on its final block. Every other byte stays identical, so the
        // cached prefix still matches (the marker is comparison-exempt).
        let parts = || {
            vec![
                Part::Text {
                    text: "look".to_string(),
                },
                Part::image("data:image/png;base64,AAA"),
            ]
        };
        let marked_msgs = vec![Message::text(Role::System, "sys"), user_with_parts(parts())];
        let demoted_msgs = vec![
            Message::text(Role::System, "sys"),
            user_with_parts(parts()),
            Message::text(Role::Assistant, "answer"),
        ];
        let marked = messages_to_wire(&marked_msgs, true);
        let demoted = messages_to_wire(&demoted_msgs, true);
        let marked_v = serde_json::to_value(&marked[1]).unwrap();
        let demoted_v = serde_json::to_value(&demoted[1]).unwrap();
        let marked_blocks = marked_v["content"].as_array().unwrap();
        let demoted_blocks = demoted_v["content"].as_array().unwrap();
        assert_eq!(marked_blocks.len(), demoted_blocks.len());
        assert_eq!(
            marked_blocks.last().unwrap()["cache_control"]["type"],
            "ephemeral"
        );
        for i in 0..marked_blocks.len() {
            let mut stripped = marked_blocks[i].clone();
            if let Some(obj) = stripped.as_object_mut() {
                obj.remove("cache_control");
            }
            assert_eq!(
                stripped, demoted_blocks[i],
                "block {i} differs beyond the marker"
            );
        }
    }

    #[test]
    fn image_bearing_request_bytes_locked_with_marker_on_last_block() {
        // Lock the full provider body: the marker sits on the final image
        // block with the same `{"type":"ephemeral"}` payload as text blocks.
        let msgs = vec![
            Message::text(Role::System, "sys"),
            user_with_parts(vec![
                Part::Text {
                    text: "look".to_string(),
                },
                Part::image("data:image/png;base64,AAA"),
            ]),
        ];
        let bytes =
            serde_json::to_string(&wire_request(messages_to_wire(&msgs, true), None)).unwrap();
        assert_eq!(
            bytes,
            "{\"model\":\"qwen-plus\",\"messages\":[{\"role\":\"system\",\"content\":[{\"type\":\"text\",\"text\":\"sys\",\"cache_control\":{\"type\":\"ephemeral\"}}]},{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image_url\",\"image_url\":{\"url\":\"data:image/png;base64,AAA\"},\"cache_control\":{\"type\":\"ephemeral\"}}]}],\"stream\":true,\"stream_options\":{\"include_usage\":true}}"
        );
    }

    #[test]
    fn message_with_image_has_no_cache_field_on_domain_model() {
        // The cache marker is a provider-internal wire concern: it must not
        // appear on the domain Message or any Part (ADR-0035 D4).
        let m = user_with_parts(vec![
            Part::Text {
                text: "look".to_string(),
            },
            Part::image("data:image/png;base64,AAA"),
        ]);
        let json = serde_json::to_string(&m).unwrap();
        assert!(
            !json.contains("cache"),
            "domain message leaked a cache field: {json}"
        );
    }

    // --- parallel tool calls (parallel-tool-calls ticket 02) --------------

    #[test]
    fn request_serializes_parallel_tool_calls_when_tools_are_present() {
        // With tools declared, the request opts into parallel tool calls so
        // the model may return several independent calls in one response.
        let tool = ToolSpec::new(
            "get_weather",
            "Get current weather for a city",
            serde_json::json!({"type": "object"}),
        );
        let req = wire_request(Vec::new(), Some(vec![tool_to_wire(&tool)]));
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["parallel_tool_calls"], true);
        assert!(v.get("tools").is_some());
    }

    #[test]
    fn request_omits_parallel_tool_calls_without_tools() {
        // No tools → the flag is omitted entirely: a plain-answer request
        // keeps the exact byte shape it had before parallel support.
        let req = wire_request(Vec::new(), None);
        let v = serde_json::to_value(&req).unwrap();
        assert!(v.get("parallel_tool_calls").is_none());
        assert!(v.get("tools").is_none());
    }

    #[test]
    fn request_omits_max_tokens_when_unset_and_serializes_it_when_set() {
        // The default (None) keeps ordinary requests byte-identical; a
        // one-off request (a compaction summary) carries its cap.
        let req = wire_request(Vec::new(), None);
        assert!(
            serde_json::to_value(&req)
                .unwrap()
                .get("max_tokens")
                .is_none()
        );

        let mut req = wire_request(Vec::new(), None);
        req.max_tokens = Some(2048);
        assert_eq!(serde_json::to_value(&req).unwrap()["max_tokens"], 2048);
    }

    #[test]
    fn request_omits_enable_thinking_when_on_and_serializes_it_when_off() {
        // The default (on) keeps an ordinary request byte-identical; a one-off
        // request that must not spend thinking tokens sends the flag.
        let req = wire_request(Vec::new(), None);
        assert!(
            serde_json::to_value(&req)
                .unwrap()
                .get("enable_thinking")
                .is_none()
        );

        let mut req = wire_request(Vec::new(), None);
        req.enable_thinking = false;
        assert_eq!(
            serde_json::to_value(&req).unwrap()["enable_thinking"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn request_omits_temperature_when_unset_and_serializes_it_when_set() {
        // The default (None) keeps an ordinary request byte-identical; a host
        // that opts into sampling sends a JSON number, carried verbatim (no
        // range clamp — the provider owns the valid range).
        let req = wire_request(Vec::new(), None);
        assert!(
            serde_json::to_value(&req)
                .unwrap()
                .get("temperature")
                .is_none()
        );

        let mut req = wire_request(Vec::new(), None);
        req.temperature = Some(0.5);
        assert_eq!(serde_json::to_value(&req).unwrap()["temperature"], 0.5);
    }

    #[test]
    fn usage_arithmetic_is_field_wise_and_saturating() {
        let before = TokenUsage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: 4,
                cache_creation_input_tokens: 2,
            }),
        };
        let after = TokenUsage {
            prompt_tokens: 30,
            completion_tokens: 12,
            total_tokens: 42,
            prompt_tokens_details: Some(PromptTokensDetails {
                cached_tokens: 9,
                cache_creation_input_tokens: 2,
            }),
        };
        let delta = after.saturating_sub(&before);
        assert_eq!(delta.prompt_tokens, 20);
        assert_eq!(delta.completion_tokens, 7);
        assert_eq!(delta.total_tokens, 27);
        assert_eq!(delta.cached_tokens(), 5);
        assert_eq!(delta.cache_creation_tokens(), 0);
        // Adding the delta back reproduces `after`.
        assert_eq!(before.saturating_add(&delta), after);
        // A counter that moved backwards clamps instead of wrapping.
        assert_eq!(before.saturating_sub(&after).prompt_tokens, 0);
        // Details stay absent when neither side has any.
        let none = TokenUsage::default();
        assert!(none.saturating_sub(&none).prompt_tokens_details.is_none());
        assert!(none.saturating_add(&none).prompt_tokens_details.is_none());
        // One side present is enough to keep the block.
        assert_eq!(before.saturating_add(&none).cached_tokens(), 4);
        assert_eq!(before.saturating_sub(&none).cached_tokens(), 4);
        assert_eq!(none.saturating_add(&before).cached_tokens(), 4);
    }

    // --- the FFI wire shape (ADR-0023) -------------------------------------

    #[test]
    fn usage_round_trips_through_the_ffi_wire_shape() {
        // The FFI `usage` event carries exactly this object (the spec's ABI
        // contract section); `Serialize` is additive for that contract
        // (ADR-0023).
        let wire = serde_json::json!({
            "prompt_tokens": 12,
            "completion_tokens": 3,
            "total_tokens": 15,
            "prompt_tokens_details": {
                "cached_tokens": 4,
                "cache_creation_input_tokens": 1,
            },
        });
        let usage: TokenUsage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            (
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.total_tokens
            ),
            (12, 3, 15),
            "the existing Deserialize side still reads the wire object"
        );
        assert_eq!(serde_json::to_value(usage).unwrap(), wire);
    }

    #[test]
    fn absent_usage_details_serialize_as_null_not_zero() {
        // The endpoint omitting the details must stay visible on the wire so
        // hosts can tell "no cache accounting" from "zero cached tokens".
        let value = serde_json::to_value(TokenUsage::default()).unwrap();
        assert_eq!(value["prompt_tokens"], 0);
        assert_eq!(value["prompt_tokens_details"], serde_json::Value::Null);
    }

    #[test]
    fn prompt_tokens_details_serializes_to_the_ffi_wire_shape() {
        let details = PromptTokensDetails {
            cached_tokens: 4,
            cache_creation_input_tokens: 1,
        };
        assert_eq!(
            serde_json::to_value(details).unwrap(),
            serde_json::json!({
                "cached_tokens": 4,
                "cache_creation_input_tokens": 1,
            })
        );
    }
}
