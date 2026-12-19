//! The `options_json` → [`AgentSessionOptions`] translation (spec D5).
//!
//! The JSON object keeps the ABI stable when options are added, and
//! `deny_unknown_fields` makes a typo (`api_ky`) a hard error instead of a
//! silent fall-through to the four-layer config. Everything the FFI cannot
//! express across the C ABI — provider / tools / skills injection — stays out
//! on purpose (spec D5): a host's only replaceable external dependency is the
//! HTTP endpoint, via `base_url`.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use slimcode_sdk::{AgentSessionOptions, RunConfig};

/// The options object `slimcode_session_create` accepts. Every field is
/// optional; a missing field falls through to the SDK's own default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FfiOptions {
    /// Working directory the tools and project resolution bind to.
    pub cwd: Option<String>,
    /// Persist the session as a JSONL log; absent means `true` (ADR-0021 D3).
    pub persist: Option<bool>,
    /// Resume an existing persisted session by id (requires `persist: true`).
    pub session_id: Option<String>,
    /// Provider base URL override.
    pub base_url: Option<String>,
    /// Provider model override.
    pub model: Option<String>,
    /// Provider API key override.
    pub api_key: Option<String>,
    /// Explicit context-cache override.
    pub cache: Option<bool>,
    /// Pinned slimcode home directory (session store root, skills, context
    /// files); absent means the process-level `SLIMCODE_HOME` / user home.
    pub home: Option<String>,
    /// Host-owned base system prompt; without `system_prompt_exact` the usual
    /// Environment, project context and Skills sections are still appended.
    pub system_prompt: Option<String>,
    /// Send only the base system prompt (the supplied one, or the SDK default
    /// when absent) as the system message. Defaults to `false`.
    pub system_prompt_exact: Option<bool>,
    /// Static thinking default for loop iteration requests.
    pub thinking: Option<bool>,
    /// Static sampling temperature for loop iteration requests.
    pub temperature: Option<f32>,
    /// Loop guardrails; absent fields keep the SDK's `RunConfig` defaults.
    pub run_config: Option<FfiRunConfig>,
}

/// The nested `run_config` options object. `timeout_ms` is the C ABI's integer
/// millisecond encoding of the SDK's `Duration` timeout.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FfiRunConfig {
    /// Dispatch a tool batch concurrently; SDK default is `true`.
    pub parallel_tools: Option<bool>,
    /// Cap on loop iterations; SDK default is unset.
    pub max_iterations: Option<usize>,
    /// Wall-clock run budget in milliseconds; SDK default is unset.
    pub timeout_ms: Option<u64>,
}

impl FfiOptions {
    /// Parse the UTF-8 JSON object, mapping serde's error (bad syntax, wrong
    /// type, unknown field) to a human-readable message.
    pub fn parse(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|error| format!("invalid options JSON: {error}"))
    }

    /// Translate to SDK options at this single point, through the SDK builders:
    /// `persist` absent means `true`, exactly like the SDK / CLI default, and
    /// every other absent value stays absent so the SDK resolves it.
    pub fn into_agent_options(self) -> AgentSessionOptions {
        let mut options = AgentSessionOptions::new(self.cwd.map(PathBuf::from))
            .with_persist(self.persist.unwrap_or(true));
        if let Some(session_id) = self.session_id {
            options = options.with_session_id(session_id);
        }
        if let Some(base_url) = self.base_url {
            options = options.with_base_url(base_url);
        }
        if let Some(model) = self.model {
            options = options.with_model(model);
        }
        if let Some(api_key) = self.api_key {
            options = options.with_api_key(api_key);
        }
        if let Some(cache) = self.cache {
            options = options.with_cache(cache);
        }
        if let Some(home) = self.home {
            options = options.with_home(PathBuf::from(home));
        }
        if let Some(system_prompt) = self.system_prompt {
            options = options.with_system_prompt(system_prompt);
        }
        if let Some(system_prompt_exact) = self.system_prompt_exact {
            options = options.with_system_exact(system_prompt_exact);
        }
        if let Some(thinking) = self.thinking {
            options = options.with_thinking(thinking);
        }
        if let Some(temperature) = self.temperature {
            options = options.with_temperature(temperature);
        }
        if let Some(run_config) = self.run_config {
            // Start from the SDK defaults and override only the fields the
            // host supplied, so a partial object never fills absent fields.
            // The GUI host repeats this merge from its own TOML shape; a
            // shared type would require an SDK change, which is out of scope.
            let mut sdk_run_config = RunConfig::default();
            if let Some(parallel_tools) = run_config.parallel_tools {
                sdk_run_config.parallel_tools = parallel_tools;
            }
            if let Some(max_iterations) = run_config.max_iterations {
                sdk_run_config.max_iterations = Some(max_iterations);
            }
            if let Some(timeout_ms) = run_config.timeout_ms {
                sdk_run_config.timeout = Some(Duration::from_millis(timeout_ms));
            }
            options = options.with_run_config(sdk_run_config);
        }
        options
    }
}
