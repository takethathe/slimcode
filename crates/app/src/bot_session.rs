//! Bot session store: slimbot-compatible, project-independent session
//! persistence (ADR-0038 D4).
//!
//! A session is one `<id>.jsonl` file of role-tagged message lines plus a
//! `<id>.meta.json` sidecar carrying the consolidation cursor, the last
//! summary and the observed chars-per-token ratio. Both shapes are the ones
//! slimbot already writes, so old files load unchanged. Session ids are
//! `{channel}:{chat_id}`; the store never rewrites a log on append, and a
//! consolidation cursor only skips leading lines on load (physically evicting
//! them belongs to the turn-end component in a later ticket).
//!
//! An **ephemeral session** is memory-only: every write is a no-op and there
//! is no sidecar to consolidate. Dropping it (or calling [`BotSession::finish`]
//! at the end of a run) discards it entirely. Scheduling and per-session
//! serial queues stay in the host; this module is only storage.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::now_rfc3339;

/// Cold-start chars-per-token ratio used until a session observes real usage.
pub const DEFAULT_CHAR_PER_TOKEN_RATIO: f64 = 3.0;

fn default_char_per_token_ratio() -> f64 {
    DEFAULT_CHAR_PER_TOKEN_RATIO
}

static NEXT_TMP_FILE: AtomicUsize = AtomicUsize::new(0);

/// Metadata that travels with every slimbot message on disk. Unknown fields
/// are ignored so existing JSONL files stay readable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotMessageMeta {
    #[serde(default)]
    timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
}

impl BotMessageMeta {
    fn new() -> Self {
        Self {
            timestamp: now_rfc3339(),
            approval_id: None,
            origin: None,
        }
    }
}

/// One content block of a multi-modal user message; the `type` tag and field
/// names are slimbot's on-disk contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotContentBlock {
    Text {
        text: String,
    },
    Image {
        mime_type: String,
        base64_data: String,
    },
}

/// User message content: an old plain string or a list of typed blocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BotContent {
    Plain(String),
    Multi(Vec<BotContentBlock>),
}

impl BotContent {
    /// First text block of a multi-modal value, or the whole plain string.
    pub fn as_text(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            Self::Multi(blocks) => blocks
                .iter()
                .find_map(|block| match block {
                    BotContentBlock::Text { text } => Some(text.as_str()),
                    BotContentBlock::Image { .. } => None,
                })
                .unwrap_or(""),
        }
    }
}

impl From<String> for BotContent {
    fn from(value: String) -> Self {
        Self::Plain(value)
    }
}

/// A tool call as written in an assistant message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// One message in a bot session's append-only log. The `role` tag, field names
/// and omitted-optionals match slimbot's `Message` serde shape byte for byte.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum BotMessage {
    System {
        #[serde(flatten)]
        meta: BotMessageMeta,
        content: String,
    },
    User {
        #[serde(flatten)]
        meta: BotMessageMeta,
        content: BotContent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime_content: Option<String>,
    },
    Assistant {
        #[serde(flatten)]
        meta: BotMessageMeta,
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_calls: Option<Vec<BotToolCall>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking_blocks: Option<Vec<Value>>,
    },
    Tool {
        #[serde(flatten)]
        meta: BotMessageMeta,
        content: String,
        tool_call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

impl BotMessage {
    /// A plain-text user message stamped with the current time.
    pub fn user(content: impl Into<String>) -> Self {
        Self::User {
            meta: BotMessageMeta::new(),
            content: BotContent::Plain(content.into()),
            runtime_content: None,
        }
    }

    /// An assistant message, with or without a tool batch.
    pub fn assistant(content: Option<String>, tool_calls: Option<Vec<BotToolCall>>) -> Self {
        Self::Assistant {
            meta: BotMessageMeta::new(),
            content,
            tool_calls,
            reasoning_content: None,
            thinking_blocks: None,
        }
    }

    /// A tool result answering `tool_call_id`.
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::Tool {
            meta: BotMessageMeta::new(),
            content: content.into(),
            tool_call_id: tool_call_id.into(),
            name: None,
        }
    }

    /// A system message (rarely persisted; replay may encounter one).
    pub fn system(content: impl Into<String>) -> Self {
        Self::System {
            meta: BotMessageMeta::new(),
            content: content.into(),
        }
    }

    /// The role as it appears on disk.
    pub fn role(&self) -> &'static str {
        match self {
            Self::System { .. } => "system",
            Self::User { .. } => "user",
            Self::Assistant { .. } => "assistant",
            Self::Tool { .. } => "tool",
        }
    }

    /// The message's timestamp (empty on old files that carried none).
    pub fn timestamp(&self) -> &str {
        match self {
            Self::System { meta, .. }
            | Self::User { meta, .. }
            | Self::Assistant { meta, .. }
            | Self::Tool { meta, .. } => &meta.timestamp,
        }
    }

    /// Visible text: the first text block for multi-modal user messages.
    pub fn text_content(&self) -> &str {
        match self {
            Self::System { content, .. } => content,
            Self::User { content, .. } => content.as_text(),
            Self::Assistant { content, .. } => content.as_deref().unwrap_or(""),
            Self::Tool { content, .. } => content,
        }
    }

    /// Tool calls carried by an assistant message (empty on other roles).
    pub fn tool_calls(&self) -> &[BotToolCall] {
        static NONE: &[BotToolCall] = &[];
        match self {
            Self::Assistant { tool_calls, .. } => tool_calls.as_deref().unwrap_or(NONE),
            _ => NONE,
        }
    }

    /// The tool call this result answers (tool messages only).
    pub fn tool_call_id(&self) -> Option<&str> {
        match self {
            Self::Tool { tool_call_id, .. } => Some(tool_call_id),
            _ => None,
        }
    }

    /// The approval id stamped on a pending proposal's tool result.
    pub fn approval_id(&self) -> Option<&str> {
        match self {
            Self::System { meta, .. }
            | Self::User { meta, .. }
            | Self::Assistant { meta, .. }
            | Self::Tool { meta, .. } => meta.approval_id.as_deref(),
        }
    }

    /// Stamp an approval id on this message without changing its on-disk
    /// content. The marker remains in the text so an SDK history replay keeps
    /// the same pin identity.
    pub fn with_approval_id(mut self, approval_id: impl Into<String>) -> Self {
        let meta = match &mut self {
            Self::System { meta, .. }
            | Self::User { meta, .. }
            | Self::Assistant { meta, .. }
            | Self::Tool { meta, .. } => meta,
        };
        meta.approval_id = Some(approval_id.into());
        self
    }
}

fn message_content_chars(message: &BotMessage) -> usize {
    match message {
        BotMessage::System { content, .. } => content.len(),
        BotMessage::User { content, .. } => match content {
            BotContent::Plain(text) => text.len(),
            BotContent::Multi(blocks) => blocks
                .iter()
                .map(|block| match block {
                    BotContentBlock::Text { text } => text.len(),
                    BotContentBlock::Image { base64_data, .. } => base64_data.len(),
                })
                .sum(),
        },
        BotMessage::Assistant {
            content,
            tool_calls,
            ..
        } => {
            let text = content.as_deref().map_or(0, str::len);
            let calls = tool_calls.as_ref().map_or(0, |calls| {
                calls
                    .iter()
                    .map(|call| {
                        call.id.len()
                            + call.name.len()
                            + serde_json::to_string(&call.args).map_or(0, |s| s.len())
                    })
                    .sum()
            });
            text + calls
        }
        BotMessage::Tool { content, .. } => content.len(),
    }
}

/// The meta sidecar: consolidation cursor, persisted line count, token-ratio
/// calibration and the last consolidation summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BotSessionMeta {
    /// Number of leading JSONL lines already consolidated and skipped on load.
    #[serde(default)]
    pub consolidated_lines: usize,
    /// Total lines in the log; aligned from disk when absent.
    #[serde(default)]
    pub total_persisted: usize,
    /// Average characters per token observed from the last provider call.
    #[serde(default = "default_char_per_token_ratio")]
    pub char_per_token_ratio: f64,
    /// Summary text from the last consolidation round.
    #[serde(default)]
    pub last_summary: Option<String>,
}

impl Default for BotSessionMeta {
    fn default() -> Self {
        Self {
            consolidated_lines: 0,
            total_persisted: 0,
            char_per_token_ratio: DEFAULT_CHAR_PER_TOKEN_RATIO,
            last_summary: None,
        }
    }
}

impl BotSessionMeta {
    /// "(nothing)" and empty summaries mean "no summary", as in slimbot.
    pub fn set_last_summary(&mut self, summary: &str) {
        self.last_summary = if summary.is_empty() || summary == "(nothing)" {
            None
        } else {
            Some(summary.to_string())
        };
    }

    /// Recalibrate the ratio against the current history and a prompt's tokens.
    /// Keeps the previous value when either side has nothing to measure.
    pub fn update_token_ratio(&mut self, messages: &[BotMessage], prompt_tokens: u32) {
        let chars: usize = messages.iter().map(message_content_chars).sum();
        if chars > 0 && prompt_tokens > 0 {
            self.char_per_token_ratio = chars as f64 / f64::from(prompt_tokens);
        }
    }
}

/// One bot session: an id, its in-memory history, meta and an ephemeral flag.
#[derive(Clone, Debug, PartialEq)]
pub struct BotSession {
    id: String,
    messages: Vec<BotMessage>,
    meta: BotSessionMeta,
    ephemeral: bool,
}

impl BotSession {
    /// A store-backed session with empty history and default meta.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            messages: Vec::new(),
            meta: BotSessionMeta::default(),
            ephemeral: false,
        }
    }

    /// A memory-only session: the store writes nothing for it.
    pub fn ephemeral(id: impl Into<String>) -> Self {
        Self {
            ephemeral: true,
            ..Self::new(id)
        }
    }

    /// The `{channel}:{chat_id}` id (or a plain id for older sessions).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The in-memory history, including messages not yet persisted.
    pub fn messages(&self) -> &[BotMessage] {
        &self.messages
    }

    /// The session meta, mirrored from the sidecar on load.
    pub fn meta(&self) -> &BotSessionMeta {
        &self.meta
    }

    /// Mutable meta access for the consolidation/turn-end components.
    pub fn meta_mut(&mut self) -> &mut BotSessionMeta {
        &mut self.meta
    }

    /// Whether this session is memory-only.
    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    /// Add a message to the in-memory history without writing to disk.
    pub fn push_message(&mut self, message: BotMessage) {
        self.messages.push(message);
    }

    /// Replace the in-memory history. The consolidation turn-end component
    /// uses this to evict the span it just summarized; the append-only log is
    /// left intact and the cursor in meta skips the evicted prefix on load.
    pub fn replace_messages(&mut self, messages: Vec<BotMessage>) {
        self.messages = messages;
    }

    /// Skip the first `lines` lines of the log when loading.
    pub fn set_consolidation_cursor(&mut self, lines: usize) {
        self.meta.consolidated_lines = lines;
    }

    /// Store a consolidation summary (empty / "(nothing)" clears it).
    pub fn set_last_summary(&mut self, summary: &str) {
        self.meta.set_last_summary(summary);
    }

    /// Override the observed chars-per-token ratio.
    pub fn set_char_per_token_ratio(&mut self, ratio: f64) {
        self.meta.char_per_token_ratio = ratio;
    }

    /// Recalibrate the ratio from the current history and a prompt's tokens.
    pub fn update_token_ratio(&mut self, prompt_tokens: u32) {
        self.meta.update_token_ratio(&self.messages, prompt_tokens);
    }

    /// End a run: an ephemeral session drops its history and meta; a persisted
    /// session keeps both for the next turn.
    pub fn finish(&mut self) {
        if self.ephemeral {
            self.messages.clear();
            self.meta = BotSessionMeta::default();
        }
    }
}

/// A directory holding one `<id>.jsonl` log and `<id>.meta.json` sidecar per
/// bot session. No quotas, no eviction and no scheduling live here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSessionStore {
    root: PathBuf,
}

impl BotSessionStore {
    /// Build a store rooted at `root`; directories are created on first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store's root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Compose a slimbot-style `{channel}:{chat_id}` session id.
    pub fn session_id(channel: &str, chat_id: &str) -> Result<String, String> {
        validate_component(channel, "channel")?;
        validate_component(chat_id, "chat_id")?;
        let id = format!("{channel}:{chat_id}");
        validate_id(&id)?;
        Ok(id)
    }

    /// Path of a session's append-only JSONL log.
    pub fn session_path(&self, id: &str) -> Result<PathBuf, String> {
        validate_id(id)?;
        Ok(self.root.join(format!("{id}.jsonl")))
    }

    /// Path of a session's meta sidecar.
    pub fn meta_path(&self, id: &str) -> Result<PathBuf, String> {
        validate_id(id)?;
        Ok(self.root.join(format!("{id}.meta.json")))
    }

    /// Whether a log exists for `id`.
    pub fn exists(&self, id: &str) -> bool {
        self.session_path(id).is_ok_and(|path| path.exists())
    }

    /// Append one message: one JSON line, never a rewrite. Ephemeral sessions
    /// only take the in-memory push and leave no trace on disk.
    pub fn append(&self, session: &mut BotSession, message: BotMessage) -> Result<(), String> {
        if session.is_ephemeral() {
            session.push_message(message);
            return Ok(());
        }
        let path = self.session_path(&session.id)?;
        let line =
            serde_json::to_string(&message).map_err(|e| format!("serialize message: {e}"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(file, "{line}").map_err(|e| format!("{}: {e}", path.display()))?;
        file.flush()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        session.push_message(message);
        session.meta.total_persisted += 1;
        Ok(())
    }

    /// Write the meta sidecar atomically. Ephemeral sessions write nothing.
    pub fn save_meta(&self, session: &BotSession) -> Result<(), String> {
        if session.is_ephemeral() {
            return Ok(());
        }
        let path = self.meta_path(&session.id)?;
        let content =
            serde_json::to_string(&session.meta).map_err(|e| format!("serialize meta: {e}"))?;
        write_atomic(&path, content.as_bytes())
    }

    /// Read a session's meta sidecar, or `None` for old sessions without one.
    pub fn load_meta(&self, id: &str) -> Result<Option<BotSessionMeta>, String> {
        let path = self.meta_path(id)?;
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let meta = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(meta))
    }

    /// Rewrite the whole log atomically, one JSON line per message. Used when
    /// a kept prefix makes an eviction non-leading (the cursor can only skip a
    /// leading prefix, so the survivors are written out instead). Ephemeral
    /// sessions write nothing.
    pub fn rewrite(&self, session: &BotSession, messages: &[BotMessage]) -> Result<(), String> {
        if session.is_ephemeral() {
            return Ok(());
        }
        let path = self.session_path(&session.id)?;
        let mut content = String::new();
        for message in messages {
            let line =
                serde_json::to_string(message).map_err(|e| format!("serialize message: {e}"))?;
            content.push_str(&line);
            content.push('\n');
        }
        write_atomic(&path, content.as_bytes())
    }

    /// Replay a session: skip the consolidated prefix, decode one message per
    /// remaining non-empty line, and align `total_persisted` with old logs.
    pub fn load(&self, id: &str) -> Result<BotSession, String> {
        let path = self.session_path(id)?;
        let mut meta = self.load_meta(id)?.unwrap_or_default();
        let mut session = BotSession {
            id: id.to_string(),
            messages: Vec::new(),
            meta: std::mem::take(&mut meta),
            ephemeral: false,
        };
        if !path.exists() {
            return Ok(session);
        }
        let file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut skipped = 0usize;
        let mut total_lines = 0usize;
        for (index, line) in BufReader::new(file).lines().enumerate() {
            let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
            if line.trim().is_empty() {
                continue;
            }
            total_lines += 1;
            if skipped < session.meta.consolidated_lines {
                skipped += 1;
                continue;
            }
            let message: BotMessage = serde_json::from_str(line.trim())
                .map_err(|e| format!("{} line {}: {e}", path.display(), index + 1))?;
            session.messages.push(message);
        }
        if session.meta.total_persisted == 0 {
            session.meta.total_persisted = total_lines;
        }
        Ok(session)
    }
}

fn validate_component(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 128 || !value.chars().all(is_safe_char) {
        return Err(format!("invalid {label}: {value:?}"));
    }
    Ok(())
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 256 || id == "." || id == ".." {
        return Err(format!("invalid session id: {id:?}"));
    }
    for part in id.split(':') {
        validate_component(part, "session id")?;
    }
    Ok(())
}

fn is_safe_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "meta.json".to_string());
    let n = NEXT_TMP_FILE.fetch_add(1, Ordering::SeqCst);
    let temp = path.with_file_name(format!(".{name}.tmp-{}-{n}", std::process::id()));
    let result = (|| -> Result<(), String> {
        let mut file = File::create(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("{}: {e}", temp.display()))?;
        file.flush()
            .map_err(|e| format!("{}: {e}", temp.display()))?;
        fs::rename(&temp, path).map_err(|e| format!("{}: {e}", path.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
