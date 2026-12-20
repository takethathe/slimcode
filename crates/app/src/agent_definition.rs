//! Agent definitions: `agents/<name>.md` scanning, frontmatter parsing and
//! validation (ADR-0038 D7, ticket 10).
//!
//! The frontmatter declares only the *extra* tools an agent needs on top of
//! the default set, so adding a tool to the catalog never invalidates every
//! definition. Declaring a tool that does not exist — or one of the two
//! reserved tools — rejects the whole agent: a half-capable agent fails in the
//! middle of a task in a way that looks like the model misusing a tool.
//!
//! The registry is data only. A host turns [`AgentRegistry::prompt_section`]
//! into a context injection and hands a chosen definition to the
//! [`SubagentRuntime`](crate::subagent::SubagentRuntime); nothing here drives a
//! run or touches the loop.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Tools a subagent may never declare. `cron` would let a task create timers
/// behind the trigger layer's back; `subagent` would let the concurrency cap
/// multiply itself.
pub const FORBIDDEN_AGENT_TOOLS: &[&str] = &["cron", "subagent"];

/// Default subagent tool set: every name the host says is known, plus the two
/// bot-side tools every subagent may use, minus the reserved names. Sorted and
/// deduplicated so the mounted schema is stable across runs.
pub fn default_tool_set(known: &[String]) -> Vec<String> {
    let mut names = known.to_vec();
    names.push("message".to_string());
    names.push("memory_search".to_string());
    names.retain(|n| !FORBIDDEN_AGENT_TOOLS.contains(&n.as_str()));
    names.sort();
    names.dedup();
    names
}

/// A validated agent definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinition {
    /// Matches the file stem; also the `subagent` tool's `agent` argument.
    pub name: String,
    /// One line, rendered in `# Available Agents`.
    pub description: String,
    /// Tools appended to the default set.
    pub tools: Vec<String>,
    /// Whether finished runs are delivered back to the origin conversation.
    pub deliver: bool,
    /// Explicit Thinking override: `None` inherits the provider default.
    pub thinking: Option<bool>,
    /// Hard per-run timeout (seconds), applied at loop boundaries.
    pub timeout_secs: u64,
    /// The markdown body, used verbatim as the system prompt.
    pub system_prompt: String,
    /// The file the definition was loaded from.
    pub path: PathBuf,
}

impl AgentDefinition {
    /// Effective tool names for one run: default set plus declared increments.
    pub fn tool_names(&self, default_set: &[String]) -> Vec<String> {
        let mut names: Vec<String> = default_set.to_vec();
        names.extend(self.tools.iter().cloned());
        names.sort();
        names.dedup();
        names
    }
}

/// Why a definition was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentDefError {
    MissingName,
    MissingDescription,
    UnknownTool(String),
    ForbiddenTool(String),
    InvalidThinking(String),
}

impl std::fmt::Display for AgentDefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingName => write!(f, "missing `name` in frontmatter"),
            Self::MissingDescription => write!(f, "missing `description` in frontmatter"),
            Self::UnknownTool(t) => write!(f, "declares unregistered tool '{t}'"),
            Self::ForbiddenTool(t) => write!(f, "declares reserved tool '{t}'"),
            Self::InvalidThinking(v) => write!(
                f,
                "invalid `thinking` value '{v}' (expected `true` or `false`)"
            ),
        }
    }
}

impl std::error::Error for AgentDefError {}

/// Result of scanning the agents directory: usable definitions plus the
/// rejections that were recorded instead of silently dropped.
#[derive(Debug, Clone, Default)]
pub struct AgentRegistry {
    agents: BTreeMap<String, AgentDefinition>,
    rejected: Vec<(String, AgentDefError)>,
}

impl AgentRegistry {
    /// Build a registry from already-parsed definitions (used by hosts that
    /// keep definitions in code rather than on disk).
    pub fn from_definitions(definitions: impl IntoIterator<Item = AgentDefinition>) -> Self {
        let mut registry = Self::default();
        for def in definitions {
            registry.agents.insert(def.name.clone(), def);
        }
        registry
    }

    pub fn get(&self, name: &str) -> Option<&AgentDefinition> {
        self.agents.get(name)
    }

    pub fn names(&self) -> Vec<String> {
        self.agents.keys().cloned().collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = &AgentDefinition> {
        self.agents.values()
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Rejected `(file stem, reason)` pairs, in scan order.
    pub fn rejected(&self) -> &[(String, AgentDefError)] {
        &self.rejected
    }

    /// Markdown body of `# Available Agents`, or `None` when no agent is
    /// usable (the whole section is omitted then). A host injects this into
    /// the system prompt through the preset's hook seam.
    pub fn prompt_section(&self) -> Option<String> {
        if self.agents.is_empty() {
            return None;
        }
        let mut lines = vec![
            "# Available Agents".to_string(),
            String::new(),
            "A subagent runs a task in its own session with its own tool set and reports back here later.".to_string(),
            "Start one with the `subagent` tool; the call returns immediately.".to_string(),
            String::new(),
        ];
        for agent in self.agents.values() {
            lines.push(format!("- **{}** — {}", agent.name, agent.description));
        }
        lines.push(String::new());
        lines.push(
            "Reach for a subagent when the task needs a tool you don't have, or when it should outlive this turn."
                .to_string(),
        );
        Some(lines.join("\n"))
    }
}

/// Parse frontmatter + body of an agent definition file.
///
/// `stem` is the file name without `.md`; it is the canonical agent name, so a
/// mismatched `name:` field cannot shadow another file. The `name:` key is
/// still required so a typo is caught rather than silently ignored.
pub fn parse_agent(
    content: &str,
    stem: &str,
    path: &Path,
) -> Result<AgentDefinition, AgentDefError> {
    let (front, body) = split_frontmatter(content).ok_or(AgentDefError::MissingName)?;
    let mut description = String::new();
    let mut declared_name = String::new();
    let mut tools: Vec<String> = Vec::new();
    let mut deliver = true;
    let mut thinking = None;
    let mut timeout_secs = 600u64;

    for line in front.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("name:") {
            declared_name = rest.trim().trim_matches('"').to_string();
        } else if let Some(rest) = line.strip_prefix("description:") {
            description = rest.trim().trim_matches('"').to_string();
        } else if let Some(rest) = line.strip_prefix("tools:") {
            tools = parse_list(rest);
        } else if let Some(rest) = line.strip_prefix("deliver:") {
            deliver = rest.trim() != "false";
        } else if let Some(rest) = line.strip_prefix("thinking:") {
            match rest.trim() {
                "true" => thinking = Some(true),
                "false" => thinking = Some(false),
                value => return Err(AgentDefError::InvalidThinking(value.to_string())),
            }
        } else if let Some(rest) = line.strip_prefix("timeout_secs:")
            && let Ok(v) = rest.trim().parse::<u64>()
        {
            timeout_secs = v.max(1);
        }
    }

    if declared_name.is_empty() {
        return Err(AgentDefError::MissingName);
    }
    if description.is_empty() {
        return Err(AgentDefError::MissingDescription);
    }

    Ok(AgentDefinition {
        name: stem.to_string(),
        description,
        tools,
        deliver,
        thinking,
        timeout_secs,
        system_prompt: body.trim().to_string(),
        path: path.to_path_buf(),
    })
}

/// Split the leading `---\n … \n---\n` block from the markdown body.
pub fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let rest = content.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    Some((&rest[..end], &rest[end + 5..]))
}

fn parse_list(raw: &str) -> Vec<String> {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Validate `def.tools` against the known tool names and the reserved list.
pub fn validate_tools(def: &AgentDefinition, known: &[String]) -> Result<(), AgentDefError> {
    for tool in &def.tools {
        if FORBIDDEN_AGENT_TOOLS.contains(&tool.as_str()) {
            return Err(AgentDefError::ForbiddenTool(tool.clone()));
        }
        if !known.iter().any(|k| k == tool) {
            return Err(AgentDefError::UnknownTool(tool.clone()));
        }
    }
    Ok(())
}

/// Load every `*.md` under `agents_dir`, validating against `known` tool names.
/// Rejected definitions are collected rather than aborting the scan, so one
/// broken file never hides the rest.
pub fn load_registry(agents_dir: &Path, known: &[String]) -> AgentRegistry {
    let mut registry = AgentRegistry::default();
    let entries = match std::fs::read_dir(agents_dir) {
        Ok(entries) => entries,
        Err(_) => return registry,
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    paths.sort();

    for path in paths {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(_) => continue,
        };
        match parse_agent(&content, &stem, &path).and_then(|def| {
            validate_tools(&def, known)?;
            Ok(def)
        }) {
            Ok(def) => {
                registry.agents.insert(def.name.clone(), def);
            }
            Err(err) => registry.rejected.push((stem, err)),
        }
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_split_handles_missing_terminator() {
        assert!(split_frontmatter("no frontmatter").is_none());
        assert!(split_frontmatter("---\nname: x\n").is_none());
        let (front, body) = split_frontmatter("---\nname: x\n---\nbody").unwrap();
        assert_eq!(front, "name: x");
        assert_eq!(body, "body");
    }

    #[test]
    fn tool_names_merges_and_dedups() {
        let def = AgentDefinition {
            name: "x".into(),
            description: "d".into(),
            tools: vec!["b".into(), "c".into()],
            deliver: true,
            thinking: None,
            timeout_secs: 600,
            system_prompt: String::new(),
            path: PathBuf::new(),
        };
        assert_eq!(
            def.tool_names(&["a".into(), "b".into()]),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }
}
