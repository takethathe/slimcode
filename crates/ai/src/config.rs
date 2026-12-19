//! Provider configuration, owned by `slimcode-ai`.
//!
//! `ProviderConfig` is pure provider data: api key, base URL, model, the
//! explicit-cache flag and sampling settings (thinking flag, optional
//! temperature). The name is deliberately provider-agnostic: the app /
//! CLI layers must not know which concrete provider they talk to (ADR-0016),
//! and the same config shape rides the `Provider::chat` seam. The endpoint
//! defaults (`DEFAULT_BASE_URL` / `DEFAULT_MODEL`) are owned here, next to the
//! provider that talks to that endpoint. The four-layer precedence resolution
//! (frontend overrides > env > `config.toml` > defaults) — along with the env
//! var names behind it — lives in `slimcode-app::config`, which re-exports
//! these defaults. This crate does not read env or files.

/// Default China-station legacy compatible-mode base URL (no WorkspaceId needed).
pub const DEFAULT_BASE_URL: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1";
/// Recommended default model.
pub const DEFAULT_MODEL: &str = "qwen-plus";

/// Resolved provider configuration (ADR-0016: the provider-owned settings a
/// runner hands across the `chat` seam — the provider instance itself stays
/// stateless).
// `PartialEq` only: the optional `f32` temperature cannot implement `Eq`.
// `assert_eq!` in tests keeps working; no production code needs `Eq`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    /// Explicit context caching (Bailian `cache_control` marker on the system
    /// and last conversation messages). Default on; disable with
    /// `with_cache(false)` to keep request bytes byte-identical to a
    /// non-cache client.
    pub cache: bool,
    /// Optional response cap for this request (the wire `max_tokens`). `None`
    /// omits the field entirely, so ordinary turns keep their byte shape;
    /// one-off requests (compaction summaries) set a conservative cap with
    /// [`ProviderConfig::with_max_tokens`].
    pub max_tokens: Option<u32>,
    /// Whether the model may reason before answering (the wire
    /// `enable_thinking`). On by default; `true` is the provider's own default
    /// too, so the field stays off the wire and ordinary turns keep their byte
    /// shape. A one-off request that only wants the answer body — a Card spec
    /// stream or a compaction summary — forces it off with
    /// [`ProviderConfig::with_thinking`]: thinking tokens would be spent on
    /// reasoning nobody reads and would compete with the response cap.
    pub enable_thinking: bool,
    /// Optional sampling temperature for this request (the wire
    /// `temperature`). `None` omits the field entirely, so ordinary turns keep
    /// their byte shape. The provider owns the valid range and serialization;
    /// this crate only carries the value verbatim, with no clamp and no
    /// finiteness check (the SDK boundary and the kernel backstop reject
    /// non-finite values before they reach a wire).
    pub temperature: Option<f32>,
}

impl ProviderConfig {
    /// Construct explicitly (used by callers with their own config / tests).
    /// Cache and thinking are on by default, no response cap or temperature is
    /// set — call [`ProviderConfig::with_cache`] /
    /// [`ProviderConfig::with_max_tokens`] / [`ProviderConfig::with_thinking`]
    /// / [`ProviderConfig::with_temperature`] to override.
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: base_url.into(),
            model: model.into(),
            cache: true,
            max_tokens: None,
            enable_thinking: true,
            temperature: None,
        }
    }

    /// Builder-style setter for the explicit cache flag (keeps the 3-arg
    /// `new` signature stable so existing call sites do not break).
    pub fn with_cache(mut self, cache: bool) -> Self {
        self.cache = cache;
        self
    }

    /// Builder-style setter for the response cap (the wire `max_tokens`).
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Builder-style setter for the thinking flag (the wire `enable_thinking`).
    pub fn with_thinking(mut self, thinking: bool) -> Self {
        self.enable_thinking = thinking;
        self
    }

    /// Builder-style setter for the sampling temperature (the wire
    /// `temperature`). The value is carried verbatim; the provider owns the
    /// valid range, so no clamping happens here.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// `{base_url}/chat/completions`.
    pub fn chat_completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_defaults_are_the_bailian_station() {
        assert_eq!(
            DEFAULT_BASE_URL,
            "https://dashscope.aliyuncs.com/compatible-mode/v1"
        );
        assert_eq!(DEFAULT_MODEL, "qwen-plus");
    }

    #[test]
    fn chat_completions_url_appends_path() {
        let cfg = ProviderConfig::new("k", "https://x.example.com/compatible-mode/v1/", "m");
        assert_eq!(
            cfg.chat_completions_url(),
            "https://x.example.com/compatible-mode/v1/chat/completions"
        );
    }

    #[test]
    fn new_defaults_cache_on_and_thinking_on() {
        let cfg = ProviderConfig::new("k", "https://x.example.com/v1", "m");
        assert!(cfg.cache, "cache must default to on");
        assert!(cfg.enable_thinking, "thinking must default to on");
    }

    #[test]
    fn with_cache_sets_the_flag() {
        let cfg = ProviderConfig::new("k", "https://x.example.com/v1", "m");
        assert!(cfg.clone().with_cache(true).cache);
        assert!(!cfg.clone().with_cache(false).cache);
    }

    #[test]
    fn max_tokens_defaults_to_unset_and_is_settable() {
        let cfg = ProviderConfig::new("k", "https://x.example.com/v1", "m");
        assert_eq!(cfg.max_tokens, None);
        assert_eq!(cfg.with_max_tokens(2048).max_tokens, Some(2048));
    }

    #[test]
    fn thinking_defaults_to_on_and_can_be_forced_off() {
        let cfg = ProviderConfig::new("k", "https://x.example.com/v1", "m");
        assert!(cfg.enable_thinking);
        assert!(!cfg.clone().with_thinking(false).enable_thinking);
        assert!(cfg.with_thinking(true).enable_thinking);
    }

    #[test]
    fn temperature_defaults_to_unset_and_is_settable() {
        // Temperature is provider-owned: the config only carries it verbatim,
        // with no range clamp and no finiteness check (those belong to the
        // kernel backstop and the SDK boundary).
        let cfg = ProviderConfig::new("k", "https://x.example.com/v1", "m");
        assert_eq!(cfg.temperature, None);
        assert_eq!(cfg.clone().with_temperature(0.3).temperature, Some(0.3));
        assert_eq!(cfg.with_temperature(-5.0).temperature, Some(-5.0));
    }
}
