//! Category-scoped long-term memory service and the `memory_search` tool.
//!
//! The service owns no product document names: the host supplies every
//! document path, bootstrap template and storage path through [`MemoryLayout`],
//! and the document store itself is a replaceable [`MemoryBackend`]. The
//! default [`MarkdownBackend`] reads and writes plain files, so passing a
//! slimbot-shaped layout keeps existing workspaces byte-compatible. Search
//! builds an in-memory keyword index from the documents the backend exposes;
//! the index is never persisted. See ADR-0038 D5.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Tool;

/// The tool name registered by [`memory_search_tool`].
pub const MEMORY_SEARCH_TOOL_NAME: &str = "memory_search";

/// Default number of search results.
pub const DEFAULT_LIMIT: usize = 10;
/// Hard cap on search results; larger requests are clamped, not rejected.
pub const MAX_LIMIT: usize = 50;

/// The semantic kind of a memory document. Dynamic names (skills, custom
/// categories) are passed separately, so the enum stays a closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCategory {
    Soul,
    User,
    Agent,
    Tools,
    Core,
    Daily,
    Skill,
    Custom,
}

impl MemoryCategory {
    /// Every category in canonical order.
    pub const ALL: [Self; 8] = [
        Self::Soul,
        Self::User,
        Self::Agent,
        Self::Tools,
        Self::Core,
        Self::Daily,
        Self::Skill,
        Self::Custom,
    ];

    /// Canonical lowercase name, matching the serde spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Soul => "soul",
            Self::User => "user",
            Self::Agent => "agent",
            Self::Tools => "tools",
            Self::Core => "core",
            Self::Daily => "daily",
            Self::Skill => "skill",
            Self::Custom => "custom",
        }
    }

    /// Parse a canonical category name.
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.as_str() == raw)
    }
}

impl std::fmt::Display for MemoryCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of a surgical [`MemoryBackend::edit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOutcome {
    /// The old text matched exactly once and was replaced.
    Replaced,
    /// The old text was not found.
    NotFound,
    /// The old text matched more than once; the value is the match count.
    Ambiguous(usize),
}

/// Host-supplied mapping from categories to documents, templates and storage
/// paths. No filename in this struct is chosen by the SDK.
#[derive(Clone, Debug)]
pub struct MemoryLayout {
    fixed: Vec<(MemoryCategory, String)>,
    dynamic: Vec<(MemoryCategory, String)>,
    templates: Vec<(MemoryCategory, String)>,
    search_categories: Vec<MemoryCategory>,
    history_path: PathBuf,
    cursor_path: PathBuf,
    snapshot_dir: PathBuf,
}

impl MemoryLayout {
    /// Start from the host's history, cursor and snapshot paths (all relative
    /// to the workspace). Document paths are added with the builder methods.
    pub fn new(
        history_path: impl Into<PathBuf>,
        cursor_path: impl Into<PathBuf>,
        snapshot_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            fixed: Vec::new(),
            dynamic: Vec::new(),
            templates: Vec::new(),
            search_categories: Vec::new(),
            history_path: history_path.into(),
            cursor_path: cursor_path.into(),
            snapshot_dir: snapshot_dir.into(),
        }
    }

    /// Map a fixed category to one workspace-relative document path.
    pub fn fixed(mut self, category: MemoryCategory, path: impl Into<String>) -> Self {
        self.fixed.retain(|(seen, _)| *seen != category);
        self.fixed.push((category, path.into()));
        self
    }

    /// Map a dynamic category to a path template containing `{name}`.
    pub fn dynamic(mut self, category: MemoryCategory, path: impl Into<String>) -> Self {
        self.dynamic.retain(|(seen, _)| *seen != category);
        self.dynamic.push((category, path.into()));
        self
    }

    /// Supply the bootstrap template for a fixed category.
    pub fn template(mut self, category: MemoryCategory, content: impl Into<String>) -> Self {
        self.templates.retain(|(seen, _)| *seen != category);
        self.templates.push((category, content.into()));
        self
    }

    /// Add a fixed category to the search corpus, in result tie-break order.
    pub fn search_category(mut self, category: MemoryCategory) -> Self {
        if !self.search_categories.contains(&category) {
            self.search_categories.push(category);
        }
        self
    }

    /// Workspace-relative path of one document, if the host mapped it.
    pub fn document_path(&self, category: &MemoryCategory, name: Option<&str>) -> Option<String> {
        match name {
            None => self
                .fixed
                .iter()
                .find(|(seen, _)| seen == category)
                .map(|(_, path)| path.clone()),
            Some(name) => {
                if !is_valid_name(name) {
                    return None;
                }
                self.dynamic
                    .iter()
                    .find(|(seen, _)| seen == category)
                    .map(|(_, template)| template.replace("{name}", name))
            }
        }
    }

    /// Host-supplied bootstrap template, if any.
    pub fn template_for(&self, category: &MemoryCategory) -> Option<&str> {
        self.templates
            .iter()
            .find(|(seen, _)| seen == category)
            .map(|(_, content)| content.as_str())
    }

    /// Fixed categories in the search corpus.
    pub fn search_categories(&self) -> &[MemoryCategory] {
        &self.search_categories
    }

    /// Categories whose documents are addressed by a dynamic name.
    pub fn dynamic_categories(&self) -> Vec<MemoryCategory> {
        self.dynamic.iter().map(|(category, _)| *category).collect()
    }

    /// Path template for a dynamic category.
    pub fn dynamic_path(&self, category: &MemoryCategory) -> Option<&str> {
        self.dynamic
            .iter()
            .find(|(seen, _)| seen == category)
            .map(|(_, template)| template.as_str())
    }

    /// Host-supplied history log path.
    pub fn history_path(&self) -> &Path {
        &self.history_path
    }

    /// Host-supplied history cursor path.
    pub fn cursor_path(&self) -> &Path {
        &self.cursor_path
    }

    /// Host-supplied pre-write snapshot directory.
    pub fn snapshot_dir(&self) -> &Path {
        &self.snapshot_dir
    }
}

/// Dynamic names are a restricted path segment so a name can never escape the
/// host-supplied directory template.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Pluggable document store. Implement it in the host for a database-backed
/// memory; the service and the tool do not depend on files.
pub trait MemoryBackend: Send + Sync {
    /// Backend name, for host introspection.
    fn name(&self) -> &str;

    /// Workspace-relative document path, used for snapshots and search sources.
    fn document_path(&self, category: &MemoryCategory, name: Option<&str>) -> Option<String>;

    /// Host-supplied bootstrap template for `category`, if any.
    fn template(&self, category: &MemoryCategory) -> Option<String>;

    /// Fixed categories in the search corpus.
    fn search_categories(&self) -> Vec<MemoryCategory>;

    /// Categories whose documents carry dynamic names.
    fn dynamic_categories(&self) -> Vec<MemoryCategory>;

    /// Read a whole document; `None` when it does not exist.
    fn get(&self, category: &MemoryCategory, name: Option<&str>) -> Result<Option<String>, String>;

    /// Overwrite a document, creating parent directories as needed.
    fn set(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        content: &str,
    ) -> Result<(), String>;

    /// Replace `old` with `new`; the old text must match exactly once.
    fn edit(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        old: &str,
        new: &str,
    ) -> Result<EditOutcome, String>;

    /// Delete a document; reports whether one existed.
    fn remove(&self, category: &MemoryCategory, name: Option<&str>) -> Result<bool, String>;

    /// Enumerate existing dynamic names for `category`.
    fn list_names(&self, category: &MemoryCategory) -> Result<Vec<String>, String>;

    /// Flush pending writes, if the backend has a durability hook.
    fn sync(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The default backend: whole Markdown documents on disk, at host-supplied
/// paths. Existing slimbot files need no migration when the host passes the
/// matching layout.
pub struct MarkdownBackend {
    root: PathBuf,
    layout: MemoryLayout,
}

impl MarkdownBackend {
    /// Bind a backend to a workspace and a host-owned layout.
    pub fn new(root: impl Into<PathBuf>, layout: MemoryLayout) -> Self {
        Self {
            root: root.into(),
            layout,
        }
    }

    /// The layout this backend was built with.
    pub fn layout(&self) -> &MemoryLayout {
        &self.layout
    }

    fn path(&self, category: &MemoryCategory, name: Option<&str>) -> Result<PathBuf, String> {
        let relative = self
            .layout
            .document_path(category, name)
            .ok_or_else(|| format!("no document mapped for category {category}"))?;
        Ok(self.root.join(relative))
    }
}

impl MemoryBackend for MarkdownBackend {
    fn name(&self) -> &str {
        "markdown"
    }

    fn document_path(&self, category: &MemoryCategory, name: Option<&str>) -> Option<String> {
        self.layout.document_path(category, name)
    }

    fn template(&self, category: &MemoryCategory) -> Option<String> {
        self.layout.template_for(category).map(str::to_string)
    }

    fn search_categories(&self) -> Vec<MemoryCategory> {
        self.layout.search_categories().to_vec()
    }

    fn dynamic_categories(&self) -> Vec<MemoryCategory> {
        self.layout.dynamic_categories()
    }

    fn get(&self, category: &MemoryCategory, name: Option<&str>) -> Result<Option<String>, String> {
        match fs::read_to_string(self.path(category, name)?) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("failed to read memory document: {e}")),
        }
    }

    fn set(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        content: &str,
    ) -> Result<(), String> {
        let path = self.path(category, name)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::write(&path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }

    fn edit(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        old: &str,
        new: &str,
    ) -> Result<EditOutcome, String> {
        if old.is_empty() {
            return Ok(EditOutcome::NotFound);
        }
        let Some(content) = self.get(category, name)? else {
            return Ok(EditOutcome::NotFound);
        };
        let count = content.matches(old).count();
        match count {
            0 => Ok(EditOutcome::NotFound),
            1 => {
                self.set(category, name, &content.replacen(old, new, 1))?;
                Ok(EditOutcome::Replaced)
            }
            _ => Ok(EditOutcome::Ambiguous(count)),
        }
    }

    fn remove(&self, category: &MemoryCategory, name: Option<&str>) -> Result<bool, String> {
        let path = self.path(category, name)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("failed to remove {}: {e}", path.display())),
        }
    }

    fn list_names(&self, category: &MemoryCategory) -> Result<Vec<String>, String> {
        let Some(template) = self.layout.dynamic_path(category) else {
            return Ok(Vec::new());
        };
        let components: Vec<&str> = template.split('/').collect();
        let Some(pos) = components.iter().position(|part| part.contains("{name}")) else {
            return Ok(Vec::new());
        };
        let segment = components[pos];
        let prefix = segment
            .split_once("{name}")
            .map_or("", |(before, _)| before);
        let suffix = segment.split_once("{name}").map_or("", |(_, after)| after);
        let dir = self.root.join(components[..pos].join("/"));
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut names = BTreeSet::new();
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(name) = file
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(suffix))
            else {
                continue;
            };
            if !is_valid_name(name) || !self.root.join(template.replace("{name}", name)).is_file() {
                continue;
            }
            names.insert(name.to_string());
        }
        Ok(names.into_iter().collect())
    }

    fn sync(&self) -> Result<(), String> {
        let _ = fs::File::open(&self.root).and_then(|file| file.sync_all());
        Ok(())
    }
}

/// One append-only history record, disk-compatible with slimbot's
/// `history.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub timestamp: String,
    pub content: String,
}

/// Append-only history log plus its processing cursor.
pub struct HistoryStore {
    history_file: PathBuf,
    cursor_file: PathBuf,
    cursor_cache: Option<usize>,
}

impl HistoryStore {
    /// Bind a store to host-supplied file paths (absolute or workspace-relative
    /// is the caller's choice).
    pub fn new(history_file: impl Into<PathBuf>, cursor_file: impl Into<PathBuf>) -> Self {
        Self {
            history_file: history_file.into(),
            cursor_file: cursor_file.into(),
            cursor_cache: None,
        }
    }

    /// Append one entry with a `YYYY-MM-DD HH:MM` timestamp.
    pub fn append_history(&mut self, entry: &str) -> Result<(), String> {
        if let Some(parent) = self.history_file.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let line = serde_json::to_string(&HistoryEntry {
            timestamp: timestamp(),
            content: entry.to_string(),
        })
        .map_err(|e| format!("failed to serialize history entry: {e}"))?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.history_file)
            .map_err(|e| format!("failed to open history file: {e}"))?;
        writeln!(file, "{line}").map_err(|e| format!("failed to write history entry: {e}"))
    }

    /// Every valid record, in append order. Malformed lines are skipped.
    pub fn read_entries(&self) -> Vec<HistoryEntry> {
        let Ok(text) = fs::read_to_string(&self.history_file) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| serde_json::from_str(line.trim()).ok())
            .collect()
    }

    /// Entries after the first `skip_lines` records.
    pub fn read_unprocessed_history(&self, skip_lines: usize) -> Vec<HistoryEntry> {
        self.read_entries().into_iter().skip(skip_lines).collect()
    }

    /// The newest `max_entries` records; zero means no cap.
    pub fn read_recent_history(&self, max_entries: usize) -> Vec<HistoryEntry> {
        let entries = self.read_entries();
        if max_entries > 0 && entries.len() > max_entries {
            entries[entries.len() - max_entries..].to_vec()
        } else {
            entries
        }
    }

    /// The cursor of the first unprocessed record, defaulting to zero.
    pub fn get_cursor(&mut self) -> usize {
        if let Some(cursor) = self.cursor_cache {
            return cursor;
        }
        let cursor = fs::read_to_string(&self.cursor_file)
            .ok()
            .and_then(|text| text.trim().parse::<usize>().ok())
            .unwrap_or(0);
        self.cursor_cache = Some(cursor);
        cursor
    }

    /// Persist the processing cursor.
    pub fn set_cursor(&mut self, cursor: usize) -> Result<(), String> {
        self.cursor_cache = Some(cursor);
        if let Some(parent) = self.cursor_file.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::write(&self.cursor_file, cursor.to_string())
            .map_err(|e| format!("failed to write history cursor: {e}"))
    }

    /// Drop only the contiguous processed prefix over the size threshold,
    /// always keeping the newest records as context and moving the cursor with
    /// the deleted records.
    pub fn compact_after_processing(&mut self) -> Result<(), String> {
        const KEEP_MINIMUM: usize = 50;
        const MAX_ENTRIES: usize = 2000;
        let entries = self.read_entries();
        if entries.len() < MAX_ENTRIES {
            return Ok(());
        }
        let cursor = self.get_cursor().min(entries.len());
        let keep_from = entries.len().saturating_sub(KEEP_MINIMUM);
        let drop_count = cursor.min(keep_from);
        if drop_count == 0 {
            return Ok(());
        }
        let kept = entries.into_iter().skip(drop_count).collect::<Vec<_>>();
        self.set_cursor(cursor - drop_count)?;
        let tmp = self.history_file.with_extension("jsonl.tmp");
        let mut file = fs::File::create(&tmp)
            .map_err(|e| format!("failed to create {}: {e}", tmp.display()))?;
        for entry in &kept {
            let line = serde_json::to_string(entry)
                .map_err(|e| format!("failed to serialize entry: {e}"))?;
            writeln!(file, "{line}").map_err(|e| format!("failed to write history: {e}"))?;
        }
        file.sync_all()
            .map_err(|e| format!("failed to sync history: {e}"))?;
        fs::rename(&tmp, &self.history_file)
            .map_err(|e| format!("failed to replace history file: {e}"))
    }

    /// Sync the log and cursor files if they exist.
    pub fn sync(&self) -> Result<(), String> {
        for (path, append) in [(&self.history_file, true), (&self.cursor_file, false)] {
            if path.exists() {
                let file = fs::OpenOptions::new()
                    .write(true)
                    .append(append)
                    .open(path)
                    .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
                let _ = file.sync_all();
            }
        }
        Ok(())
    }
}

/// One stored pre-write version of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRef {
    /// Sortable run directory name.
    pub run: String,
    /// Workspace-relative document path.
    pub document: String,
    /// Timestamp of the capture.
    pub at: String,
}

/// Pre-write document snapshots. A write copies the old content here before it
/// is replaced, so a bad pass has a one-step rollback target.
pub struct SnapshotStore {
    workspace: PathBuf,
    root: PathBuf,
}

impl SnapshotStore {
    /// Bind a store to a workspace and a host-supplied relative directory.
    pub fn new(workspace: impl Into<PathBuf>, snapshot_dir: impl AsRef<Path>) -> Self {
        let workspace = workspace.into();
        let root = workspace.join(snapshot_dir);
        Self { workspace, root }
    }

    /// Root directory of the snapshot store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Workspace the snapshot document paths are relative to.
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// Explicitly capture `content` under a run directory for `at`.
    pub fn capture_at(
        &self,
        document: &str,
        content: &str,
        at: &str,
    ) -> Result<SnapshotRef, String> {
        fs::create_dir_all(&self.root)
            .map_err(|e| format!("failed to create {}: {e}", self.root.display()))?;
        for sequence in 0..10_000u32 {
            let run = format!("{at}-{sequence:04}");
            let dir = self.root.join(&run);
            match fs::create_dir(&dir) {
                Ok(()) => {
                    let path = dir.join(document);
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
                    }
                    fs::write(&path, content)
                        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
                    return Ok(SnapshotRef {
                        run,
                        document: document.to_string(),
                        at: at.to_string(),
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("failed to create snapshot run: {e}")),
            }
        }
        Err(format!("could not allocate a snapshot run for {at}"))
    }

    /// Capture the current on-disk content of a document before a write.
    pub fn capture_before_write(&self, document: &str) -> Result<Option<SnapshotRef>, String> {
        match fs::read_to_string(self.workspace.join(document)) {
            Ok(content) => self.capture_at(document, &content, &timestamp()).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("failed to read {document}: {e}")),
        }
    }

    /// All snapshots of one document, oldest first.
    pub fn snapshots(&self, document: &str) -> Result<Vec<SnapshotRef>, String> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Ok(Vec::new());
        };
        let mut snapshots = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join(document).is_file() {
                continue;
            }
            let Some(run) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            snapshots.push(SnapshotRef {
                run: run.to_string(),
                document: document.to_string(),
                at: run.split('-').take(2).collect::<Vec<_>>().join("-"),
            });
        }
        snapshots.sort_by(|a, b| a.run.cmp(&b.run));
        Ok(snapshots)
    }

    /// Content of one snapshot; `None` when it has disappeared.
    pub fn read(&self, reference: &SnapshotRef) -> Result<Option<String>, String> {
        match fs::read_to_string(self.root.join(&reference.run).join(&reference.document)) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("failed to read snapshot: {e}")),
        }
    }

    /// Restore one run, snapshotting the current content first so the rollback
    /// is itself undoable.
    pub fn restore(&self, document: &str, run: &str) -> Result<Option<SnapshotRef>, String> {
        let Some(reference) = self
            .snapshots(document)?
            .into_iter()
            .find(|snapshot| snapshot.run == run)
        else {
            return Ok(None);
        };
        let content = self
            .read(&reference)?
            .ok_or_else(|| format!("snapshot {run}/{document} disappeared"))?;
        self.capture_before_write(document)?;
        let path = self.workspace.join(document);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::write(&path, content).map_err(|e| format!("failed to restore {document}: {e}"))?;
        Ok(Some(reference))
    }
}

/// A document as handed to the search index, with its host-supplied source
/// path.
#[derive(Debug, Clone)]
pub struct DocumentSnapshot {
    pub category: MemoryCategory,
    pub name: Option<String>,
    pub source: String,
    pub content: String,
}

/// A searchable paragraph derived from a memory document (never persisted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub content: String,
    pub category: MemoryCategory,
    pub name: Option<String>,
    pub source: String,
    pub heading: Option<String>,
    hash: u64,
}

/// One entry with its relevance score.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoredEntry {
    pub entry: MemoryEntry,
    pub score: f64,
}

fn fingerprint(documents: &[DocumentSnapshot]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for document in documents {
        document.category.hash(&mut hasher);
        document.name.hash(&mut hasher);
        document.source.hash(&mut hasher);
        document.content.hash(&mut hasher);
    }
    hasher.finish()
}

fn parse_heading(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some(rest.trim().to_string())
}

/// Split a document into paragraph entries; headings set context but are not
/// entries themselves, and fenced code blocks stay whole.
fn parse_document(document: &DocumentSnapshot) -> Vec<MemoryEntry> {
    let content = if document.category == MemoryCategory::Skill
        && document.content.starts_with("---\n")
        && let Some(end) = document.content[4..].find("\n---")
    {
        document.content[4 + end + 4..].to_string()
    } else {
        document.content.clone()
    };
    let mut entries = Vec::new();
    let mut heading: Option<String> = None;
    let mut block: Vec<&str> = Vec::new();
    let mut fence: Option<&str> = None;
    for line in content.lines() {
        if let Some(marker) = fence {
            if line.trim_start().starts_with(marker) {
                fence = None;
                flush_block(&mut block, &mut entries, document, heading.as_deref());
            } else {
                block.push(line);
            }
            continue;
        }
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            flush_block(&mut block, &mut entries, document, heading.as_deref());
            fence = if line.trim_start().starts_with("```") {
                Some("```")
            } else {
                Some("~~~")
            };
            continue;
        }
        if let Some(text) = parse_heading(line) {
            flush_block(&mut block, &mut entries, document, heading.as_deref());
            heading = (!text.is_empty()).then_some(text);
            continue;
        }
        if line.trim().is_empty() {
            flush_block(&mut block, &mut entries, document, heading.as_deref());
        } else {
            block.push(line);
        }
    }
    flush_block(&mut block, &mut entries, document, heading.as_deref());
    entries
}

fn flush_block(
    block: &mut Vec<&str>,
    entries: &mut Vec<MemoryEntry>,
    document: &DocumentSnapshot,
    heading: Option<&str>,
) {
    if block.is_empty() {
        return;
    }
    let content = block.join("\n").trim().to_string();
    block.clear();
    if content.is_empty() {
        return;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .hash(&mut hasher);
    entries.push(MemoryEntry {
        content,
        category: document.category,
        name: document.name.clone(),
        source: document.source.clone(),
        heading: heading.map(str::to_string),
        hash: hasher.finish(),
    });
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF | 0xAC00..=0xD7AF | 0x20000..=0x2FA1F)
}

/// Latin word tokens plus CJK bigrams (a single CJK character stays a unigram).
fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut latin = String::new();
    let mut run = Vec::new();
    let flush_latin = |tokens: &mut Vec<String>, latin: &mut String| {
        if latin.chars().count() >= 2 {
            tokens.push(std::mem::take(latin));
        } else {
            latin.clear();
        }
    };
    let flush_cjk = |tokens: &mut Vec<String>, run: &mut Vec<char>| {
        if run.len() == 1 {
            tokens.push(run[0].to_string());
        } else {
            for pair in run.windows(2) {
                tokens.push(pair.iter().collect());
            }
        }
        run.clear();
    };
    for c in text.chars() {
        if is_cjk(c) {
            flush_latin(&mut tokens, &mut latin);
            run.push(c);
        } else if c.is_alphanumeric() {
            flush_cjk(&mut tokens, &mut run);
            for lower in c.to_lowercase() {
                latin.push(lower);
            }
        } else {
            flush_latin(&mut tokens, &mut latin);
            flush_cjk(&mut tokens, &mut run);
        }
    }
    flush_latin(&mut tokens, &mut latin);
    flush_cjk(&mut tokens, &mut run);
    tokens
}

#[derive(Default)]
struct KeywordIndex {
    entries: Vec<MemoryEntry>,
    postings: HashMap<String, Vec<(usize, u32)>>,
    lengths: Vec<usize>,
    avg_len: f64,
}

impl KeywordIndex {
    fn rebuild(&mut self, documents: &[DocumentSnapshot]) {
        let entries: Vec<MemoryEntry> = documents.iter().flat_map(parse_document).collect();
        let mut postings: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
        let mut lengths = Vec::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            let mut counts: HashMap<String, u32> = HashMap::new();
            for token in tokenize(&entry.content) {
                *counts.entry(token).or_insert(0) += 1;
            }
            if let Some(heading) = &entry.heading {
                for token in tokenize(heading) {
                    *counts.entry(token).or_insert(0) += 2;
                }
            }
            lengths.push(counts.values().sum::<u32>().max(1) as usize);
            for (token, tf) in counts {
                postings.entry(token).or_default().push((idx, tf));
            }
        }
        self.avg_len = if lengths.is_empty() {
            1.0
        } else {
            (lengths.iter().sum::<usize>() as f64 / lengths.len() as f64).max(1.0)
        };
        self.entries = entries;
        self.postings = postings;
        self.lengths = lengths;
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        category: Option<&MemoryCategory>,
    ) -> Vec<ScoredEntry> {
        if self.entries.is_empty() || query.trim().is_empty() {
            return Vec::new();
        }
        let trimmed = query.trim();
        let mut scored = if trimmed.chars().count() == 1 && is_cjk(trimmed.chars().next().unwrap())
        {
            let ch = trimmed.chars().next().unwrap();
            self.entries
                .iter()
                .filter(|entry| category.is_none_or(|filter| entry.category == *filter))
                .filter_map(|entry| {
                    let body = entry.content.matches(ch).count() as f64;
                    let heading = entry
                        .heading
                        .as_deref()
                        .map(|h| h.matches(ch).count())
                        .unwrap_or(0) as f64;
                    (body + 2.0 * heading > 0.0).then(|| ScoredEntry {
                        entry: entry.clone(),
                        score: body + 2.0 * heading,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            let mut tokens = tokenize(trimmed);
            tokens.sort();
            tokens.dedup();
            if tokens.is_empty() {
                return Vec::new();
            }
            const K1: f64 = 1.2;
            const B: f64 = 0.75;
            let n = self.entries.len() as f64;
            let mut scores: HashMap<usize, f64> = HashMap::new();
            for token in tokens {
                let Some(list) = self.postings.get(&token) else {
                    continue;
                };
                let idf = ((n - list.len() as f64 + 0.5) / (list.len() as f64 + 0.5) + 1.0).ln();
                for (idx, tf) in list {
                    let len = self.lengths[*idx] as f64;
                    let tf = *tf as f64;
                    let denom = tf + K1 * (1.0 - B + B * len / self.avg_len);
                    *scores.entry(*idx).or_insert(0.0) += idf * (tf * (K1 + 1.0)) / denom;
                }
            }
            scores
                .into_iter()
                .filter_map(|(idx, score)| {
                    let entry = self.entries.get(idx)?.clone();
                    (category.is_none_or(|filter| entry.category == *filter))
                        .then_some(ScoredEntry { entry, score })
                })
                .collect::<Vec<_>>()
        };
        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.entry.source.cmp(&b.entry.source))
                .then_with(|| a.entry.heading.cmp(&b.entry.heading))
                .then_with(|| a.entry.hash.cmp(&b.entry.hash))
        });
        scored.truncate(limit);
        scored
    }
}

/// The facade hosts use: category document I/O, effective-content reads,
/// derived keyword search, pre-write snapshots and an append-only history with
/// a processing cursor.
pub struct MemoryService {
    backend: Box<dyn MemoryBackend>,
    history: HistoryStore,
    snapshots: SnapshotStore,
    layout: MemoryLayout,
    index: KeywordIndex,
    index_fingerprint: Option<u64>,
}

impl MemoryService {
    /// Build a service with the default Markdown backend over a host layout.
    pub fn new(root: impl Into<PathBuf>, layout: MemoryLayout) -> Self {
        let root = root.into();
        let history = HistoryStore::new(
            root.join(layout.history_path()),
            root.join(layout.cursor_path()),
        );
        let snapshots = SnapshotStore::new(&root, layout.snapshot_dir());
        let backend = Box::new(MarkdownBackend::new(&root, layout.clone()));
        Self::with_backend(backend, history, snapshots, layout)
    }

    /// Build a service over a host-supplied backend and stores.
    pub fn with_backend(
        backend: Box<dyn MemoryBackend>,
        history: HistoryStore,
        snapshots: SnapshotStore,
        layout: MemoryLayout,
    ) -> Self {
        Self {
            backend,
            history,
            snapshots,
            layout,
            index: KeywordIndex::default(),
            index_fingerprint: None,
        }
    }

    /// Create the host's storage directories.
    pub fn init(&self) -> Result<(), String> {
        let workspace = self.snapshots.workspace();
        for relative in [
            self.layout.history_path(),
            self.layout.cursor_path(),
            self.layout.snapshot_dir(),
        ] {
            let path = workspace.join(relative);
            let target = if relative == self.layout.snapshot_dir() {
                path
            } else {
                path.parent()
                    .map_or(workspace.to_path_buf(), Path::to_path_buf)
            };
            fs::create_dir_all(&target)
                .map_err(|e| format!("failed to create {}: {e}", target.display()))?;
        }
        Ok(())
    }

    /// The replaceable backend.
    pub fn backend(&self) -> &dyn MemoryBackend {
        self.backend.as_ref()
    }

    /// The pre-write snapshot store.
    pub fn snapshots(&self) -> &SnapshotStore {
        &self.snapshots
    }

    /// Read one document verbatim.
    pub fn get(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
    ) -> Result<Option<String>, String> {
        self.backend.get(category, name)
    }

    /// Overwrite one document, taking a pre-write snapshot of the old content.
    pub fn set(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        content: &str,
    ) -> Result<(), String> {
        if let Some(document) = self.backend.document_path(category, name) {
            self.snapshots.capture_before_write(&document)?;
        }
        self.backend.set(category, name, content)
    }

    /// Replace one span of a document, snapshotting first.
    pub fn edit(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
        old: &str,
        new: &str,
    ) -> Result<EditOutcome, String> {
        if let Some(document) = self.backend.document_path(category, name) {
            self.snapshots.capture_before_write(&document)?;
        }
        self.backend.edit(category, name, old, new)
    }

    /// Delete one document, snapshotting first.
    pub fn remove(&self, category: &MemoryCategory, name: Option<&str>) -> Result<bool, String> {
        if let Some(document) = self.backend.document_path(category, name) {
            self.snapshots.capture_before_write(&document)?;
        }
        self.backend.remove(category, name)
    }

    /// Content worth injecting: missing, blank and unmodified-template
    /// documents all read as `None`.
    pub fn get_effective(
        &self,
        category: &MemoryCategory,
        name: Option<&str>,
    ) -> Result<Option<String>, String> {
        let Some(content) = self.backend.get(category, name)? else {
            return Ok(None);
        };
        if content.trim().is_empty()
            || self
                .backend
                .template(category)
                .is_some_and(|template| template.trim() == content.trim())
        {
            return Ok(None);
        }
        Ok(Some(content))
    }

    /// Search memory documents for the best-matching paragraphs. The index is
    /// rebuilt lazily whenever the documents' content fingerprint changes; a
    /// category filter narrows the result set, it is not a permission gate.
    pub fn search(
        &mut self,
        query: &str,
        limit: Option<usize>,
        category: Option<&MemoryCategory>,
    ) -> Result<Vec<ScoredEntry>, String> {
        let limit = limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        if limit == 0 || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut documents = Vec::new();
        for fixed in self.backend.search_categories() {
            if let Some(content) = self.backend.get(&fixed, None)? {
                documents.push(DocumentSnapshot {
                    source: self
                        .backend
                        .document_path(&fixed, None)
                        .unwrap_or_else(|| fixed.as_str().to_string()),
                    category: fixed,
                    name: None,
                    content,
                });
            }
        }
        for dynamic in self.backend.dynamic_categories() {
            for name in self.backend.list_names(&dynamic)? {
                if let Some(content) = self.backend.get(&dynamic, Some(&name))? {
                    documents.push(DocumentSnapshot {
                        source: self
                            .backend
                            .document_path(&dynamic, Some(&name))
                            .unwrap_or_else(|| format!("{dynamic}/{name}")),
                        category: dynamic,
                        name: Some(name),
                        content,
                    });
                }
            }
        }
        let fingerprint = fingerprint(&documents);
        if self.index_fingerprint != Some(fingerprint) {
            self.index.rebuild(&documents);
            self.index_fingerprint = Some(fingerprint);
        }
        Ok(self.index.search(query, limit, category))
    }

    /// Append one history entry.
    pub fn append_history(&mut self, entry: &str) -> Result<(), String> {
        self.history.append_history(entry)
    }

    /// All history entries in append order.
    pub fn read_entries(&self) -> Vec<HistoryEntry> {
        self.history.read_entries()
    }

    /// Entries after the first `skip_lines` records.
    pub fn read_unprocessed_history(&self, skip_lines: usize) -> Vec<HistoryEntry> {
        self.history.read_unprocessed_history(skip_lines)
    }

    /// Newest `max_entries` records; zero means no cap.
    pub fn read_recent_history(&self, max_entries: usize) -> Vec<HistoryEntry> {
        self.history.read_recent_history(max_entries)
    }

    /// The cursor of the first unprocessed history entry.
    pub fn get_history_cursor(&mut self) -> usize {
        self.history.get_cursor()
    }

    /// Persist the processing cursor.
    pub fn set_history_cursor(&mut self, cursor: usize) -> Result<(), String> {
        self.history.set_cursor(cursor)
    }

    /// Compact history once it crosses the size threshold.
    pub fn compact_history_after_processing(&mut self) -> Result<(), String> {
        self.history.compact_after_processing()
    }

    /// Flush the document backend and the history files.
    pub fn sync_all(&self) -> Result<(), String> {
        self.backend.sync()?;
        self.history.sync()
    }
}

/// Parse the optional `limit` argument of `memory_search`.
fn parse_limit(args: &Value) -> Result<Option<usize>, String> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let n = value
                .as_i64()
                .ok_or_else(|| format!("invalid limit '{value}': expected a positive integer"))?;
            if n < 1 {
                return Err(format!("invalid limit {n}: expected a positive integer"));
            }
            Ok(Some((n as usize).min(MAX_LIMIT)))
        }
    }
}

/// Parse the optional category filter of `memory_search`.
fn parse_category(args: &Value) -> Result<Option<MemoryCategory>, String> {
    match args.get("category") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let raw = value
                .as_str()
                .ok_or_else(|| format!("invalid category '{value}': expected a string"))?;
            MemoryCategory::from_str_opt(raw)
                .map(Some)
                .ok_or_else(|| {
                    format!("unknown category '{raw}'; allowed: soul, user, agent, tools, core, daily, skill, custom")
                })
        }
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let half = max_chars / 2;
    let (head, tail) = crate::tool_result::split_head_tail(text, half, half);
    format!("{head}…{tail}")
}

fn format_results(query: &str, results: &[ScoredEntry]) -> String {
    let plural = if results.len() == 1 {
        "entry"
    } else {
        "entries"
    };
    let mut lines = vec![format!(
        "{} memory {plural} matched \"{query}\":",
        results.len()
    )];
    for scored in results {
        let content = truncate(&scored.entry.content, 240).replace('\n', " ");
        let heading = scored
            .entry
            .heading
            .as_deref()
            .map_or_else(String::new, |heading| format!("{heading} — "));
        lines.push(format!(
            "- [{}] {heading}{content}  ({})",
            scored.entry.category, scored.entry.source
        ));
    }
    lines.join("\n")
}

/// Build the read-only `memory_search` tool over a shared memory service. The
/// tool is mountable by any host; the code preset does not add it to its
/// default tool set. Every outcome follows the Tool outcome contract — a
/// failure carries the shared `Error: ` prefix and `ok: false`.
pub fn memory_search_tool(memory: Arc<Mutex<MemoryService>>) -> Tool {
    Tool::new(
        MEMORY_SEARCH_TOOL_NAME,
        "Search long-term memory documents for paragraphs relevant to a query \
         (Chinese and English are both supported). Read-only.",
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Keywords to search for. Chinese and English are both supported."
                },
                "category": {
                    "type": "string",
                    "enum": MemoryCategory::ALL.iter().map(MemoryCategory::as_str).collect::<Vec<_>>(),
                    "description": "Optional filter limiting the search to one memory category."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of entries to return (default 10, maximum 50)."
                }
            },
            "required": ["query"]
        }),
        move |args| {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "Missing required argument: query".to_string())?
                .trim()
                .to_string();
            if query.is_empty() {
                return Ok("No memory entries matched: the query is empty.".to_string());
            }
            let category = parse_category(&args)?;
            let limit = parse_limit(&args)?;
            let results = memory
                .lock()
                .map_err(|_| "memory service lock poisoned".to_string())?
                .search(&query, limit, category.as_ref())?;
            if results.is_empty() {
                return Ok(format!("No memory entries matched \"{query}\"."));
            }
            Ok(format_results(&query, &results))
        },
    )
}

/// Format a UTC timestamp as `YYYY-MM-DD HH:MM`, the slimbot history shape.
fn timestamp() -> String {
    crate::session::format_minute(crate::session::unix_secs(SystemTime::now()))
}
