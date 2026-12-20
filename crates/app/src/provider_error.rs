//! Provider failure classification and routing (ADR-0038 D1).
//!
//! A failed provider call is classified by HTTP status plus the provider's
//! structured `error.code` / `error.type`, never by echoing a raw response
//! body into a session log. The kind then decides the route: auth/quota alerts
//! the owner, a context-length refusal relieves pressure, and everything else
//! fails in place. Classification and routing are pure so a host can drive
//! them from any provider seam; the effects are host-supplied callbacks.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

/// How a failed provider call should be treated by the retry loop and the
/// owner-facing passthrough. Mirrors slimbot's classification vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderErrorKind {
    /// A blip: rate limit (429), server error (5xx), or a connection/timeout.
    Transient,
    /// Authentication / billing / quota (401/402/403, `insufficient_quota`).
    AuthQuota,
    /// The request exceeded the model's context window.
    ContextLength,
    /// The provider refused on content-policy grounds.
    ContentFilter,
    /// Anything else: fail the turn with the provider's message.
    Other,
}

impl ProviderErrorKind {
    /// Only transient failures qualify for a retry — auth/quota and policy
    /// refusals do not resolve by asking again.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Transient)
    }
}

impl fmt::Display for ProviderErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Transient => "transient",
            Self::AuthQuota => "auth_quota",
            Self::ContextLength => "context_length",
            Self::ContentFilter => "content_filter",
            Self::Other => "other",
        };
        f.write_str(s)
    }
}

/// A classified provider failure: the kind plus the provider's own message.
/// The message is safe to surface and log — the structured `error.message`,
/// never the raw response body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl Error for ProviderError {}

/// The structured fields a provider error response carries. OpenAI-shape
/// bodies nest them under `error`; some gateways put them at the top level.
struct ErrorFields {
    code: Option<String>,
    etype: Option<String>,
    message: Option<String>,
}

impl ErrorFields {
    fn from(body: &str) -> Self {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            return Self {
                code: None,
                etype: None,
                message: None,
            };
        };
        let error = value.get("error").unwrap_or(&value);
        let str_field = |obj: &serde_json::Value, key: &str| {
            obj.get(key).and_then(|v| v.as_str()).map(str::to_string)
        };
        Self {
            code: str_field(error, "code"),
            etype: str_field(error, "type"),
            message: str_field(error, "message").or_else(|| str_field(&value, "message")),
        }
    }
}

/// Classify a failed HTTP response by status plus the provider's structured
/// `error.code` / `error.type`, and extract only the provider's own message.
fn classify_kind(status: u16, code: Option<&str>, etype: Option<&str>) -> ProviderErrorKind {
    if let Some(code) = code {
        match code {
            "context_length_exceeded" | "string_above_max_length" => {
                return ProviderErrorKind::ContextLength;
            }
            "content_filter" => return ProviderErrorKind::ContentFilter,
            "insufficient_quota" | "insufficient_current_quota" => {
                return ProviderErrorKind::AuthQuota;
            }
            _ => {}
        }
    }
    if matches!(status, 408 | 409 | 425 | 429) || (500..=599).contains(&status) {
        return ProviderErrorKind::Transient;
    }
    if (401..=403).contains(&status) {
        return ProviderErrorKind::AuthQuota;
    }
    if let Some(etype) = etype {
        match etype {
            "context_length_exceeded" => return ProviderErrorKind::ContextLength,
            "content_filter" => return ProviderErrorKind::ContentFilter,
            "authentication_error" | "billing_error" | "insufficient_user_quota" => {
                return ProviderErrorKind::AuthQuota;
            }
            "rate_limit_exceeded" | "server_error" => return ProviderErrorKind::Transient,
            _ => {}
        }
    }
    ProviderErrorKind::Other
}

/// Classify a failed HTTP response by status plus the provider's structured
/// fields. The message is the provider's own `error.message`, or a status-only
/// line when the body is not JSON — never the raw bytes.
pub fn classify(status: u16, body: &str) -> ProviderError {
    let fields = ErrorFields::from(body);
    let kind = classify_kind(status, fields.code.as_deref(), fields.etype.as_deref());
    let message = match fields.message {
        Some(m) if !m.trim().is_empty() => m,
        _ => format!("provider returned HTTP {status}"),
    };
    ProviderError::new(kind, message)
}

/// Parse a provider error string as the SDK's Bailian provider formats it —
/// `Bailian API error {status}: {body}` — and classify it. A message without
/// that shape is an unclassified [`ProviderErrorKind::Other`] carrying the
/// original (already host-safe) text.
pub fn classify_run_error(message: &str) -> ProviderError {
    const PREFIX: &str = "Bailian API error ";
    if let Some(rest) = message.strip_prefix(PREFIX)
        && let Some((status, body)) = rest.split_once(": ")
        && let Ok(code) = status.parse::<u16>()
    {
        return classify(code, body);
    }
    ProviderError::new(ProviderErrorKind::Other, message)
}

/// What a finished run should do about a provider failure. Three answers cover
/// the five kinds: only auth/quota needs the owner, only a context-length
/// refusal can be relieved by compressing, and everything else fails in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderFailureRoute {
    AlertOwner,
    RelievePressure,
    FailInPlace,
}

/// Derive the route from a classified kind. The decision is pure; carrying it
/// out is the host's job, so a host with no owner store or consolidator simply
/// supplies no effect for that branch.
pub fn route_for(kind: ProviderErrorKind) -> ProviderFailureRoute {
    match kind {
        ProviderErrorKind::AuthQuota => ProviderFailureRoute::AlertOwner,
        ProviderErrorKind::ContextLength => ProviderFailureRoute::RelievePressure,
        _ => ProviderFailureRoute::FailInPlace,
    }
}

/// Host-supplied effects for carrying out a route. Each branch is optional: a
/// missing effect makes that branch a no-op rather than a failure.
pub struct ProviderFailureEffects<'a> {
    pub on_alert: Option<&'a mut dyn FnMut(&ProviderError)>,
    pub on_relieve: Option<&'a mut dyn FnMut(&ProviderError)>,
}

/// Derive [`route_for`] and carry it out through the supplied effects.
pub fn apply_provider_failure_route(
    error: &ProviderError,
    effects: &mut ProviderFailureEffects<'_>,
) {
    match route_for(error.kind) {
        ProviderFailureRoute::AlertOwner => {
            if let Some(alert) = effects.on_alert.as_mut() {
                alert(error);
            }
        }
        ProviderFailureRoute::RelievePressure => {
            if let Some(relieve) = effects.on_relieve.as_mut() {
                relieve(error);
            }
        }
        ProviderFailureRoute::FailInPlace => {}
    }
}

/// A host-supplied effect for one failure route.
pub type FailureEffect = dyn Fn(&ProviderError) + Send + Sync;

/// An owned router a bot preset can carry: it holds the host's alert and
/// pressure-relief callbacks and applies the route for a classified error.
/// The host parses the run's `Err(String)` with [`classify_run_error`] and
/// calls [`ProviderFailureRouter::apply`].
#[derive(Clone, Default)]
pub struct ProviderFailureRouter {
    alert: Option<Arc<FailureEffect>>,
    relieve: Option<Arc<FailureEffect>>,
}

impl ProviderFailureRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_alert<F>(mut self, effect: F) -> Self
    where
        F: Fn(&ProviderError) + Send + Sync + 'static,
    {
        self.alert = Some(Arc::new(effect));
        self
    }

    pub fn with_relieve<F>(mut self, effect: F) -> Self
    where
        F: Fn(&ProviderError) + Send + Sync + 'static,
    {
        self.relieve = Some(Arc::new(effect));
        self
    }

    /// Carry out the route through the mounted effects.
    pub fn apply(&self, error: &ProviderError) {
        match route_for(error.kind) {
            ProviderFailureRoute::AlertOwner => {
                if let Some(alert) = &self.alert {
                    alert(error);
                }
            }
            ProviderFailureRoute::RelievePressure => {
                if let Some(relieve) = &self.relieve {
                    relieve(error);
                }
            }
            ProviderFailureRoute::FailInPlace => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_and_server_errors_are_transient() {
        for status in [408u16, 409, 425, 429, 500, 502, 503, 504] {
            let err = classify(status, "upstream blew up, not json");
            assert_eq!(err.kind, ProviderErrorKind::Transient, "status {status}");
            assert!(err.kind.is_retryable());
            assert!(!err.message.contains("blew up"), "raw body must not leak");
        }
    }

    #[test]
    fn auth_and_billing_statuses_are_auth_quota() {
        for status in [401u16, 402, 403] {
            let err = classify(status, r#"{"error":{"message":"Invalid API key"}}"#);
            assert_eq!(err.kind, ProviderErrorKind::AuthQuota, "status {status}");
            assert!(!err.kind.is_retryable());
            assert_eq!(err.message, "Invalid API key");
        }
    }

    #[test]
    fn structured_codes_out_rank_the_http_band() {
        let quota = classify(
            429,
            r#"{"error":{"message":"No quota","code":"insufficient_quota"}}"#,
        );
        assert_eq!(quota.kind, ProviderErrorKind::AuthQuota);
        let context = classify(
            400,
            r#"{"error":{"message":"Too long","code":"context_length_exceeded"}}"#,
        );
        assert_eq!(context.kind, ProviderErrorKind::ContextLength);
        let filter = classify(
            400,
            r#"{"error":{"message":"Filtered","code":"content_filter"}}"#,
        );
        assert_eq!(filter.kind, ProviderErrorKind::ContentFilter);
    }

    #[test]
    fn error_type_fallbacks_and_top_level_fields_are_read() {
        let flat = classify(400, r#"{"code":"insufficient_quota","message":"No quota"}"#);
        assert_eq!(flat.kind, ProviderErrorKind::AuthQuota);
        assert_eq!(flat.message, "No quota");
        let etype = classify(
            400,
            r#"{"error":{"message":"m","type":"context_length_exceeded"}}"#,
        );
        assert_eq!(etype.kind, ProviderErrorKind::ContextLength);
    }

    #[test]
    fn unknown_errors_fall_to_other_without_leaking_raw_body() {
        let other = classify(400, r#"{"error":{"message":"Bad request"}}"#);
        assert_eq!(other.kind, ProviderErrorKind::Other);
        assert_eq!(other.message, "Bad request");
        let secret = classify(400, r#"{"error":{"secret":"sk-live-abcdef"}}"#);
        assert!(!secret.message.contains("sk-live"));
    }

    #[test]
    fn a_run_error_string_is_classified_by_its_embedded_status() {
        let err = classify_run_error(
            "Bailian API error 429: {\"error\":{\"message\":\"Rate limit\",\"code\":\"rate_limit_exceeded\"}}",
        );
        assert_eq!(err.kind, ProviderErrorKind::Transient);
        assert_eq!(err.message, "Rate limit");
        let plain = classify_run_error("provider exploded");
        assert_eq!(plain.kind, ProviderErrorKind::Other);
    }

    #[test]
    fn routing_sends_auth_to_alert_context_to_relief_and_the_rest_in_place() {
        let mut alerts = Vec::new();
        let mut reliefs = Vec::new();
        let mut effects = ProviderFailureEffects {
            on_alert: Some(&mut |e: &ProviderError| alerts.push(e.message.clone())),
            on_relieve: Some(&mut |_e: &ProviderError| reliefs.push(())),
        };
        for kind in [
            ProviderErrorKind::AuthQuota,
            ProviderErrorKind::ContextLength,
            ProviderErrorKind::Transient,
            ProviderErrorKind::ContentFilter,
            ProviderErrorKind::Other,
        ] {
            apply_provider_failure_route(&ProviderError::new(kind, "m"), &mut effects);
        }
        assert_eq!(alerts, vec!["m".to_string()]);
        assert_eq!(reliefs.len(), 1);
    }

    #[test]
    fn a_router_calls_only_the_configured_effects() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let alerts = Arc::new(AtomicUsize::new(0));
        let reliefs = Arc::new(AtomicUsize::new(0));
        let a = Arc::clone(&alerts);
        let r = Arc::clone(&reliefs);
        let router = ProviderFailureRouter::new()
            .with_alert(move |_| {
                a.fetch_add(1, Ordering::SeqCst);
            })
            .with_relieve(move |_| {
                r.fetch_add(1, Ordering::SeqCst);
            });
        router.apply(&ProviderError::new(ProviderErrorKind::AuthQuota, "m"));
        router.apply(&ProviderError::new(ProviderErrorKind::ContextLength, "m"));
        router.apply(&ProviderError::new(ProviderErrorKind::Other, "m"));
        assert_eq!(alerts.load(Ordering::SeqCst), 1);
        assert_eq!(reliefs.load(Ordering::SeqCst), 1);
    }
}
