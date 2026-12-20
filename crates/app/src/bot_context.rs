//! Bot context assembly (ADR-0038 D5): the per-turn system prompt a bot run
//! needs on top of the base instructions — bootstrap templates, effective
//! memory documents, the last consolidation summary, and per-turn runtime
//! context (channel, chat id, origin).
//!
//! The host supplies every string: bootstrap templates and memory documents
//! come from the host's own product layer (the memory service's effective
//! documents), and the runtime context is assembled per turn. Nothing here
//! reads a file or a session store, so a host can replace any piece of the
//! assembly by constructing the [`Context`] itself.

use crate::AgentMessage;
use crate::context::Context;
use slimcode_core::session::{Message, Role};

/// The host-owned inputs to one bot turn's context.
#[derive(Clone, Debug, Default)]
pub struct BotContextInput {
    /// Base system prompt (the host's bot instructions).
    pub base_system: String,
    /// Rendered bootstrap templates, in order.
    pub bootstrap: Vec<String>,
    /// Effective memory documents as `(category, text)` pairs. Only documents
    /// the host considers effective (non-empty, not an unmodified template)
    /// belong here.
    pub memory_documents: Vec<(String, String)>,
    /// The last consolidation summary, written into the system prompt so the
    /// model sees what the evicted span contained.
    pub last_summary: Option<String>,
    /// Per-turn runtime context lines (channel, chat id, origin, ...).
    pub runtime_context: Vec<String>,
}

impl BotContextInput {
    /// Start from a base system prompt with no injections.
    pub fn new(base_system: impl Into<String>) -> Self {
        Self {
            base_system: base_system.into(),
            ..Self::default()
        }
    }

    /// Add rendered bootstrap templates.
    pub fn with_bootstrap<S: Into<String>>(
        mut self,
        bootstrap: impl IntoIterator<Item = S>,
    ) -> Self {
        self.bootstrap.extend(bootstrap.into_iter().map(Into::into));
        self
    }

    /// Add one effective memory document under a category label.
    pub fn with_memory_document(
        mut self,
        category: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        self.memory_documents.push((category.into(), text.into()));
        self
    }

    /// Set the last consolidation summary to inject.
    pub fn with_last_summary(mut self, summary: impl Into<String>) -> Self {
        self.last_summary = Some(summary.into());
        self
    }

    /// Add per-turn runtime context lines.
    pub fn with_runtime_context<S: Into<String>>(
        mut self,
        lines: impl IntoIterator<Item = S>,
    ) -> Self {
        self.runtime_context
            .extend(lines.into_iter().map(Into::into));
        self
    }

    /// Assemble the system prompt: base instructions followed by the injected
    /// sections, in a fixed order so a given host state produces the same
    /// bytes each turn.
    pub fn system_prompt(&self) -> String {
        let mut prompt = self.base_system.clone();
        if !self.bootstrap.is_empty() {
            prompt.push_str("\n\n## Bootstrap\n\n");
            prompt.push_str(&self.bootstrap.join("\n\n"));
            prompt.push('\n');
        }
        if !self.memory_documents.is_empty() {
            prompt.push_str("\n## Memory\n");
            for (category, text) in &self.memory_documents {
                prompt.push_str(&format!("\n### {category}\n\n{text}\n"));
            }
        }
        if let Some(summary) = &self.last_summary {
            prompt.push_str("\n## Consolidated history\n\n");
            prompt.push_str(summary);
            prompt.push('\n');
        }
        if !self.runtime_context.is_empty() {
            prompt.push_str("\n## Runtime context\n\n");
            prompt.push_str(&self.runtime_context.join("\n"));
            prompt.push('\n');
        }
        prompt
    }

    /// Build a [`Context`] for one turn: the assembled system message plus the
    /// supplied history and this turn's prompt.
    pub fn build(self, history: Vec<AgentMessage>, prompt: &str) -> Context {
        let mut messages = history;
        messages.push(AgentMessage::text(Role::User, prompt));
        Context {
            system: Message::text(Role::System, self.system_prompt()),
            messages,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_yields_the_base_prompt_only() {
        let prompt = BotContextInput::new("base").system_prompt();
        assert_eq!(prompt, "base");
    }
}
