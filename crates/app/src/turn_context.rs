//! Per-turn context readable by tools without an explicit parameter (ADR-0038
//! D1). A synchronous kernel runs on one thread, so a thread-local is the
//! no-tokio equivalent of slimbot's task-local: the bot preset installs it on
//! `pre_turn`, tools read channel / chat / origin while they execute, and the
//! `after_turn` hook clears it. `with_turn_context` is the RAII scope hosts can
//! wrap around a run for guaranteed cleanup on every path.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slimcode_core::agent::{AfterTurn, HookAction, PhaseHooks, PreTurn};

/// Per-turn state scoped to one run. Concurrent runs on different kernel
/// threads each see their own instance, so one turn cannot clobber another's
/// channel / chat. `sent_in_turn` lets a delivery tool suppress the final
/// answer when it already replied to this turn's origin.
#[derive(Debug)]
pub struct TurnContext {
    channel: String,
    chat_id: String,
    origin: String,
    sent_in_turn: AtomicBool,
}

impl TurnContext {
    /// Derive the origin as `{channel}:{chat_id}` (the bot session id shape).
    pub fn new(channel: impl Into<String>, chat_id: impl Into<String>) -> Self {
        let channel = channel.into();
        let chat_id = chat_id.into();
        let origin = format!("{channel}:{chat_id}");
        Self {
            channel,
            chat_id,
            origin,
            sent_in_turn: AtomicBool::new(false),
        }
    }

    /// Use an explicit origin instead of the derived `{channel}:{chat_id}`.
    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = origin.into();
        self
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Mark that a message tool delivered output to this turn's origin. Only
    /// marks when channel and chat match, so a cross-channel send never
    /// suppresses the final response.
    pub fn mark_sent_if_target(&self, channel: &str, chat_id: &str) {
        if channel == self.channel && chat_id == self.chat_id {
            self.sent_in_turn.store(true, Ordering::Release);
        }
    }

    pub fn sent_in_turn(&self) -> bool {
        self.sent_in_turn.load(Ordering::Acquire)
    }
}

thread_local! {
    /// The turn context for the currently executing run on this kernel thread.
    static CURRENT_TURN: RefCell<Option<Arc<TurnContext>>> = const { RefCell::new(None) };
}

/// Install a context on the current thread. The bot preset's `pre_turn` hook
/// calls this; a host wrapping a run in [`with_turn_context`] gets the same
/// effect with guaranteed cleanup.
pub fn install_turn_context(ctx: impl Into<Arc<TurnContext>>) {
    CURRENT_TURN.with(|slot| *slot.borrow_mut() = Some(ctx.into()));
}

/// Clear the current thread's context. The bot preset's `after_turn` hook
/// calls this so a finished run leaves no context behind.
pub fn clear_turn_context() {
    CURRENT_TURN.with(|slot| *slot.borrow_mut() = None);
}

/// Read the current turn context, or `None` outside any turn scope.
pub fn current_turn() -> Option<Arc<TurnContext>> {
    CURRENT_TURN.with(|slot| slot.borrow().clone())
}

/// Resolve the `(channel, chat_id)` target of the current turn, defaulting to
/// empty strings when no turn is active.
pub fn current_turn_target() -> (String, String) {
    match current_turn() {
        Some(turn) => (turn.channel().to_string(), turn.chat_id().to_string()),
        None => (String::new(), String::new()),
    }
}

/// Resolve the origin of the current turn, defaulting to an empty string.
pub fn current_turn_origin() -> String {
    current_turn()
        .map(|turn| turn.origin().to_string())
        .unwrap_or_default()
}

struct ContextGuard;

impl Drop for ContextGuard {
    fn drop(&mut self) {
        clear_turn_context();
    }
}

/// Run `f` with `ctx` installed, clearing it on exit (including on unwind).
/// This is the RAII scope a host uses around a run when it needs context
/// cleanup even on a provider error, where `after_turn` does not run.
pub fn with_turn_context<R>(ctx: TurnContext, f: impl FnOnce() -> R) -> R {
    install_turn_context(ctx);
    let _guard = ContextGuard;
    f()
}

/// A bot-preset hook bundle that installs the context at `pre_turn` and clears
/// it when the run ends. Cleanup rides a guard stored in the run's extensions,
/// so it also fires on the provider-error path where `after_turn` never runs;
/// the `after_turn` hook still clears eagerly on a clean stop.
pub fn turn_context_phase_hooks(ctx: impl Into<Arc<TurnContext>>) -> PhaseHooks<'static> {
    let ctx = ctx.into();
    PhaseHooks {
        pre_turn: vec![PreTurn(Box::new(move |_spec, state| {
            install_turn_context(Arc::clone(&ctx));
            state.extensions.insert(ContextGuard);
            Ok(HookAction::Continue)
        }))],
        after_turn: vec![AfterTurn(Box::new(|_spec, _state, _stop| {
            clear_turn_context();
            Ok(())
        }))],
        ..PhaseHooks::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_is_visible_inside_a_scope() {
        assert!(current_turn().is_none());
        let ctx = TurnContext::new("feishu", "oc_conv1");
        with_turn_context(ctx, || {
            let turn = current_turn().expect("inside a turn");
            assert_eq!(turn.channel(), "feishu");
            assert_eq!(turn.chat_id(), "oc_conv1");
            assert_eq!(current_turn_origin(), "feishu:oc_conv1");
            assert_eq!(current_turn_target(), ("feishu".into(), "oc_conv1".into()));
        });
        assert!(current_turn().is_none(), "scope clears on exit");
    }

    #[test]
    fn an_explicit_origin_overrides_the_derived_one() {
        let ctx = TurnContext::new("cli", "default").with_origin("cli:main");
        with_turn_context(ctx, || {
            assert_eq!(current_turn_origin(), "cli:main");
        });
    }

    #[test]
    fn mark_sent_only_matches_the_turn_origin() {
        let ctx = TurnContext::new("feishu", "oc_conv1");
        ctx.mark_sent_if_target("cli", "oc_conv1");
        assert!(!ctx.sent_in_turn());
        ctx.mark_sent_if_target("feishu", "oc_conv1");
        assert!(ctx.sent_in_turn());
    }

    #[test]
    fn install_and_clear_back_the_phase_hooks() {
        use slimcode_core::agent::PhaseHooks;

        let ctx = TurnContext::new("cli", "default");
        let hooks: PhaseHooks<'static> = turn_context_phase_hooks(ctx);
        assert_eq!(hooks.pre_turn.len(), 1);
        assert_eq!(hooks.after_turn.len(), 1);
        install_turn_context(TurnContext::new("cli", "default"));
        assert_eq!(current_turn_origin(), "cli:default");
        clear_turn_context();
        assert!(current_turn().is_none(), "cleared at run end");
    }
}
