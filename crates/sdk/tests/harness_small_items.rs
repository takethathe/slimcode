//! Ticket 11 SDK surface: the small harness items are reachable through
//! `slimcode-sdk` alone, so a bot host never needs a second `slimcode-app`
//! dependency (ADR-0038 D3).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use slimcode_sdk::path_sandbox::{ProtectedKind, WorkspaceSandbox};
use slimcode_sdk::provider_error::{
    ProviderError, ProviderErrorKind, ProviderFailureRoute, ProviderFailureRouter,
    classify_run_error, route_for,
};
use slimcode_sdk::tool_result::{ToolResultPipeline, ensure_nonempty_tool_result};
use slimcode_sdk::turn_context::{TurnContext, current_turn_origin, with_turn_context};

#[test]
fn provider_classification_and_routing_are_reexported() {
    let err = classify_run_error("Bailian API error 401: {\"error\":{\"message\":\"bad key\"}}");
    assert_eq!(err.kind, ProviderErrorKind::AuthQuota);
    assert_eq!(route_for(err.kind), ProviderFailureRoute::AlertOwner);

    let hits = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&hits);
    let router = ProviderFailureRouter::new().with_alert(move |_: &ProviderError| {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    router.apply(&err);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn tool_result_and_path_seam_are_reexported() {
    assert_eq!(
        ensure_nonempty_tool_result("echo", ""),
        "(echo completed with no output)"
    );
    let _pipeline = ToolResultPipeline::new(
        std::env::temp_dir().join("slimcode-sdk-small-items"),
        &slimcode_sdk::PressureAnchor::new(32_000),
    );
    assert_eq!(
        slimcode_sdk::path_sandbox::classify("SOUL.md", &["SOUL.md"]),
        Some(ProtectedKind::Bootstrap)
    );
    let _sandbox = WorkspaceSandbox::new(std::env::temp_dir());
}

#[test]
fn turn_context_is_reexported() {
    let ctx = TurnContext::new("cli", "default");
    with_turn_context(ctx, || {
        assert_eq!(current_turn_origin(), "cli:default");
    });
}
