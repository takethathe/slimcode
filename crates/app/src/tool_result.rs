//! Tool-result post-processing pipeline (ADR-0038 D1).
//!
//! The pure helpers guarantee a non-empty result, give errors one model-facing
//! shape, persist oversized results under `tool-results/` and return a short
//! head/tail reference. [`ToolResultPipeline`] mounts them on a bot preset's
//! `after_tool` phase through `BotPreset::with_extra_hooks`.

use std::path::{Path, PathBuf};

use slimcode_core::agent::{AfterTool, PhaseHooks};

use crate::Part;
use crate::governance::{PressureAnchor, PressureLimits};

/// Directory (relative to the workspace) where full oversized results land.
pub const TOOL_RESULTS_DIR: &str = "tool-results";

/// Keep at most this many chars at each end of a head/tail truncation.
const HEAD_TAIL_CHUNK: usize = 2000;

/// Replace a semantically empty tool result with a short marker string.
pub fn ensure_nonempty_tool_result(tool_name: &str, content: &str) -> String {
    if content.trim().is_empty() {
        format!("({tool_name} completed with no output)")
    } else {
        content.to_string()
    }
}

/// Format a tool execution error into one model-friendly message. The kernel
/// already prefixes failures with `Error: `, so a leading copy is stripped
/// before the shared suffix is added (no double prefix).
pub fn format_tool_error(error_msg: &str) -> String {
    let reason = error_msg.strip_prefix("Error: ").unwrap_or(error_msg);
    format!("Error: {reason}\n\n[Analyze the error above and try a different approach.]")
}

/// Split `text` at UTF-8 char boundaries into a head of `head_chars` and a
/// tail of `tail_chars`. Shared by the head/tail truncators in this crate so
/// every one of them slices the same way.
pub(crate) fn split_head_tail(
    text: &str,
    head_chars: usize,
    tail_chars: usize,
) -> (String, String) {
    let count = text.chars().count();
    let head = head_chars.min(count);
    let tail = tail_chars.min(count - head);
    let head_end = text
        .char_indices()
        .nth(head)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let tail_start = text
        .char_indices()
        .nth(count - tail)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    (text[..head_end].to_string(), text[tail_start..].to_string())
}

/// Head/tail truncate `text` to `max_chars` characters, keeping both ends and
/// stating how many characters were omitted. UTF-8 safe: the split points are
/// char boundaries. `max_chars == 0` disables truncation.
pub fn truncate_text_head_tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if max_chars == 0 || count <= max_chars {
        return text.to_string();
    }
    let tail = HEAD_TAIL_CHUNK.min(max_chars / 2);
    let head = max_chars - tail;
    let (head_text, tail_text) = split_head_tail(text, head, tail);
    let omitted = count - head - tail;
    format!("{head_text}\n... (truncated, {omitted} chars omitted) ...\n{tail_text}")
}

/// Write a tool result verbatim under `tool-results/<id>.txt`. An existing file
/// is never overwritten (the first, full copy wins). Returns the workspace-
/// relative path on success.
pub fn persist_tool_result_file(
    workspace_dir: &Path,
    tool_call_id: &str,
    content: &str,
) -> std::io::Result<PathBuf> {
    let dir = workspace_dir.join(TOOL_RESULTS_DIR);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{tool_call_id}.txt"));
    if !path.exists() {
        std::fs::write(&path, content)?;
    }
    Ok(path)
}

/// A short, model-facing reference to a persisted result: the full path, the
/// original size and a head preview. A `full` result needs no "read the file"
/// hint, a truncated preview does.
pub fn build_persisted_reference(file_path: &Path, content: &str, preview_max: usize) -> String {
    let preview_end = content
        .char_indices()
        .nth(preview_max)
        .map(|(i, _)| i)
        .unwrap_or(content.len());
    let preview = &content[..preview_end];
    let truncated = content.chars().count() > preview_max;
    let mut reference = format!(
        "[tool output persisted]\nFull output saved to: {}\nOriginal size: {} chars\nPreview:\n{}",
        file_path.display(),
        content.chars().count(),
        preview,
    );
    if truncated {
        reference.push_str("\n...\n(Read the saved file if you need the full output.)");
    }
    reference
}

/// Persist an oversized result and return its reference. Results within
/// `max_chars` are returned unchanged; a failed write leaves the full content
/// in place rather than losing it. `max_chars == 0` disables persistence.
pub fn persist_tool_result(
    workspace_dir: &Path,
    tool_call_id: &str,
    content: &str,
    max_chars: usize,
    preview_chars: usize,
) -> String {
    if max_chars == 0 || content.chars().count() <= max_chars {
        return content.to_string();
    }
    let Ok(path) = persist_tool_result_file(workspace_dir, tool_call_id, content) else {
        return content.to_string();
    };
    build_persisted_reference(&path, content, preview_chars)
}

/// The full tool-result pipeline in one call: guarantee a non-empty result (or
/// a uniform error shape), persist oversized results, then head/tail truncate
/// to the single-result budget. `ok` is the tool's outcome flag.
pub fn process_tool_result(
    workspace_dir: &Path,
    tool_name: &str,
    tool_call_id: &str,
    content: &str,
    ok: bool,
    limits: PressureLimits,
    persist: bool,
) -> String {
    let ensured = if ok {
        ensure_nonempty_tool_result(tool_name, content)
    } else {
        format_tool_error(content)
    };
    let processed = if persist {
        persist_tool_result(
            workspace_dir,
            tool_call_id,
            &ensured,
            limits.single_tool_result_chars,
            limits.persisted_preview_chars,
        )
    } else {
        ensured
    };
    // A persisted reference is already the compact, model-facing form; the
    // budget must not slice the path and preview out of it (idempotent, like
    // governance's persisted placeholder).
    if processed.contains("[tool output persisted]") {
        processed
    } else {
        truncate_text_head_tail(&processed, limits.single_tool_result_chars)
    }
}

/// A reusable, host-configurable pipeline. Clone it into the `with_extra_hooks`
/// factory to mount an `after_tool` hook on a bot preset without editing the
/// preset's internals.
#[derive(Clone)]
pub struct ToolResultPipeline {
    workspace: PathBuf,
    limits: PressureLimits,
    persist: bool,
}

impl ToolResultPipeline {
    /// Build a pipeline anchored at the same window the bot preset's
    /// governance uses, so the single-result budget cannot drift.
    pub fn new(workspace: impl Into<PathBuf>, anchor: &PressureAnchor) -> Self {
        Self {
            workspace: workspace.into(),
            limits: anchor.limits(),
            persist: true,
        }
    }

    /// Override the derived limits (still a host choice over the one anchor).
    pub fn with_limits(mut self, limits: PressureLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Keep results in memory only — never write a `tool-results/` file.
    pub fn without_persist(mut self) -> Self {
        self.persist = false;
        self
    }

    /// Run the pipeline for one result.
    pub fn process(&self, tool_name: &str, call_id: &str, content: &str, ok: bool) -> String {
        process_tool_result(
            &self.workspace,
            tool_name,
            call_id,
            content,
            ok,
            self.limits,
            self.persist,
        )
    }

    /// The `after_tool` hook: rewrite the result message before it enters
    /// history, looking up the tool name from the batch's assistant call.
    pub fn after_tool_hook(&self) -> AfterTool<'static> {
        let pipeline = self.clone();
        AfterTool(Box::new(move |_spec, state, result, ok| {
            let Some(call_id) = result.tool_call_id().map(str::to_string) else {
                return Ok(());
            };
            let tool_name = state
                .messages
                .iter()
                .flat_map(|message| message.tool_calls())
                .find(|call| call.id == call_id)
                .map(|call| call.name.clone())
                .unwrap_or_default();
            let content = result.text_content();
            let processed = pipeline.process(&tool_name, &call_id, &content, ok);
            if let Some(llm) = result.llm_mut() {
                llm.parts = vec![Part::Text { text: processed }];
            }
            Ok(())
        }))
    }

    /// A hook bundle with just this pipeline's `after_tool` hook, ready for
    /// `BotPreset::with_extra_hooks(move || pipeline.phase_hooks())`.
    pub fn phase_hooks(&self) -> PhaseHooks<'static> {
        PhaseHooks {
            after_tool: vec![self.after_tool_hook()],
            ..PhaseHooks::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slimcode-tool-result-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn empty_results_get_a_non_empty_marker() {
        assert_eq!(
            ensure_nonempty_tool_result("echo", ""),
            "(echo completed with no output)"
        );
        assert_eq!(
            ensure_nonempty_tool_result("echo", "   \n"),
            "(echo completed with no output)"
        );
        assert_eq!(ensure_nonempty_tool_result("echo", "ok"), "ok");
    }

    #[test]
    fn errors_use_one_model_facing_shape() {
        let formatted = format_tool_error("disk full");
        assert!(formatted.starts_with("Error: disk full\n"), "{formatted}");
        assert!(formatted.contains("[Analyze the error"), "{formatted}");
    }

    #[test]
    fn long_text_is_truncated_head_and_tail() {
        let text = "A".repeat(100) + "MIDDLE" + &"B".repeat(100);
        let out = truncate_text_head_tail(&text, 40);
        assert!(out.contains("truncated"), "{out}");
        assert!(out.chars().count() < text.chars().count());
        assert!(out.starts_with("AAAA"), "{out}");
        assert!(out.ends_with("BBBB"), "{out}");
        assert_eq!(truncate_text_head_tail("short", 40), "short");
    }

    #[test]
    fn short_results_are_not_persisted() {
        let ws = temp_ws("short");
        let out = persist_tool_result(&ws, "tc-1", "short", 100, 10);
        assert_eq!(out, "short");
        assert!(!ws.join(TOOL_RESULTS_DIR).join("tc-1.txt").exists());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn long_results_are_persisted_with_a_head_preview() {
        let ws = temp_ws("long");
        let content = "X".repeat(500);
        let out = persist_tool_result(&ws, "tc-2", &content, 100, 20);
        let file = ws.join(TOOL_RESULTS_DIR).join("tc-2.txt");
        assert!(file.exists(), "full result written to disk");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
        assert!(out.contains("tool output persisted"), "{out}");
        assert!(out.contains("tool-results/tc-2.txt"), "{out}");
        assert!(out.contains("Preview:"), "{out}");
        assert!(out.chars().count() < content.chars().count());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn pipeline_mounts_as_an_after_tool_hook() {
        use slimcode_core::agent::{AfterTool, PhaseHooks};

        let ws = temp_ws("hook");
        let pipeline = ToolResultPipeline::new(&ws, &crate::governance::PressureAnchor::new(1000))
            .without_persist();
        let hooks: PhaseHooks<'static> = pipeline.phase_hooks();
        assert_eq!(hooks.after_tool.len(), 1, "one after_tool hook mounted");
        let _hook: AfterTool<'static> = pipeline.after_tool_hook();
        let name = pipeline.process("echo", "tc-3", "", true);
        assert_eq!(name, "(echo completed with no output)");
        let _ = std::fs::remove_dir_all(&ws);
    }
}
