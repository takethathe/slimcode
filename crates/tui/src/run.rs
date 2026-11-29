//! The library's half of the runtime seam: the frame loop and the turn worker
//! (ADR-0013 D2).
//!
//! This is UI mechanics only. Setup, sessions, commands and every other
//! application decision arrive through [`UiHandler`], and the display state the
//! loop applies is [`RenderItem`]. The caller (the CLI) owns the process: raw
//! mode, the alternate screen and the exit code are all outside this module.

use std::io::Stdout;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use crossterm::event::{self, Event};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, Effect, PendingKind};
use crate::handler::{ControlFlow, Emitter, Prompt, UiHandler};
use crate::render::RenderItem;

/// One UI-loop frame: ~80ms, matching pi's loader interval so the status
/// spinner animates at the same rate and the input stays responsive.
const FRAME_MS: u64 = 80;

/// Run the frame loop until the user quits.
///
/// The caller builds the terminal and the [`App`]; `handler` answers the
/// reducer, and every `RenderItem` it emits is applied to the app. A turn runs
/// on a worker thread so the frame loop keeps polling input, draining the
/// channel and drawing while the provider call blocks.
pub fn run<H: UiHandler>(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    mut app: App,
    handler: &mut H,
) -> Result<(), String> {
    let mut quit_after_turn = false;
    // Paint the first frame before blocking on input, so the startup header is
    // visible immediately.
    draw(terminal, &mut app)?;
    loop {
        let event = event::read().map_err(|e| e.to_string())?;
        match event {
            Event::Key(key) => {
                if let Some(effect) = app.handle_key(key) {
                    match handler.on_effect(effect, &mut |item| app.apply(item)) {
                        ControlFlow::Continue => {}
                        ControlFlow::Quit => return Ok(()),
                        ControlFlow::Submit(prompt) => {
                            drive_turn(terminal, &mut app, handler, prompt, &mut quit_after_turn)?;
                        }
                    }
                }
            }
            // Wheel notches scroll the transcript; every other mouse event is
            // ignored by the reducer.
            Event::Mouse(mouse) => app.handle_mouse(mouse),
            // Resize re-renders: ratatui's draw autoresizes, so the next frame
            // already uses the new size.
            Event::Resize(..) => {}
            _ => {}
        }
        // Ctrl+C/Ctrl+D while a turn ran arm quit-after-turn; once the turn is
        // over, leave the loop.
        if quit_after_turn {
            return Ok(());
        }
        draw(terminal, &mut app)?;
        app.tick();
    }
}

/// Run one turn on a worker thread and pump the frame loop until it ends.
///
/// The worker only exists so the spinner keeps animating and Esc/Ctrl+C keep
/// working during a blocking provider call: the frame loop stays on this
/// thread, draining the channel the worker's `emit` feeds. `handler.cancel()`
/// is called on this thread (hence `&self` on the trait), and the provider and
/// tools are the CLI's business either way.
fn drive_turn<H: UiHandler>(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    handler: &H,
    prompt: Prompt,
    quit_after_turn: &mut bool,
) -> Result<(), String> {
    app.set_running(true);
    let (tx, rx) = mpsc::channel::<RenderItem>();
    let worker = thread::scope(|scope| {
        let handle = scope.spawn(move || {
            // The turn's render sink: a `Send + Sync` closure feeding the
            // channel this thread drains. The SDK reaches it from the
            // session's dispatcher thread, so items stream live while the
            // worker blocks in `submit`.
            let emit: Emitter = Arc::new(move |item: RenderItem| {
                // A closed channel means the loop is already gone; the turn
                // still finishes so the session log stays consistent.
                let _ = tx.send(item);
            });
            handler.submit(prompt, &emit)
        });

        // A terminal/UI error is remembered but the loop still drains the
        // channel and joins, so the turn result is never lost. A join panic is
        // the same unrecoverable worker loss as before.
        let mut ui_error: Option<String> = None;
        let joined = loop {
            // Polling is also the frame timer (~80ms); on a failed poll once
            // an error is recorded we still sleep so the loop is not hot.
            match event::poll(Duration::from_millis(FRAME_MS)) {
                Ok(true) => match event::read() {
                    Ok(Event::Key(key)) if ui_error.is_none() => {
                        let effect = app.handle_key_running(key);
                        apply_running_effect(handler, app, effect, quit_after_turn);
                    }
                    // The wheel keeps scrolling the transcript during a turn:
                    // it is a view gesture, not a cancel and not an input.
                    Ok(Event::Mouse(mouse)) if ui_error.is_none() => app.handle_mouse(mouse),
                    Ok(_) => {}
                    Err(e) if ui_error.is_none() => ui_error = Some(format!("event: {e}")),
                    Err(_) => {}
                },
                Ok(false) => {}
                Err(e) if ui_error.is_none() => ui_error = Some(format!("event poll: {e}")),
                Err(_) => {}
            }
            drain(&rx, app);
            if handle.is_finished() {
                drain(&rx, app);
                break handle
                    .join()
                    .map_err(|_| "turn worker panicked".to_string())?;
            }
            if ui_error.is_none() {
                draw(terminal, app)?;
            }
            app.tick();
        };
        Ok::<_, String>((joined, ui_error))
    })?;
    app.set_running(false);
    let (report, ui_error) = worker;
    if let Some(err) = ui_error {
        return Err(err);
    }
    // A failed turn renders as an error line; the handler has already closed
    // the session log on an assistant boundary.
    if let Err(e) = report {
        app.apply(RenderItem::Error(e));
    }
    Ok(())
}

/// Drain every item the worker has queued into the app, in order.
fn drain(rx: &mpsc::Receiver<RenderItem>, app: &mut App) {
    while let Ok(item) = rx.try_recv() {
        app.apply(item);
    }
}

/// Fulfil one intent the reducer produced while a turn ran.
///
/// A running turn takes its own keymap ([`App::handle_key_running`]), and these
/// are its side effects:
///
/// - Esc aborts: `cancel` stops the turn at its next runner boundary, then
///   `withdraw_pending` hands back everything that never reached the model, so
///   the composer gets it back instead of it being lost.
/// - Enter steers, Alt+Enter queues a follow-up; both are accepted by the
///   handler and *then* shown as a queued line — a refused entry is an error
///   line plus the text back in the composer, never a silent loss.
///
/// Split out of the loop so the wiring is unit-testable without a terminal
/// (the loop itself stays raw I/O plus channel plumbing).
fn apply_running_effect<H: UiHandler + ?Sized>(
    handler: &H,
    app: &mut App,
    effect: Option<Effect>,
    quit_after_turn: &mut bool,
) {
    match effect {
        Some(Effect::QuitAfterTurn) => *quit_after_turn = true,
        Some(Effect::CancelRunning) => {
            handler.cancel();
            let withdrawn = handler.withdraw_pending();
            app.withdraw_pending(&withdrawn);
        }
        Some(Effect::Steer(text)) => queue(app, PendingKind::Steering, handler.steer(&text), text),
        Some(Effect::FollowUp(text)) => {
            queue(app, PendingKind::FollowUp, handler.follow_up(&text), text)
        }
        // The running keymap emits nothing else: prompts, commands, session
        // loads and quitting are idle intents. Ignoring one here would be a
        // reducer bug, not a user action.
        Some(_) | None => {}
    }
}

/// Show an accepted queue entry, or report a refused one and hand the text
/// back to the composer (a full queue must never swallow it).
fn queue(app: &mut App, kind: PendingKind, accepted: Result<(), String>, text: String) {
    match accepted {
        Ok(()) => app.pending_queued(kind, text),
        Err(e) => {
            app.apply(RenderItem::Error(format!(
                "{} message not queued: {e}",
                kind.noun()
            )));
            app.restore_input(&text);
        }
    }
}

/// Draw one frame.
fn draw(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut App) -> Result<(), String> {
    terminal
        .draw(|frame| app.draw(frame, frame.area()))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use crate::app::App;
    use crate::footer::ContextUsage;
    use crate::handler::{CompletionItem, CompletionProvider, Prompt, TurnReport};

    /// No `/` candidates: these tests never touch the popup.
    struct NoCompletions;

    impl CompletionProvider for NoCompletions {
        fn complete(&self, _input: &str) -> Vec<CompletionItem> {
            Vec::new()
        }
    }

    /// A handler that records the queue calls the frame loop makes, so the
    /// wiring is asserted without a session or a terminal.
    #[derive(Default)]
    struct Recorder {
        steered: Mutex<Vec<String>>,
        follow_ups: Mutex<Vec<String>>,
        cancels: Mutex<usize>,
        /// What `withdraw_pending` hands back (the queues' leftovers).
        withdrawn: Mutex<Vec<String>>,
        /// The answer a full queue gives.
        full: bool,
    }

    impl UiHandler for Recorder {
        fn on_effect(&mut self, _effect: Effect, _emit: &mut dyn FnMut(RenderItem)) -> ControlFlow {
            ControlFlow::Continue
        }

        fn submit(&self, _prompt: Prompt, _emit: &Emitter) -> Result<TurnReport, String> {
            Ok(TurnReport::default())
        }

        fn cancel(&self) {
            *self.cancels.lock().unwrap() += 1;
        }

        fn steer(&self, text: &str) -> Result<(), String> {
            if self.full {
                return Err("user message queue is full (64)".to_string());
            }
            self.steered.lock().unwrap().push(text.to_string());
            Ok(())
        }

        fn follow_up(&self, text: &str) -> Result<(), String> {
            if self.full {
                return Err("user message queue is full (64)".to_string());
            }
            self.follow_ups.lock().unwrap().push(text.to_string());
            Ok(())
        }

        fn withdraw_pending(&self) -> Vec<String> {
            self.withdrawn.lock().unwrap().clone()
        }
    }

    fn app() -> App {
        App::new(
            "~/proj",
            "sess-1",
            "model-x",
            "9.9.9",
            Box::new(NoCompletions),
            ContextUsage::new(0.0, 200_000),
        )
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            app.handle_key_running(key(KeyCode::Char(c)));
        }
    }

    fn buffer(app: &mut App, w: u16, h: u16) -> Buffer {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| app.draw(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn has(buffer: &Buffer, needle: &str) -> bool {
        (0..buffer.area.height).any(|y| {
            (0..buffer.area.width)
                .map(|x| buffer.cell((x, y)).unwrap().symbol().to_string())
                .collect::<String>()
                .contains(needle)
        })
    }

    /// Type `text` into the live composer and press `submit` — the exact key
    /// sequence the frame loop sees while a turn runs.
    fn send(app: &mut App, handler: &Recorder, text: &str, submit: KeyEvent) {
        app.set_running(true);
        type_text(app, text);
        let effect = app.handle_key_running(submit);
        apply_running_effect(handler, app, effect, &mut false);
    }

    #[test]
    fn enter_while_running_steers_through_the_handler() {
        let handler = Recorder::default();
        let mut app = app();
        send(&mut app, &handler, "check the tests", key(KeyCode::Enter));

        assert_eq!(*handler.steered.lock().unwrap(), ["check the tests"]);
        assert!(handler.follow_ups.lock().unwrap().is_empty());
        // Accepted, so the transcript shows it as queued.
        assert!(has(
            &buffer(&mut app, 72, 16),
            "queued steering: check the tests"
        ));
    }

    #[test]
    fn alt_enter_while_running_queues_a_follow_up() {
        let handler = Recorder::default();
        let mut app = app();
        send(
            &mut app,
            &handler,
            "also check the tests",
            alt(KeyCode::Enter),
        );

        assert_eq!(
            *handler.follow_ups.lock().unwrap(),
            ["also check the tests"]
        );
        assert!(handler.steered.lock().unwrap().is_empty());
        assert!(has(
            &buffer(&mut app, 72, 16),
            "queued follow-up: also check the tests"
        ));
    }

    #[test]
    fn escape_aborts_and_restores_the_withdrawn_text() {
        let handler = Recorder {
            withdrawn: Mutex::new(vec!["stop editing".to_string()]),
            ..Recorder::default()
        };
        let mut app = app();
        app.set_running(true);
        app.pending_queued(PendingKind::Steering, "stop editing");

        let effect = app.handle_key_running(key(KeyCode::Esc));
        apply_running_effect(&handler, &mut app, effect, &mut false);

        assert_eq!(*handler.cancels.lock().unwrap(), 1, "the turn is aborted");
        assert_eq!(app.input_text(), "stop editing", "the text comes back");
        assert!(!has(&buffer(&mut app, 72, 16), "queued steering"));
    }

    #[test]
    fn a_full_queue_surfaces_the_error_and_keeps_the_text() {
        let handler = Recorder {
            full: true,
            ..Recorder::default()
        };
        let mut app = app();
        send(&mut app, &handler, "check the tests", key(KeyCode::Enter));

        let buffer = buffer(&mut app, 72, 16);
        assert!(has(
            &buffer,
            "steering message not queued: user message queue is full (64)"
        ));
        assert!(!has(&buffer, "queued steering"));
        assert_eq!(app.input_text(), "check the tests", "nothing is lost");
    }

    #[test]
    fn quit_after_turn_only_arms_the_flag() {
        let handler = Recorder::default();
        let mut app = app();
        let mut quit = false;
        // Plain `c` types into the composer; Ctrl+C is the quit flag.
        let effect = app.handle_key_running(key(KeyCode::Char('c')));
        apply_running_effect(&handler, &mut app, effect, &mut quit);
        assert!(!quit);
        assert_eq!(app.input_text(), "c");
        let effect =
            app.handle_key_running(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        apply_running_effect(&handler, &mut app, effect, &mut quit);
        assert!(quit);
        assert_eq!(*handler.cancels.lock().unwrap(), 0, "quitting never aborts");
    }
}
