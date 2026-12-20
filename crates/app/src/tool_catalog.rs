//! ToolCatalog: name → factory, separating which tools exist from which tools
//! a run mounts (ADR-0038 D7, ticket 10).
//!
//! A run freezes its tool table at registration time and shares it across the
//! loop, so it cannot add or remove tools safely. Instead every run assembles
//! its own tool set from this catalog. A per-run [`ToolOverrides`] wins over
//! the catalog for the names it carries and may name a tool the catalog does
//! not know at all — that is how a one-run, host-bound tool exists for exactly
//! one nested run and nowhere else.

use std::collections::HashMap;
use std::sync::Arc;

use crate::Tool;

/// Factory producing a fresh tool instance for a single run.
pub type ToolFactory = Arc<dyn Fn() -> Option<Tool> + Send + Sync>;

/// Per-run factories that take precedence over the catalog for this run only.
#[derive(Clone, Default)]
pub struct ToolOverrides {
    factories: HashMap<String, ToolFactory>,
}

impl ToolOverrides {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, name: impl Into<String>, factory: ToolFactory) {
        self.factories.insert(name.into(), factory);
    }

    pub fn get(&self, name: &str) -> Option<&ToolFactory> {
        self.factories.get(name)
    }

    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.factories.keys().cloned().collect();
        names.sort();
        names
    }
}

impl std::fmt::Debug for ToolOverrides {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ToolOverrides").field(&self.names()).finish()
    }
}

/// The registry of tool factories available to nested runs.
#[derive(Clone, Default)]
pub struct ToolCatalog {
    factories: HashMap<String, ToolFactory>,
}

impl ToolCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool factory under `name` (replacing any prior entry).
    pub fn register(&mut self, name: impl Into<String>, factory: ToolFactory) {
        self.factories.insert(name.into(), factory);
    }

    pub fn contains(&self, name: &str) -> bool {
        self.factories.contains_key(name)
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.factories.keys().cloned().collect();
        names.sort();
        names
    }

    /// Assemble exactly `wanted`, skipping names the catalog does not know.
    pub fn build(&self, wanted: &[String]) -> Vec<Tool> {
        self.build_with_overrides(wanted, &ToolOverrides::new())
    }

    /// Assemble exactly `wanted`, where `overrides` wins over the catalog for
    /// the names it carries. A name in neither place is skipped: validation
    /// happened before the run started (see `AgentDefinition::validate_tools`).
    pub fn build_with_overrides(&self, wanted: &[String], overrides: &ToolOverrides) -> Vec<Tool> {
        let mut tools = Vec::with_capacity(wanted.len());
        for name in wanted {
            let factory = overrides.get(name).or_else(|| self.factories.get(name));
            if let Some(tool) = factory.and_then(|factory| factory()) {
                tools.push(tool);
            }
        }
        tools
    }
}

impl std::fmt::Debug for ToolCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCatalog")
            .field("names", &self.names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_is_empty() {
        let catalog = ToolCatalog::new();
        assert!(catalog.names().is_empty());
        assert!(!catalog.contains("anything"));
    }
}
