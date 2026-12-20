//! Workspace path sandbox and protected-document refusal seam (ADR-0038 D1).
//!
//! Path resolution runs first: a user path is canonicalized against the
//! workspace and an escape is rejected. Protected-document classification runs
//! only after a path has resolved to a workspace-relative document, so the two
//! decisions cannot drift and a `..` never slips into a classification.

use std::path::{Component, Path, PathBuf};

/// The one writable memory landing document — the funnel the reacting model
/// uses for durable facts, deliberately excluded from the protected set.
pub const MEMORY_DOCUMENT: &str = "memory/MEMORY.md";

/// Which rule protects a document; only the refusal wording differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectedKind {
    /// A bootstrapped identity / built-in document defined by the host.
    Bootstrap,
    /// A document the product layer owns (`skills/*/SKILL.md`, custom
    /// `memory/*.md`).
    Managed,
}

/// Classify a workspace-relative document path. Comparison is ASCII
/// case-insensitive (the default macOS filesystem is case-insensitive), and
/// `memory/MEMORY.md` is checked first so the custom-memory rule cannot swallow
/// the writable funnel. `protected_docs` is the host-owned bootstrap list.
pub fn classify(relative_path: &str, protected_docs: &[&str]) -> Option<ProtectedKind> {
    let lower = relative_path.to_ascii_lowercase();
    if lower == MEMORY_DOCUMENT.to_ascii_lowercase() {
        return None;
    }
    if protected_docs
        .iter()
        .any(|doc| doc.eq_ignore_ascii_case(relative_path))
    {
        return Some(ProtectedKind::Bootstrap);
    }
    if lower.starts_with("skills/") && lower.ends_with("/skill.md") {
        return Some(ProtectedKind::Managed);
    }
    if let Some(rest) = lower.strip_prefix("memory/")
        && rest.ends_with(".md")
        && !rest.contains('/')
    {
        return Some(ProtectedKind::Managed);
    }
    None
}

/// Workspace-relative, `/`-separated form of an already-resolved path.
/// Returns `None` for anything that is not a plain path inside the workspace;
/// path resolution has already rejected escapes before this runs.
fn relative_document_path(resolved: &Path, workspace_dir: &Path) -> Option<String> {
    let root = workspace_dir.canonicalize().ok()?;
    let relative = resolved.strip_prefix(&root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Refusal text for `resolved` when it names a protected document. `None`
/// means writable, so the caller proceeds as before. A `Some` value is a
/// normal tool result (never an error): the run keeps going, the model sees
/// why nothing happened and what to do instead.
pub fn refusal_text(relative: &str, kind: ProtectedKind) -> String {
    let (what, hint) = match kind {
        ProtectedKind::Bootstrap => (
            "a protected identity document -- edits to it are owner-only",
            "tell the owner what you wanted to change",
        ),
        ProtectedKind::Managed => (
            "a managed document -- edits to it are owner-only",
            "the product layer will promote it from there, or tell the owner what you wanted to change",
        ),
    };
    format!(
        "REFUSED: `{relative}` is {what}. Nothing was written. Do not retry with another \
         tool or path; record durable facts in `{MEMORY_DOCUMENT}` and {hint}."
    )
}

/// Resolve a user path against the workspace, then classify it as a protected
/// document. Resolution runs first on purpose: an escaping path is rejected
/// before any document rule sees it.
pub struct WorkspaceSandbox {
    workspace_dir: PathBuf,
}

impl WorkspaceSandbox {
    pub fn new(workspace_dir: impl Into<PathBuf>) -> Self {
        Self {
            workspace_dir: workspace_dir.into(),
        }
    }

    pub fn workspace_dir(&self) -> &Path {
        &self.workspace_dir
    }

    /// Resolve a user-provided path so it stays inside the workspace. Existing
    /// paths are canonicalized; non-existent paths walk up to the nearest
    /// existing ancestor and re-check the remaining components for `..`.
    pub fn validate_path_sandbox(&self, user_path: &str) -> Result<PathBuf, String> {
        let workspace_abs = self.workspace_dir.canonicalize().map_err(|e| {
            format!("Workspace directory does not exist or cannot be accessed: {e}")
        })?;
        let clean = user_path.trim_start_matches('/');
        let joined = workspace_abs.join(clean);
        if let Ok(resolved) = joined.canonicalize() {
            if !resolved.starts_with(&workspace_abs) {
                return Err(format!("Path escapes workspace directory: {user_path}"));
            }
            return Ok(resolved);
        }
        let mut ancestor = joined.clone();
        while !ancestor.exists() {
            match ancestor.parent() {
                Some(parent) => ancestor = parent.to_path_buf(),
                None => break,
            }
        }
        let ancestor_abs = ancestor
            .canonicalize()
            .map_err(|e| format!("Cannot resolve base directory for '{user_path}': {e}"))?;
        if !ancestor_abs.starts_with(&workspace_abs) {
            return Err(format!("Path escapes workspace directory: {user_path}"));
        }
        let remaining = joined
            .strip_prefix(&ancestor)
            .map_err(|_| format!("Cannot resolve path relative to workspace: {user_path}"))?;
        for comp in remaining.components() {
            if let Component::ParentDir = comp {
                return Err(format!(
                    "Path escapes workspace directory via '..': {user_path}"
                ));
            }
        }
        Ok(joined)
    }

    /// Refuse a write to a protected document. Call this with the already
    /// resolved path from [`WorkspaceSandbox::validate_path_sandbox`].
    pub fn refusal_for_write(&self, resolved: &Path, protected_docs: &[&str]) -> Option<String> {
        let relative = relative_document_path(resolved, &self.workspace_dir)?;
        classify(&relative, protected_docs).map(|kind| refusal_text(&relative, kind))
    }

    /// Resolve then guard in one step: `Err` carries either the sandbox escape
    /// or the protected-document refusal. This is the seam a file write/edit
    /// tool calls after parsing its `path` argument.
    pub fn resolve_and_guard(
        &self,
        user_path: &str,
        protected_docs: &[&str],
    ) -> Result<PathBuf, String> {
        let resolved = self.validate_path_sandbox(user_path)?;
        if let Some(refusal) = self.refusal_for_write(&resolved, protected_docs) {
            return Err(refusal);
        }
        Ok(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slimcode-path-sandbox-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("memory")).unwrap();
        std::fs::create_dir_all(dir.join("skills/demo")).unwrap();
        std::fs::write(dir.join("SOUL.md"), "identity").unwrap();
        std::fs::write(dir.join("memory/MEMORY.md"), "writable").unwrap();
        std::fs::write(dir.join("skills/demo/SKILL.md"), "skill").unwrap();
        dir
    }

    #[test]
    fn ordinary_paths_resolve_inside_the_workspace() {
        let ws = workspace("ok");
        let sandbox = WorkspaceSandbox::new(&ws);
        let resolved = sandbox.validate_path_sandbox("memory/MEMORY.md").unwrap();
        assert!(resolved.starts_with(std::fs::canonicalize(&ws).unwrap()));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_nonexistent_path_still_resolves_within_the_workspace() {
        let ws = workspace("new");
        let sandbox = WorkspaceSandbox::new(&ws);
        let resolved = sandbox.validate_path_sandbox("memory/new-note.md").unwrap();
        assert_eq!(
            resolved,
            std::fs::canonicalize(&ws)
                .unwrap()
                .join("memory/new-note.md")
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn escapes_are_rejected_after_resolution() {
        let ws = workspace("escape");
        let sandbox = WorkspaceSandbox::new(&ws);
        assert!(sandbox.validate_path_sandbox("../outside.txt").is_err());
        assert!(
            sandbox
                .validate_path_sandbox("memory/../../outside.txt")
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn protected_documents_are_refused_but_memory_md_is_writable() {
        let ws = workspace("protected");
        let sandbox = WorkspaceSandbox::new(&ws);
        let protected = ["AGENTS.md", "SOUL.md", "USER.md", "TOOLS.md"];
        let resolved = sandbox.validate_path_sandbox("SOUL.md").unwrap();
        let refusal = sandbox.refusal_for_write(&resolved, &protected);
        assert!(refusal.unwrap().contains("REFUSED"), "identity doc refused");

        let writable = sandbox.validate_path_sandbox("memory/MEMORY.md").unwrap();
        assert!(sandbox.refusal_for_write(&writable, &protected).is_none());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn skill_and_custom_memory_docs_are_dream_protected() {
        let ws = workspace("dream");
        let sandbox = WorkspaceSandbox::new(&ws);
        let skill = sandbox
            .validate_path_sandbox("skills/demo/SKILL.md")
            .unwrap();
        assert!(
            sandbox
                .refusal_for_write(&skill, &[])
                .unwrap()
                .contains("owner-only")
        );
        let custom = sandbox.validate_path_sandbox("memory/custom.md").unwrap();
        assert!(sandbox.refusal_for_write(&custom, &[]).is_some());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn protected_check_runs_after_path_resolution() {
        let ws = workspace("order");
        let sandbox = WorkspaceSandbox::new(&ws);
        // The path is an escape, so it cannot be classified as a protected
        // document — the refusal must come from resolution, not the doc rule.
        let escaped = sandbox.validate_path_sandbox("../SOUL.md");
        assert!(escaped.is_err(), "resolution rejects the escape first");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn resolve_and_guard_combines_both_steps() {
        let ws = workspace("guard");
        let sandbox = WorkspaceSandbox::new(&ws);
        let protected = ["SOUL.md"];
        assert!(sandbox.resolve_and_guard("notes.txt", &protected).is_ok());
        let refused = sandbox.resolve_and_guard("SOUL.md", &protected);
        assert!(refused.is_err(), "protected write is refused");
        assert!(refused.unwrap_err().contains("REFUSED"));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
