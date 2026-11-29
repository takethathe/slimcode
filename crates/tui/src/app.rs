//! The pure TUI app core: a testable state machine that owns the transcript,
//! the input box, the status line and the view state, and exposes an on-key
//! reducer plus a draw-to-frame function.
//!
//! The app consumes only its own display vocabulary: the CLI converts the
//! application layer's `DisplayItem`s into [`RenderItem`]s (ADR-0014 D2) and
//! the app applies them through [`App::apply`]. It also injects the `/`
//! completion pool ([`CompletionProvider`], ADR-0014 D3), so this crate needs
//! no command registry and no skills store. The merge and tool-pairing rules
//! that build the transcript stay private here.
//!
//! Nothing in this module touches a real terminal. Rendering goes through a
//! [`Frame`] supplied by the caller, so tests can drive it with ratatui's
//! `TestBackend` and assert on the frame buffer. Side effects (running a turn,
//! loading a session, installing a skill, ...) are surfaced as [`Effect`]s for
//! the library to hand to the CLI.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tui_textarea::{CursorMove, TextArea};
use unicode_width::UnicodeWidthChar;

use crate::footer::{ContextUsage, FooterUsage};
use crate::handler::{CompletionItem, CompletionProvider, Prompt};
use crate::markdown::render_markdown;
use crate::render::{RenderItem, SessionRow, TodoRow, TodoTone};
use crate::text::{display_width, wrap_to_width};
use crate::theme::{BgToken, Token, bg, fg};
use crate::toolcall::{CallPart, tool_call_title};

/// Resting height in rows of the input box (including its border): one content
/// row. The box grows with its (wrapped) content up to [`MAX_INPUT_RATIO`] of
/// the terminal height, so multi-line prompts stay visible while editing.
const INPUT_HEIGHT: u16 = 3;

/// Max share of the terminal height the input box may occupy (pi-style): a
/// 24-row terminal caps the input at ~7 rows.
const MAX_INPUT_RATIO: u16 = 30;

/// Maximum number of rows the `/` completion popup shows before scrolling.
const COMPLETION_VISIBLE: usize = 5;

/// Number of lines a PageUp / PageDown key scrolls the transcript by. The
/// picker reuses it as its page size.
const PAGE_LINES: usize = 10;

/// Lines one mouse-wheel notch scrolls the transcript by: a sibling of
/// [`PAGE_LINES`], deliberately small so a notch does not skip past what the
/// reader was looking at. Not configurable, and there is no modifier-key
/// acceleration (ADR-0017 D7).
const WHEEL_LINES: usize = 3;

/// Rows available to the footer (pi's two-line footer).
const FOOTER_HEIGHT: u16 = 2;

/// pi's braille spinner frames (`DEFAULT_FRAMES` in pi's `loader.ts`), shown
/// in the status indicator row while a turn runs.
const SPINNER_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// The message next to the spinner (pi's `defaultWorkingMessage`).
const WORKING_MESSAGE: &str = "Working...";

/// Number of output lines a collapsed tool block shows before the expand hint.
const TOOL_PREVIEW_LINES: usize = 10;

/// Spinner/spacer frames before the transcript scrollbar fades out (auto
/// mode): 12 ticks ≈ 1s at the loop's 80ms frame interval.
const SCROLLBAR_FADE_TICKS: u8 = 12;

/// The startup header's single compact hint line (`·`-separated); full help
/// stays under `/help`.
const HEADER_HINTS: &str =
    "/help for commands · /skills to run · ↑ history · Ctrl+O expand · Ctrl+T todos";

/// The input box's top border advertises the mid-turn gestures while a turn
/// runs (Enter steers the run, Alt+Enter queues a follow-up, Esc aborts and
/// hands the queued text back). Dropped on terminals too narrow for it.
const RUNNING_HINT: &str = "Enter steer · Alt+Enter follow-up · Esc abort";

/// Placeholder of the empty composer while a turn runs: the idle one advertises
/// idle-only gestures (Enter submits a new prompt, ↑ recalls history).
const RUNNING_PLACEHOLDER: &str = "steer the run… Enter steers, Alt+Enter follow-up";

/// The session picker's header title (left column).
const PICKER_TITLE: &str = "Sessions (this project)";

/// The session picker's empty-list line.
const PICKER_EMPTY_LIST: &str = "  no saved sessions in this project";

/// The session picker's key hint (footer line 1) when it has rows.
const PICKER_HINT: &str = "  Esc cancel · ↑/↓ move · PgUp/PgDn page · Enter load";

/// The session picker's key hint when there is nothing to pick.
const PICKER_EMPTY_HINT: &str = "  Esc close";

/// Immutable status-line state shown at the bottom of the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusLine {
    /// Working directory the turn runs in.
    pub cwd: String,
    /// Current session id (or "none" before one is created).
    pub session_id: String,
    /// Model the provider is configured with.
    pub model: String,
    /// Whether a turn is currently running.
    pub running: bool,
    /// Best-effort git branch of the cwd (`None` outside a repository), fed
    /// from the shell at startup and on session changes.
    pub branch: Option<String>,
    /// The session-total token usage for the footer stats line. The shell
    /// feeds the live session's accumulated usage after each turn (ADR-0018
    /// D4); the provider's running total stops at the runtime seam.
    pub usage: FooterUsage,
    /// The footer's context-window segment (ticket 04): estimated by the CLI
    /// with the app layer's estimator, fed per assistant message and on
    /// session changes. `None` only in the brief transition after a
    /// [`RenderItem::SessionChanged`] before the CLI re-establishes it
    /// (ticket 05); the footer hides the segment then.
    pub context: Option<ContextUsage>,
}

/// Which queue a queued transcript line stands for (ADR-0033 D3/D4):
/// `Enter` queues a **steering message**, `Alt+Enter` a **follow-up message**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    /// Enters the model's next request (or the would-stop boundary).
    Steering,
    /// Answered when the agent would otherwise stop.
    FollowUp,
}

impl PendingKind {
    /// The noun the transcript and the queue-failure lines use.
    pub fn noun(self) -> &'static str {
        match self {
            PendingKind::Steering => "steering",
            PendingKind::FollowUp => "follow-up",
        }
    }
}

/// Lifecycle state of a paired tool block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    /// The tool started; awaiting its result.
    Pending,
    /// The tool finished successfully.
    Success,
    /// The tool failed.
    Error,
}

/// One row-group in the transcript.
///
/// Blocks are pi-style display units: boxed user prompts, merged assistant
/// and thinking streams, paired tool blocks (start/result), and flat
/// frontend-owned notices/errors. The old flat glyph lines (turn markers,
/// `▶`/`✔`/`✖`, `✓ done`) are gone; everything renders through the Theme
/// tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// The startup header block (name + version + hints).
    Header,
    /// A boxed user prompt rendered as markdown (`userMessageBg`).
    UserPrompt { text: String },
    /// Merged streamed assistant text, rendered as markdown.
    Assistant { text: String },
    /// Merged streamed reasoning (thinking) text, italic gray markdown.
    Thinking { text: String },
    /// A paired tool start/result block: state-colored background, bold title,
    /// pretty args, gray output, collapsed to [`TOOL_PREVIEW_LINES`].
    Tool {
        /// The model-emitted call id this block pairs on: unique per
        /// invocation, so the same tool called several times in one parallel
        /// batch stays unambiguous.
        tool_call_id: String,
        name: String,
        args: String,
        output: String,
        status: ToolStatus,
    },
    /// A text queued for the running turn that the runtime has accepted and
    /// not delivered yet: `Enter` queues a steering message, `Alt+Enter` a
    /// follow-up (ADR-0033 D3/D4). It turns into an ordinary [`Entry::UserPrompt`]
    /// block at the transcript position it was queued in once the message
    /// reaches the model, so a delivered steering or follow-up message reads
    /// exactly like a typed prompt (a replay cannot tell them apart either,
    /// ADR-0033 D6).
    Pending {
        /// Which queue it waits in.
        kind: PendingKind,
        /// The text, verbatim.
        text: String,
    },
    /// A skill active block: the full `<skill>` block of an activated skill,
    /// shown as one unit (header + content) instead of a `read` tool block or
    /// a plain user prompt.
    Skill { name: String, content: String },
    /// Frontend-owned output (command results, notices): dim.
    Notice(String),
    /// An inline error (failed turn, failed command, abnormal stop): red.
    Error(String),
}

/// A side effect the terminal loop fulfills after the app processed a key.
///
/// These are user *intents*, not semantics (ADR-0013 D3): `Effect::Command`
/// says the user typed a slash command, not what it means, and the CLI answers
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Submit one turn's prompt to the CLI: typed text (recorded) or a
    /// recalled prompt being replayed (not recorded).
    SubmitPrompt(Prompt),
    /// The user typed a `/`-prefixed command, with its optional argument.
    /// Every semantic (`/help`, `/new`, `/session`, `/usage`, `/history`,
    /// `/skills`, `/install-skill`, `/exit`, `/!!`, `/!N`, a skill name, or an
    /// unknown command) belongs to the CLI.
    Command { name: String, arg: Option<String> },
    /// Load the session with this id: emitted when the user picks a row in the
    /// session picker (`Enter`). The picker closes itself first; the CLI owns
    /// what loading means and recognises its own session id as a no-op.
    LoadSession { id: String },
    /// Quit the TUI (Ctrl+C / Ctrl+D while idle).
    Quit,
    /// Quit after the currently running turn finishes (Ctrl+C / Ctrl+D while
    /// a turn runs; the worker keeps streaming and the composer keeps taking
    /// steering input until the turn ends, then the TUI exits).
    QuitAfterTurn,
    /// Cancel the running turn at the next runner boundary (Esc while a turn
    /// runs): the worker aborts its in-flight request / tool and returns to
    /// idle with whatever already streamed/applied kept. The shell then
    /// withdraws the pending queues and hands the text back
    /// ([`App::withdraw_pending`]), so nothing queued is lost.
    CancelRunning,
    /// Steer the running turn with this text (Enter while a turn runs): it
    /// enters the model's next request as an ordinary user message (ADR-0033
    /// D3). A concurrent `prompt` is refused, so this is what submitting
    /// mid-turn means.
    Steer(String),
    /// Queue this text as a follow-up for the running turn (Alt+Enter while a
    /// turn runs): the same run answers it when the agent would otherwise
    /// stop (ADR-0033 D4).
    FollowUp(String),
}

/// Active ↑/↓ history-recall state: the index into [`App::history`] whose
/// prompt is currently shown in the input box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recall {
    /// Index into the app's `history` snapshot. The newest entry is the last
    /// one (matching `HistoryStore` order and `/!1` = newest), so recall
    /// starts there and ↑ moves toward the front (older).
    pub index: usize,
}

/// Active `/` completion state: the fuzzy candidate list shown below the
/// input box, the selected row (wrap-around), and the scroll window start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// Ranked candidates (best first) for the current partial `/` input.
    pub items: Vec<CompletionItem>,
    /// Index of the highlighted candidate into `items`.
    pub selected: usize,
    /// First row of the scroll window into `items` (keeps the selection
    /// visible without scrolling every keystroke).
    pub offset: usize,
    /// Whether the user moved the highlight (↑/↓/Page) during the current
    /// popup. While false the highlight tracks the re-ranked best match on
    /// every keystroke; once true it sticks to the chosen candidate while
    /// that candidate stays in the list.
    pub manual: bool,
}

impl Completion {
    /// Clamp the scroll window so the selection stays visible.
    fn clamp_offset(&mut self) {
        if self.items.is_empty() {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        let max = self.items.len().saturating_sub(1);
        self.selected = self.selected.min(max);
        let window = COMPLETION_VISIBLE.min(self.items.len());
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + window {
            self.offset = self.selected + 1 - window;
        }
    }
}

/// The full-screen session picker's state (ADR-0018 D2): the CLI's rows plus
/// the library-owned selection. While it is set the picker replaces the whole
/// frame and owns the keymap. `offset` is the first visible row of the scroll
/// window; it is re-clamped on every draw, when the pane height (and so the
/// visible row count) is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picker {
    /// The rows to show, in CLI order (newest first).
    pub rows: Vec<SessionRow>,
    /// Index of the highlighted row.
    pub selected: usize,
    /// First row of the visible window.
    pub offset: usize,
}

/// The pure TUI app core.
pub struct App {
    /// The transcript rendered in the top pane.
    pub transcript: Vec<Entry>,
    /// The multi-line input box.
    pub input: TextArea<'static>,
    /// Status-line state.
    pub status: StatusLine,
    /// The `/`-candidate pool, injected by the CLI (ADR-0014 D3). The TUI
    /// keeps no command registry and no skills store of its own.
    completions: Box<dyn CompletionProvider>,
    /// Recent prompts for ↑/↓ recall, in `HistoryStore` order (oldest first,
    /// newest last — recall starts at the newest entry, matching `/!1`). The
    /// terminal loop seeds this from `HistoryStore` at startup; fresh prompts
    /// are appended here on submit, mirroring `HistoryStore::append`.
    pub history: Vec<String>,
    /// Active history-recall state, if any.
    pub recall: Option<Recall>,
    /// Active `/` completion popup state, if any.
    pub completion: Option<Completion>,
    /// Active session-picker state, if any: the library's first non-chat view
    /// (ADR-0018 D2).
    pub picker: Option<Picker>,
    /// Lines scrolled up from the bottom of the transcript (0 = at bottom).
    pub scroll: usize,
    /// Whether the view auto-follows new output.
    pub follow: bool,
    /// The transcript content width (pane width minus its borders) from the
    /// most recent draw; 0 before the first draw. Used to wrap long lines so
    /// scroll/window row math matches what is rendered.
    content_width: u16,
    /// The transcript pane height from the most recent draw; 0 before the
    /// first draw. The scroll clamp ([`max_scroll`]) and the wheel's
    /// "nothing to scroll" check ([`App::handle_mouse`]) both use it.
    view_height: u16,
    /// Version string shown in the startup header (slimcode's version).
    version: String,
    /// Global tool-output expansion flag: Ctrl+O expands every tool block.
    tool_output_expanded: bool,
    /// The Todo panel's already-clipped rows (at most five), plus the whole
    /// list's counts for the folded progress line. An empty `todo_total`
    /// hides the panel entirely.
    todo: Vec<TodoRow>,
    todo_total: usize,
    todo_done: usize,
    /// Local view state: `Ctrl+T` toggles it. Never persisted, reset on a
    /// Session change.
    todo_expanded: bool,
    /// Fade counter for the auto-mode transcript scrollbar; decremented by
    /// [`App::tick`].
    scrollbar_ticks: u8,
    /// Index into [`SPINNER_FRAMES`] for the status indicator; advanced every
    /// [`App::tick`] while running (~80ms per frame, pi's loader interval).
    spinner_frame: usize,
}

impl App {
    /// Create a fresh app in "ready" state. `version` feeds the startup
    /// header block; `completions` is the CLI's `/`-candidate provider
    /// (ADR-0014 D3); `context` seeds the footer's context segment (the
    /// fresh session's 0%-estimate at startup, ticket 05).
    pub fn new(
        cwd: impl Into<String>,
        session_id: impl Into<String>,
        model: impl Into<String>,
        version: impl Into<String>,
        completions: Box<dyn CompletionProvider>,
        context: ContextUsage,
    ) -> Self {
        let mut app = App {
            transcript: Vec::new(),
            input: fresh_input(),
            status: StatusLine {
                cwd: cwd.into(),
                session_id: session_id.into(),
                model: model.into(),
                running: false,
                branch: None,
                usage: FooterUsage::default(),
                context: Some(context),
            },
            completions,
            history: Vec::new(),
            recall: None,
            completion: None,
            picker: None,
            scroll: 0,
            follow: true,
            content_width: 0,
            view_height: 0,
            version: version.into(),
            tool_output_expanded: false,
            todo: Vec::new(),
            todo_total: 0,
            todo_done: 0,
            todo_expanded: false,
            scrollbar_ticks: 0,
            spinner_frame: 0,
        };
        app.transcript.push(Entry::Header);
        app
    }

    /// The current input text (joined across lines).
    pub fn input_text(&self) -> String {
        self.input.lines().join("\n")
    }

    /// Mark the app as running (or not) on the status line.
    pub fn set_running(&mut self, running: bool) {
        self.status.running = running;
        if !running {
            // Idle: the indicator hides, so the frame index can restart.
            self.spinner_frame = 0;
        }
    }

    /// The current spinner frame character (pi braille loader).
    fn spinner_char(&self) -> char {
        SPINNER_FRAMES[self.spinner_frame % SPINNER_FRAMES.len()]
    }

    /// Key handling while a turn runs on the worker thread (ticket 07 R3,
    /// ADR-0033 D1): the composer stays live so a mid-turn key can redirect the
    /// run instead of being dropped.
    ///
    /// - `Enter` steers ([`Effect::Steer`]): the text reaches the model before
    ///   its next request. A second `prompt` is refused, so this is what
    ///   submitting during a turn means.
    /// - `Alt+Enter` queues a follow-up ([`Effect::FollowUp`]): the same run
    ///   answers it when it would otherwise stop.
    /// - `Shift+Enter` / `Ctrl+J` insert a newline and every other editing key
    ///   edits the box; `↑`/`↓`/`Tab` and the paging keys stay idle-only
    ///   (history recall, `/` completion and transcript paging are idle
    ///   gestures, and `/` commands are idle-only anyway).
    /// - bare `Esc` cancels the run ([`Effect::CancelRunning`]); the shell then
    ///   withdraws the queues and hands the text back.
    /// - `Ctrl+C` / `Ctrl+D` set a quit-after-turn flag (the current turn keeps
    ///   streaming to completion); `Ctrl+T` folds or unfolds the Todo panel —
    ///   the panel matters most while work is happening, so it stays reachable.
    ///
    /// Called by the shell's running loop instead of [`App::handle_key`].
    pub fn handle_key_running(&mut self, key: KeyEvent) -> Option<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('d') => return Some(Effect::QuitAfterTurn),
                // Same local view gesture as in `handle_key`: no Effect.
                KeyCode::Char('t') => {
                    self.todo_expanded = !self.todo_expanded;
                    return None;
                }
                _ => {}
            }
        }
        // Bare Esc cancels the run; modified variants (Ctrl/Alt/Shift+Esc)
        // are not cancels.
        if key.code == KeyCode::Esc && key.modifiers.is_empty() {
            return Some(Effect::CancelRunning);
        }
        match key.code {
            // Alt+Enter queues a follow-up, Shift+Enter edits like the idle
            // reducer: the same Enter key, one modifier apart per intent.
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT) => {
                self.queue_running_input(PendingKind::FollowUp)
            }
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.input.insert_newline();
                None
            }
            KeyCode::Enter => self.queue_running_input(PendingKind::Steering),
            // Idle-only gestures: history recall, `/` completion and paging the
            // transcript never act on a running turn.
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::PageUp | KeyCode::PageDown => {
                None
            }
            // Everything else edits the composer, like the idle reducer's
            // fall-through (Ctrl+J is pi's newline key).
            _ => {
                if key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.input.insert_newline();
                } else {
                    self.input.input(key);
                }
                None
            }
        }
    }

    /// Take the composer as a mid-turn queued entry of `kind`: clear the box,
    /// record the text in the recall snapshot, and resolve it into an
    /// [`Effect`].
    ///
    /// The record is the in-memory ↑/↓ snapshot only — the CLI writes its own
    /// `HistoryStore` from `submit`, and the queue path has no emit seam: a
    /// failed history write must not turn an accepted entry into an error (the
    /// text *is* queued). A steering message therefore survives in recall for
    /// this process, not across a restart.
    ///
    /// Slash input is refused with a notice and stays in the box: the command
    /// registry's semantics (session switching, quitting, replay) are
    /// idle-only, and handing the literal `/help` to the model would be worse
    /// than saying so. An empty box queues nothing.
    fn queue_running_input(&mut self, kind: PendingKind) -> Option<Effect> {
        let text = self.input_text();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('/') {
            self.transcript.push(Entry::Notice(
                "commands are idle-only; wait for the turn to end".to_string(),
            ));
            self.reset_view();
            return None;
        }
        let text = trimmed.to_string();
        self.clear_input();
        self.record_prompt(text.clone());
        Some(match kind {
            PendingKind::Steering => Effect::Steer(text),
            PendingKind::FollowUp => Effect::FollowUp(text),
        })
    }

    /// Show a queued entry in the transcript. The shell calls this only after
    /// the runtime accepted the text, so the transcript never claims a message
    /// the queue does not hold (a full queue shows an error line and hands the
    /// text back instead).
    pub fn pending_queued(&mut self, kind: PendingKind, text: impl Into<String>) {
        self.transcript.push(Entry::Pending {
            kind,
            text: text.into(),
        });
        self.reset_view();
    }

    /// Hand `text` back to the composer after the runtime refused it, appended
    /// as its own line so nothing the user already typed is lost.
    pub fn restore_input(&mut self, text: &str) {
        let existing = self.input_text();
        let restored = if existing.trim().is_empty() {
            text.to_string()
        } else {
            format!("{existing}\n{text}")
        };
        self.set_input_text(&restored);
    }

    /// Every pending queue was withdrawn (Esc aborted the turn): drop the
    /// queued lines and hand the withdrawn text back to the composer, so
    /// nothing queued is lost silently (ADR-0033 D1/D5).
    pub fn withdraw_pending(&mut self, withdrawn: &[String]) {
        self.transcript
            .retain(|entry| !matches!(entry, Entry::Pending { .. }));
        for text in withdrawn {
            self.restore_input(text);
        }
        self.reset_view();
    }

    /// Append a boxed user prompt block (typed, recalled, or `/!!`-replayed
    /// prompts all render the same way; the `> prompt` notice line is gone).
    fn push_user_prompt(&mut self, text: impl Into<String>) {
        self.transcript
            .push(Entry::UserPrompt { text: text.into() });
        self.reset_view();
    }

    /// On-key reducer: returns the effect (if any) the loop must fulfil.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Effect> {
        // Global control keys first: Ctrl+C / Ctrl+D quit from any state;
        // Ctrl+O toggles tool-output expansion (pi `toolOutputExpanded`).
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') | KeyCode::Char('d') => return Some(Effect::Quit),
                KeyCode::Char('o') => {
                    self.tool_output_expanded = !self.tool_output_expanded;
                    return None;
                }
                // Pure view gesture (same shape as Ctrl+O): the Todo panel's
                // fold is local UI state, so no Effect reaches the CLI.
                KeyCode::Char('t') => {
                    self.todo_expanded = !self.todo_expanded;
                    return None;
                }
                _ => {}
            }
        }
        // The picker is modal: while it is open every other key belongs to its
        // list, never to the input box or history recall. Closing it is a
        // view gesture, so only Enter produces an effect.
        if self.picker.is_some() {
            return self.handle_picker_key(key);
        }
        let completion_open = self.completion.is_some();
        match key.code {
            // ↑/↓ with the completion popup open navigate it (wrap-around);
            // otherwise they enter history recall at the empty input or move
            // the text-area cursor.
            KeyCode::Up | KeyCode::Down => {
                if completion_open {
                    self.completion_arrow(key.code);
                } else {
                    self.handle_vertical(key);
                }
                None
            }
            // Enter with the popup open applies the selected completion and
            // submits it (execute); otherwise recall/newline/submit as before.
            KeyCode::Enter => {
                if completion_open && !key.modifiers.contains(KeyModifiers::SHIFT) {
                    self.accept_completion_and_submit()
                } else {
                    let effect = self.handle_enter(key);
                    self.refresh_completion();
                    effect
                }
            }
            // Tab accepts the selected completion onto the buffer with a
            // trailing space (no submit); with `/` typed but no popup yet it
            // force-opens the popup; otherwise the text area handles it.
            KeyCode::Tab => {
                if completion_open {
                    self.accept_completion();
                } else if self.input_text().starts_with('/') {
                    self.refresh_completion();
                } else {
                    self.input.input(key);
                }
                None
            }
            // Escape cancels the popup (keeps the typed text) and recall.
            KeyCode::Esc => {
                self.recall = None;
                self.completion = None;
                None
            }
            // PageUp/PageDown page the completion list while it is open;
            // otherwise they scroll the transcript.
            KeyCode::PageUp => {
                if completion_open {
                    self.completion_page(PAGE_LINES, true);
                } else {
                    self.scroll_up(PAGE_LINES);
                }
                None
            }
            KeyCode::PageDown => {
                if completion_open {
                    self.completion_page(PAGE_LINES, false);
                } else {
                    self.scroll_down(PAGE_LINES);
                }
                None
            }
            // Everything else exits recall (if active), goes to the text area
            // (typing, arrows, ...), and recomputes the completion popup.
            _ => {
                self.recall = None;
                // pi's newline key: Ctrl+J inserts a newline (tui_textarea
                // would otherwise treat it as delete-line-by-head).
                if key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    self.input.insert_newline();
                } else {
                    self.input.input(key);
                }
                self.refresh_completion();
                None
            }
        }
    }

    /// Key handling while the session picker is open (ADR-0018 D2): `↑`/`↓`
    /// move one row, `PgUp`/`PgDn` a page, `Enter` loads the picked session,
    /// and `Esc` closes the view. Both ends clamp; no key reaches the input
    /// box, and only `Enter` yields an [`Effect`].
    fn handle_picker_key(&mut self, key: KeyEvent) -> Option<Effect> {
        match key.code {
            KeyCode::Up => {
                self.picker_move(-1);
                None
            }
            KeyCode::Down => {
                self.picker_move(1);
                None
            }
            KeyCode::PageUp => {
                self.picker_move(-(PAGE_LINES as isize));
                None
            }
            KeyCode::PageDown => {
                self.picker_move(PAGE_LINES as isize);
                None
            }
            // Enter on an empty list has nothing to load and leaves the
            // picker open (its hint only offers Esc).
            KeyCode::Enter => {
                let row = self
                    .picker
                    .as_ref()
                    .and_then(|p| p.rows.get(p.selected))
                    .cloned()?;
                self.picker = None;
                Some(Effect::LoadSession { id: row.id })
            }
            KeyCode::Esc => {
                self.picker = None;
                None
            }
            _ => None,
        }
    }

    /// Move the picker selection by `delta` rows (negative = up), clamped to
    /// the list.
    fn picker_move(&mut self, delta: isize) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if picker.rows.is_empty() {
            picker.selected = 0;
            return;
        }
        let max = picker.rows.len() - 1;
        picker.selected = (picker.selected as isize + delta).clamp(0, max as isize) as usize;
    }

    /// Mouse reducer, the wheel's sibling of [`App::handle_key`]: the wheel
    /// scrolls the transcript, everything else a mouse can report is ignored.
    ///
    /// Only `ScrollUp` / `ScrollDown` do anything, and they reuse the existing
    /// scroll semantics ([`App::scroll_up`] / [`App::scroll_down`]): upward
    /// stops following, returning to the bottom re-follows, and the scrollbar
    /// fade counter restarts. A transcript that already fits the pane has
    /// nowhere to scroll, so scrolling it is a complete no-op. Pointer
    /// coordinates, modifiers, clicks, press/release, drags, motion and the
    /// horizontal wheel change nothing — so a stray mouse can neither move the
    /// input cursor, expand a tool block, pick a completion, nor cancel a
    /// running turn. In particular the wheel is *not* `↑`/`↓`: it never enters
    /// input-history recall (that keyboard semantic is untouched).
    ///
    /// Yields no [`Effect`]: the wheel is a view-only gesture, never an action.
    ///
    /// While the picker is open the wheel is the list's, not the transcript's:
    /// it moves the selection by [`WHEEL_LINES`] rows and leaves `scroll`,
    /// `follow` and the scrollbar fade counter untouched (ADR-0018 D2).
    pub fn handle_mouse(&mut self, event: MouseEvent) {
        if self.picker.is_some() {
            match event.kind {
                MouseEventKind::ScrollUp => self.picker_move(-(WHEEL_LINES as isize)),
                MouseEventKind::ScrollDown => self.picker_move(WHEEL_LINES as isize),
                _ => {}
            }
            return;
        }
        match event.kind {
            MouseEventKind::ScrollUp => self.scroll_up(WHEEL_LINES),
            MouseEventKind::ScrollDown => self.scroll_down(WHEEL_LINES),
            _ => {}
        }
    }

    /// Whether the `/` completion popup should currently be active: the whole
    /// input is a single line, it starts with `/`, and no argument whitespace
    /// has been typed yet (a space closes the popup so the user can type
    /// arguments after the completed command name).
    fn completion_active(&self) -> bool {
        self.input.lines().len() == 1
            && self.input_text().starts_with('/')
            && !self.input_text()[1..].contains(char::is_whitespace)
    }

    /// Recompute the candidate list from the current input. An untouched
    /// auto-highlight re-ranks with every keystroke so the best match is
    /// always pre-selected; the selection becomes sticky only after the user
    /// moves it (↑/↓/Page), and then only while that candidate stays in the
    /// list — a pick that leaves the filtered list falls back to auto.
    /// Closes the popup when the input leaves the `/` context or nothing
    /// matches.
    fn refresh_completion(&mut self) {
        if !self.completion_active() {
            self.completion = None;
            return;
        }
        let items = self.completions.complete(&self.input_text());
        if items.is_empty() {
            self.completion = None;
            return;
        }
        let kept = self
            .completion
            .as_ref()
            .filter(|c| c.manual)
            .and_then(|c| c.items.get(c.selected).map(|i| i.value.clone()));
        let kept_index = kept
            .as_ref()
            .and_then(|value| items.iter().position(|i| i.value == *value));
        let mut comp = Completion {
            items,
            // No kept pick (auto mode, or the manual pick got filtered out)
            // selects the current best match and re-enters auto mode.
            selected: kept_index.unwrap_or(0),
            offset: 0,
            manual: kept_index.is_some(),
        };
        comp.clamp_offset();
        self.completion = Some(comp);
    }

    /// Move the completion selection, wrapping around the ends.
    fn completion_arrow(&mut self, code: KeyCode) {
        let Some(comp) = self.completion.as_mut() else {
            return;
        };
        let len = comp.items.len();
        if len == 0 {
            return;
        }
        match code {
            KeyCode::Up => comp.selected = (comp.selected + len - 1) % len,
            KeyCode::Down => comp.selected = (comp.selected + 1) % len,
            _ => {}
        }
        // A user move makes the highlight sticky across later keystrokes.
        comp.manual = true;
        comp.clamp_offset();
    }

    /// Move the completion selection by a page of `lines`, saturating at the
    /// ends (no wrap-around for pages).
    fn completion_page(&mut self, lines: usize, up: bool) {
        let Some(comp) = self.completion.as_mut() else {
            return;
        };
        let max = comp.items.len().saturating_sub(1);
        if up {
            comp.selected = comp.selected.saturating_sub(lines);
        } else {
            comp.selected = (comp.selected + lines).min(max);
        }
        comp.manual = true;
        comp.clamp_offset();
    }

    /// Accept the selected completion onto the input buffer with a trailing
    /// space (cursor lands after it) and close the popup, without submitting.
    /// No-op when there is no active popup or nothing is selected.
    fn accept_completion(&mut self) {
        let Some(comp) = self.completion.take() else {
            return;
        };
        if let Some(item) = comp.items.get(comp.selected) {
            self.set_input_text(&format!("{} ", item.value));
        }
    }

    /// Apply the selected completion to the buffer (no trailing space) and
    /// submit it as a command: Enter executes the selection, not the literal
    /// partial text. Falls back to a plain submit when there is no popup.
    fn accept_completion_and_submit(&mut self) -> Option<Effect> {
        let Some(comp) = self.completion.take() else {
            return self.submit_current_input();
        };
        if let Some(item) = comp.items.get(comp.selected).cloned() {
            self.set_input_text(&item.value);
        }
        self.submit_current_input()
    }

    /// Handle ↑/↓: history recall or text-area cursor movement.
    fn handle_vertical(&mut self, key: KeyEvent) {
        if self.recall.is_some() {
            self.recall_arrow(key.code);
            return;
        }
        // Both ↑ and ↓ at the empty input enter recall at the newest entry.
        if self.input_text().is_empty() && !self.history.is_empty() {
            self.enter_recall_newest();
            return;
        }
        // Non-empty input: let tui-textarea move the cursor as usual.
        self.input.input(key);
    }

    /// Handle Enter: replay a recalled prompt, insert a newline, or submit.
    fn handle_enter(&mut self, key: KeyEvent) -> Option<Effect> {
        // Enter on a recalled prompt re-runs it as a fresh turn without
        // re-recording it (same semantics as the `/!!` / `/!N` replay path).
        if let Some(recall) = self.recall.take() {
            let text = self.history.get(recall.index).cloned()?;
            self.clear_input();
            self.push_user_prompt(text.clone());
            return Some(Effect::SubmitPrompt(Prompt {
                text,
                record: false,
            }));
        }
        if key.modifiers.contains(KeyModifiers::SHIFT) {
            self.input.insert_newline();
            return None;
        }
        self.submit_current_input()
    }

    /// Navigate within recall: ↑ goes older, ↓ goes newer; ↓ at the newest
    /// entry exits recall back to empty editing.
    fn recall_arrow(&mut self, code: KeyCode) {
        let Some(recall) = self.recall else { return };
        let max = self.history.len().saturating_sub(1);
        match code {
            KeyCode::Up => self.load_recall(recall.index.saturating_sub(1)),
            KeyCode::Down => {
                if recall.index == max {
                    self.recall = None;
                    self.clear_input();
                } else {
                    self.load_recall(recall.index + 1);
                }
            }
            _ => {}
        }
    }

    /// Enter recall at the newest stored prompt.
    fn enter_recall_newest(&mut self) {
        let max = self.history.len().saturating_sub(1);
        self.load_recall(max);
    }

    /// Load the prompt at `index` into the input box and mark recall active.
    fn load_recall(&mut self, index: usize) {
        if index < self.history.len() {
            let text = self.history[index].clone();
            self.recall = Some(Recall { index });
            self.set_input_text(&text);
        }
    }

    /// Seed the ↑/↓ recall snapshot from `HistoryStore` entries (oldest
    /// first, newest last — recall starts at the newest entry, matching
    /// `/!1`). The terminal loop calls this at startup.
    pub fn set_history(&mut self, entries: Vec<String>) {
        self.history = entries;
    }

    /// Replace the input box contents (used when recalling a stored prompt).
    fn set_input_text(&mut self, text: &str) {
        self.input = input_with_text(text);
    }

    /// Record a freshly submitted prompt at the end of the recall snapshot
    /// (`HistoryStore` order: oldest first, newest last). Replays never
    /// record, mirroring `HistoryStore::append` on the persistence side.
    fn record_prompt(&mut self, prompt: String) {
        self.history.push(prompt);
    }

    /// Draw the whole screen into `area` of the given frame.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        // The picker is the library's one non-chat view: while it is open it
        // replaces the whole frame (transcript, popup, editor, footer alike).
        if self.picker.is_some() {
            self.draw_picker(frame, area);
            return;
        }
        // The completion popup (when open) is an extra region between the
        // input box and the footer: a bordered list of `visible` rows plus a
        // muted `(i/n)` scroll-info row when the list overflows.
        let completion = self.completion.as_ref();
        let visible = completion
            .map(|c| c.items.len().min(COMPLETION_VISIBLE))
            .unwrap_or(0);
        let scroll_info = completion.map(|c| c.items.len() > visible).unwrap_or(false);
        // Borderless SelectList popup (ticket 02) with a full-width top
        // separator line (ticket 05): one row per visible candidate plus the
        // `(i/n)` overflow row when it overflows, plus 1 separator row. The
        // separator keeps a clear visual gap between the transcript and the
        // popup (which sits directly above the input box). No box border.
        let popup_height = if completion.is_some() && visible > 0 {
            (visible + usize::from(scroll_info)) as u16 + 1
        } else {
            0
        };

        // Word-wrap the input at the box's content width and let the box grow
        // with its content (up to 30% of the terminal), so multi-line prompts
        // stay visible while editing (pi-style).
        let input_content_width = (area.width.saturating_sub(2)).max(1) as usize;
        let (input_rows, cursor) = wrapped_input(&self.input, input_content_width);
        let input_height = input_box_height(area.height, input_rows.len());
        let running = self.status.running;

        // Dock: transcript | popup | todo | editor | footer. Both the popup
        // and the Todo panel (0 rows when empty) eat into the transcript, so
        // the input box and footer stay anchored at the bottom and never
        // shift. The completion popup sits *above* the Todo panel. The runner
        // status is embedded in the editor's top border while running.
        let desired_todo_height = if self.todo_total == 0 {
            0
        } else if !self.todo_expanded {
            1
        } else {
            1u16.saturating_add(self.todo.len() as u16)
        };
        // Never squeeze the transcript down to nothing on a small terminal.
        let available = area
            .height
            .saturating_sub(input_height + FOOTER_HEIGHT + popup_height + 1);
        let todo_height = desired_todo_height.min(available);

        let [
            transcript_area,
            popup_area,
            todo_area,
            input_area,
            footer_area,
        ] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(popup_height),
            Constraint::Length(todo_height),
            Constraint::Length(input_height),
            Constraint::Length(FOOTER_HEIGHT),
        ])
        .areas(area);

        // Transcript pane: full-bleed, windowed to the pane height; block
        // rows are already width-fitted (user/tool boxes pad to the width,
        // markdown wraps), so nothing is truncated.
        let content_width = transcript_area.width;
        self.content_width = content_width;
        self.view_height = transcript_area.height;
        let lines = self.visible_lines(transcript_area.height, content_width);
        frame.render_widget(Paragraph::new(lines), transcript_area);
        self.render_scrollbar(frame, transcript_area, self.total_lines());

        // Input box: word-wrapped rows, dynamic height, cursor kept visible.
        // The runner status is drawn into the box's top border while running.
        render_input(
            frame,
            input_area,
            &self.input,
            &input_rows,
            cursor,
            running,
            self.spinner_char(),
        );

        // Completion popup, when active (pi SelectList style, borderless,
        // above the input box — ticket 02).
        if let Some(comp) = &self.completion
            && popup_height > 0
        {
            self.render_completion(frame, popup_area, comp);
        }

        if todo_height > 0 {
            render_todo(
                frame,
                todo_area,
                &self.todo,
                self.todo_total,
                self.todo_done,
                self.todo_expanded,
            );
        }

        // Status indicator: the runner status is embedded in the input box's
        // top border (render_input) while a turn runs; there is no separate
        // status row.
        self.render_footer(frame, footer_area);
    }

    /// Draw the full-screen session picker (ADR-0018 D2): a one-line header
    /// (`Sessions (this project)` left, the row count right), the row list
    /// with its `(i/n)` overflow indicator, and a two-line footer whose first
    /// row is the key hint and whose second stays blank so the picker's bottom
    /// edge sits where the chat footer's does. The selection window is
    /// re-clamped here, where the pane height is known.
    fn draw_picker(&mut self, frame: &mut Frame, area: Rect) {
        let [header_area, list_area, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(FOOTER_HEIGHT),
        ])
        .areas(area);

        // Read the current-session marker before borrowing the picker mutably.
        let session_id = self.status.session_id.clone();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let width = area.width as usize;
        let total = picker.rows.len();

        frame.render_widget(
            Paragraph::new(right_aligned_pair(
                PICKER_TITLE,
                &format!("{total} saved"),
                width,
            )),
            header_area,
        );

        let height = list_area.height as usize;
        let mut rows: Vec<Line<'static>> = Vec::new();
        if total == 0 {
            rows.push(Line::styled(PICKER_EMPTY_LIST.to_string(), fg(Token::Dim)));
        } else {
            // The `(i/n)` indicator takes the last list row when the list does
            // not fit, so the window shrinks by one.
            let overflow = total > height;
            let visible = if overflow {
                height.saturating_sub(1)
            } else {
                height
            };
            if visible > 0 {
                if picker.selected < picker.offset {
                    picker.offset = picker.selected;
                } else if picker.selected >= picker.offset + visible {
                    picker.offset = picker.selected + 1 - visible;
                }
                picker.offset = picker.offset.min(total.saturating_sub(visible));
            } else {
                picker.offset = picker.offset.min(total - 1);
            }
            let end = (picker.offset + visible).min(total);
            for i in picker.offset..end {
                let selected = i == picker.selected;
                let current = picker.rows[i].id == session_id;
                rows.push(picker_row(&picker.rows[i], selected, current, width));
            }
            if overflow {
                rows.push(Line::styled(
                    format!("  ({}/{total})", picker.selected + 1),
                    fg(Token::Muted),
                ));
            }
        }
        frame.render_widget(Paragraph::new(rows), list_area);

        let hint = if total == 0 {
            PICKER_EMPTY_HINT
        } else {
            PICKER_HINT
        };
        frame.render_widget(
            Paragraph::new(vec![Line::styled(hint.to_string(), fg(Token::Dim))]),
            footer_area,
        );
    }

    /// Render the pi-style two-line dock footer (ADR-0006 D5): line 1 = dim
    /// `~/path (branch) • session`, line 2 = dim stats + the context segment
    /// (colored by its level) with the model right-aligned; both truncated to
    /// the pane width. Composed from pure footer-formatting functions so the
    /// layout is unit-testable.
    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        if area.is_empty() || area.width < 2 {
            return;
        }
        let width = area.width as usize;
        let home = std::env::var("HOME").ok();
        let pwd = crate::footer::format_cwd_for_footer(&self.status.cwd, home.as_deref());
        let mut pwd = pwd;
        if let Some(branch) = &self.status.branch {
            pwd = format!("{pwd} ({branch})");
        }
        pwd = format!("{} • {}", pwd, self.status.session_id);
        let line1 = crate::footer::truncate_width_str(&pwd, width);

        let stats = crate::footer::stats_parts(&self.status.usage);
        // The context segment (ticket 04): its own text plus the level, so
        // the renderer can color it. Hidden when the status has no context
        // yet (the SessionChanged transition, ticket 05).
        let context = self
            .status
            .context
            .map(|c| crate::footer::context_part(c.percent, c.window));
        let (stats_text, ctx_segment, model_part) = crate::footer::stats_line_with_context(
            &stats,
            context.as_ref().map(|(text, _)| text.as_str()),
            &self.status.model,
            width,
        );
        let mut spans = vec![Span::styled(stats_text, fg(Token::Dim))];
        if let (Some(ctx_text), Some((_, level))) = (ctx_segment, &context) {
            let style = match level {
                crate::footer::ContextLevel::Critical => fg(Token::Error),
                crate::footer::ContextLevel::Warn => fg(Token::Warning),
                crate::footer::ContextLevel::Normal => fg(Token::Dim),
            };
            spans.push(Span::styled(ctx_text, style));
        }
        spans.push(Span::styled(model_part, fg(Token::Dim)));

        let rows = vec![Line::styled(line1, fg(Token::Dim)), Line::from(spans)];
        frame.render_widget(Paragraph::new(rows), area);
    }

    /// Render the `/` completion popup into `area`: a full-width top separator
    /// line (`─`, `Token::Border`) followed by bare SelectList rows (pi style,
    /// no box, no title) — selected row `→ ` prefix + name in `accent`,
    /// non-selected rows default, descriptions `muted`, and a muted `(i/n)`
    /// overflow row when the list overflows [`COMPLETION_VISIBLE`] (tickets
    /// 02 + 05). Rendered above the input box so the input position stays
    /// stable; the separator keeps a visual gap from the transcript.
    fn render_completion(&self, frame: &mut Frame, area: Rect, comp: &Completion) {
        let visible = comp.items.len().min(COMPLETION_VISIBLE);
        let start = comp.offset;
        let end = (comp.offset + visible).min(comp.items.len());
        let window: &[CompletionItem] = &comp.items[start..end];

        let name_width = window
            .iter()
            .map(|i| i.value.chars().count())
            .max()
            .unwrap_or(0);
        let mut rows: Vec<Line> =
            Vec::with_capacity(window.len() + usize::from(comp.items.len() > visible) + 1);
        // Top separator: full-width `─` in the semantic border color, so the
        // popup reads as a distinct region from the transcript above it.
        rows.push(Line::from(vec![Span::styled(
            "─".repeat(area.width as usize),
            fg(Token::Border),
        )]));
        for (i, item) in window.iter().enumerate() {
            let selected = (start + i) == comp.selected;
            let prefix = if selected { "→ " } else { "  " };
            let name = format!("{prefix}{:<width$}", item.value, width = name_width);
            // pi SelectList: selected prefix + text are `accent`, no bold, no
            // background inversion.
            let name_style = if selected {
                fg(Token::Accent)
            } else {
                Style::default()
            };
            let mut spans = vec![Span::styled(name, name_style)];
            if !item.description.is_empty() {
                spans.push(Span::styled(
                    format!("  {}", item.description),
                    fg(Token::Muted),
                ));
            }
            rows.push(Line::from(spans));
        }

        let total = comp.items.len();
        if total > visible {
            // SelectList scroll info `(i/n)`, muted (its own row, last).
            rows.push(Line::styled(
                format!("  ({}/{total})", comp.selected + 1),
                fg(Token::Muted),
            ));
        }
        frame.render_widget(Paragraph::new(rows), area);
    }

    /// Apply one display item: the TUI's only way in (ADR-0014 D2).
    ///
    /// Consecutive streamed text (and reasoning) fragments merge into a
    /// single assistant/thinking block, so a multi-delta stream renders as one
    /// flowing block. Tool start/result pair into one block (sequential per
    /// the shared runner); turn markers and the `✓ done` stop line are gone.
    /// CLI-owned state (notices, errors, prompts, usage, skills, branch,
    /// session changes) lands in the transcript/status line directly.
    ///
    /// The view follows the content instead of jumping: while the user is at
    /// the bottom it stays anchored there, and while the user has scrolled up
    /// it stays on the rows being read (the offset counts rows up from the
    /// bottom, so it grows with the transcript). Without that, every streamed
    /// delta would yank a mid-run reader back to the bottom.
    pub fn apply(&mut self, item: RenderItem) {
        // Only a parked view needs the before/after height.
        let parked_at = (!self.follow).then(|| self.total_lines());
        match item {
            RenderItem::Text(fragment) => {
                if let Some(Entry::Assistant { text }) = self.transcript.last_mut() {
                    text.push_str(&fragment);
                } else {
                    self.transcript.push(Entry::Assistant { text: fragment });
                }
            }
            RenderItem::Reasoning(fragment) => {
                if let Some(Entry::Thinking { text }) = self.transcript.last_mut() {
                    text.push_str(&fragment);
                } else {
                    self.transcript.push(Entry::Thinking { text: fragment });
                }
            }
            RenderItem::ToolStart {
                tool_call_id,
                name,
                arguments,
            } => {
                self.transcript.push(Entry::Tool {
                    tool_call_id,
                    name,
                    args: arguments,
                    output: String::new(),
                    status: ToolStatus::Pending,
                });
            }
            RenderItem::ToolResult {
                tool_call_id,
                name,
                ok,
                result,
            } => {
                let status = if ok {
                    ToolStatus::Success
                } else {
                    ToolStatus::Error
                };
                // Pair on the call id: it is unique per invocation, so the
                // same tool called several times in one parallel batch stays
                // unambiguous (pairing by name would swap their outputs).
                let pending = self.transcript.iter().rposition(|entry| {
                    matches!(
                        entry,
                        Entry::Tool {
                            tool_call_id: id,
                            status: ToolStatus::Pending,
                            ..
                        } if *id == tool_call_id
                    )
                });
                if let Some(idx) = pending {
                    if let Entry::Tool {
                        output, status: st, ..
                    } = &mut self.transcript[idx]
                    {
                        output.push_str(&result);
                        *st = status;
                    }
                } else {
                    // A result whose start was never seen keeps its own block.
                    self.transcript.push(Entry::Tool {
                        tool_call_id,
                        name,
                        args: String::new(),
                        output: result,
                        status,
                    });
                }
            }
            RenderItem::Notice(text) => self.transcript.push(Entry::Notice(text)),
            RenderItem::Error(text) => self.transcript.push(Entry::Error(text)),
            RenderItem::UserPrompt(text) => {
                // A user message the front end did not echo itself: a delivered
                // steering / follow-up entry (or one demoted into a later
                // turn's would-stop). It is an ordinary user message in the
                // Message history, so it renders as the same boxed block a
                // typed prompt gets; a matching queued line turns into it in
                // place, so the transcript keeps delivery order.
                let queued = self.transcript.iter().rposition(
                    |entry| matches!(entry, Entry::Pending { text: t, .. } if *t == text),
                );
                match queued {
                    Some(idx) => self.transcript[idx] = Entry::UserPrompt { text },
                    None => self.transcript.push(Entry::UserPrompt { text }),
                }
            }
            RenderItem::Skill { name, content } => {
                self.transcript.push(Entry::Skill { name, content })
            }
            RenderItem::Usage { usage, context } => {
                self.status.usage = usage;
                // The context segment tracks the latest estimate; `None` hides
                // it (the SessionChanged transition).
                self.status.context = context;
            }
            RenderItem::Branch(branch) => self.status.branch = branch,
            // The picker takes over the frame; opening it leaves the
            // transcript (and its parked view) untouched.
            RenderItem::SessionPicker { rows } => {
                self.picker = Some(Picker {
                    rows,
                    selected: 0,
                    offset: 0,
                });
                return;
            }
            // Todo data never enters the transcript, so it returns early:
            // running the parked-view bookkeeping would reset a reader's
            // scroll position on every Todo refresh.
            RenderItem::TodoList { rows, total, done } => {
                self.todo = rows;
                self.todo_total = total;
                self.todo_done = done;
                return;
            }
            // A new or loaded session drops the old transcript — and the view
            // state with it. The startup header returns, the footer's usage
            // restarts at zero (usage belongs to the live session, ADR-0018
            // D4) and any open picker closes; the CLI emits the accompanying
            // notice as its own item. The context segment belongs to the
            // session that just left: it hides until the CLI re-establishes it
            // with the follow-up Usage item, so a switching session never
            // shows stale context (ticket 05).
            RenderItem::SessionChanged { id } => {
                self.transcript.clear();
                self.transcript.push(Entry::Header);
                self.status.usage = FooterUsage::default();
                self.status.context = None;
                self.status.session_id = id;
                self.picker = None;
                // The Todo panel and its fold belong to the Session that just
                // left: clear both locally, even if the fresh list lands a
                // moment later.
                self.todo.clear();
                self.todo_total = 0;
                self.todo_done = 0;
                self.todo_expanded = false;
                self.reset_view();
                return;
            }
        }
        match parked_at {
            None => self.reset_view(),
            Some(before) => {
                let after = self.total_lines();
                self.scroll = self.scroll.saturating_add(after.saturating_sub(before));
            }
        }
    }

    /// One loop frame (~80ms): decrement the scrollbar fade counter (auto
    /// mode) and advance the spinner frame while a turn runs (pi's loader
    /// ticks at 80ms). The terminal loop calls this every frame, so the
    /// transcript scrollbar fades out ~1s after the last scroll gesture and
    /// the status spinner animates while running.
    pub fn tick(&mut self) {
        if self.scrollbar_ticks > 0 {
            self.scrollbar_ticks -= 1;
        }
        if self.status.running {
            self.spinner_frame = self.spinner_frame.wrapping_add(1);
        }
    }

    /// Re-anchor the view at the bottom (follow mode): used when a prompt is
    /// submitted, when the transcript is replaced, and after new content while
    /// the user is already following it. A parked view (scrolled up) is left
    /// alone by [`App::apply`].
    fn reset_view(&mut self) {
        self.scroll = 0;
        self.follow = true;
        self.scrollbar_ticks = 0;
    }

    /// Scroll the transcript up `lines` and stop following. The offset is
    /// capped at [`max_scroll`], so the pane stays full of transcript rows: a
    /// scroll gesture (wheel or page key) can never leave blank rows below the
    /// top of the content. A transcript that already fits the pane has nothing
    /// to scroll to, so the call is a complete no-op — it does not stop
    /// following or restart the scrollbar fade either, which keeps a short
    /// transcript from silently departing the follow mode.
    fn scroll_up(&mut self, lines: usize) {
        let total = self.total_lines();
        let max = max_scroll(total, self.view_height as usize);
        if max == 0 {
            return;
        }
        self.follow = false;
        self.scrollbar_ticks = SCROLLBAR_FADE_TICKS;
        self.scroll = (self.scroll + lines).min(max);
    }

    /// Scroll the transcript down `lines`; reaching the bottom re-follows.
    fn scroll_down(&mut self, lines: usize) {
        self.follow = false;
        self.scrollbar_ticks = SCROLLBAR_FADE_TICKS;
        self.scroll = self.scroll.saturating_sub(lines);
        if self.scroll == 0 {
            self.follow = true;
        }
    }

    /// Number of transcript rows across all entries at the current content
    /// width (falling back to a small width estimate before the first draw).
    fn total_lines(&self) -> usize {
        let width = self.content_width.max(1) as usize;
        self.all_rows(width).len()
    }

    /// The window of transcript rows visible in a pane of `height` rows and
    /// `width` columns. Block rows are already width-fitted (user/tool boxes
    /// pad to the full width, markdown wraps), so every returned row fits the
    /// pane and no content is truncated.
    fn visible_lines(&self, height: u16, width: u16) -> Vec<Line<'static>> {
        let height = height as usize;
        let total = self.total_lines();
        if total == 0 || height == 0 {
            return Vec::new();
        }
        let max_scroll = max_scroll(total, height);
        let scroll = self.scroll.min(max_scroll);
        let end = total.saturating_sub(scroll);
        let start = end.saturating_sub(height);

        let all = self.all_rows(width as usize);
        all[start..end].to_vec()
    }

    /// Build every transcript row once (used by both the window and the
    /// scrollbar thumb math). Exactly one plain blank row separates each entry
    /// from the one above it; the header is first and gets none, and nothing is
    /// appended after the last block, so the transcript never carries dead
    /// space above the dock. The spacer is a bare [`Line::default`] — the
    /// box-style blocks (user prompt, tool) keep their own padding row *plus*
    /// this true blank row.
    fn all_rows(&self, width: usize) -> Vec<Line<'static>> {
        let mut rows: Vec<Line<'static>> = Vec::new();
        for entry in &self.transcript {
            let block = entry_rows(entry, width, self.tool_output_expanded, &self.version);
            if block.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(Line::default());
            }
            rows.extend(block);
        }
        rows
    }

    /// Whether the transcript scrollbar should render: pi ScrollView auto
    /// mode — the thumb appears after a scroll gesture and fades out after
    /// [`SCROLLBAR_FADE_TICKS`] frames (even while the view stays scrolled).
    fn scrollbar_showing(&self) -> bool {
        self.scrollbar_ticks > 0
    }

    /// Draw the auto-mode right-edge scrollbar thumb (`selectedBg`), over the
    /// rightmost content column (pi ScrollView overlay).
    fn render_scrollbar(&self, frame: &mut Frame, area: Rect, total: usize) {
        if !self.scrollbar_showing() || total <= area.height as usize {
            return;
        }
        let view = area.height as usize;
        let max_offset = total - view;
        let (start, _) = self.viewport(total, view);
        let thumb = (view * view / total).max(1).min(view);
        let band = view - thumb;
        // band == 0 exactly when max_offset == 0, so `max(1)` makes the
        // division safe without an explicit zero-check (clippy: avoid manual
        // checked division).
        let top = start * band / max_offset.max(1);
        for y in top..(top + thumb).min(view) {
            let cell = frame
                .buffer_mut()
                .cell_mut((area.right().saturating_sub(1), area.top() + y as u16));
            if let Some(cell) = cell {
                cell.set_symbol(" ");
                cell.set_style(bg(BgToken::SelectedBg));
            }
        }
    }

    /// The (start, end) row window for the current scroll position.
    fn viewport(&self, total: usize, view: usize) -> (usize, usize) {
        let scroll = self.scroll.min(max_scroll(total, view));
        let end = total.saturating_sub(scroll);
        let start = end.saturating_sub(view);
        (start, end)
    }

    /// Take the current input as a prompt: echo it, clear the box, and resolve
    /// it into an intent. Returns the effect to run.
    ///
    /// Slash input becomes an opaque [`Effect::Command`] — the reducer never
    /// decides what a command means, only that the user typed one (ADR-0013
    /// D3).
    fn submit_current_input(&mut self) -> Option<Effect> {
        let text = self.input_text();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.clear_input();
        if trimmed.starts_with('/') {
            let (name, arg) = split_name_arg(trimmed);
            return Some(Effect::Command {
                name: name.to_string(),
                arg: arg.map(str::to_string),
            });
        }
        self.push_user_prompt(trimmed.to_string());
        self.record_prompt(trimmed.to_string());
        Some(Effect::SubmitPrompt(Prompt {
            text: trimmed.to_string(),
            record: true,
        }))
    }

    /// Reset the input box to a fresh empty multi-line box.
    fn clear_input(&mut self) {
        self.input = fresh_input();
    }
}

/// The largest scroll offset (rows scrolled up from the bottom) that still
/// fills a `view`-row pane with transcript. Scrolling further would only add
/// blank rows below the last visible content, so `PgUp`/`PgDn` and the mouse
/// wheel all stop here. A `view` of 0 (before the first draw has told the app
/// its pane height) degenerates to "keep one row visible", which is what the
/// scroll model used before the height was known.
fn max_scroll(total: usize, view: usize) -> usize {
    total.saturating_sub(view.max(1))
}

/// Build a fresh multi-line input box with placeholder and border.
fn fresh_input() -> TextArea<'static> {
    let mut textarea = TextArea::default();
    decorate_input(&mut textarea);
    textarea
}

/// Build a multi-line input box pre-filled with `text` (recalled prompts).
fn input_with_text(text: &str) -> TextArea<'static> {
    let mut textarea = TextArea::new(text.lines().map(str::to_string).collect());
    decorate_input(&mut textarea);
    // Place the cursor at the end so typing continues after the prompt.
    textarea.move_cursor(CursorMove::Bottom);
    textarea.move_cursor(CursorMove::End);
    textarea
}

/// Shared input-box decoration: placeholder only. The block (border style)
/// is rebuilt per frame in [`render_input`], so the border color can reflect
/// the running state (ADR-0006 D4); the ` input ` title is gone.
fn decorate_input(textarea: &mut TextArea<'static>) {
    textarea.set_placeholder_text("prompt… Enter submits, Shift+Enter newline, ↑ history");
}

/// Render the Todo panel docked above the input box: a bordered-title line
/// with `todo (done/total)` progress, plus the projection's finished rows when
/// expanded. The literal marker arrives with the row, never through the
/// Markdown renderer (`- [*]` is not GFM), and the check box is read-only.
fn render_todo(
    frame: &mut Frame,
    area: Rect,
    rows: &[TodoRow],
    total: usize,
    done: usize,
    expanded: bool,
) {
    let width = area.width as usize;
    if width == 0 || area.height == 0 {
        return;
    }
    let label = format!("── todo ({done}/{total}) ");
    let fill = "─".repeat(width.saturating_sub(display_width(&label)));
    let mut lines: Vec<Line> = vec![Line::from(vec![Span::styled(
        format!("{label}{fill}"),
        fg(Token::Border),
    )])];
    if expanded {
        for row in rows {
            let style = match row.tone {
                TodoTone::Normal => fg(Token::Text),
                TodoTone::Accent => fg(Token::Accent),
                TodoTone::Muted => fg(Token::Muted),
            };
            let text = format!(" {} {}. {}", row.mark, row.id, row.title);
            let pad = width.saturating_sub(display_width(&text));
            lines.push(Line::from(vec![
                Span::styled(text, style),
                Span::raw(" ".repeat(pad)),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Height of the input box (including its border): the wrapped content height
/// plus the border, grown with content but capped at [`MAX_INPUT_RATIO`] of the
/// terminal height (pi-style). At least the resting [`INPUT_HEIGHT`], and never
/// so tall that the footer is pushed off screen.
fn input_box_height(area_height: u16, wrapped_rows: usize) -> u16 {
    let desired = (wrapped_rows as u16).saturating_add(2); // + border
    let max = (area_height.saturating_mul(MAX_INPUT_RATIO) / 100)
        .max(INPUT_HEIGHT)
        .min(area_height.saturating_sub(FOOTER_HEIGHT));
    desired.clamp(INPUT_HEIGHT, max.max(INPUT_HEIGHT))
}

/// Word-wrap the input's logical lines at `width`, returning the visual rows
/// and the cursor's visual (row, col) within them. Every character of the
/// input appears exactly once across the rows (`wrap_to_width` never drops
/// chars), so the cursor column maps exactly. Returns `None` for the cursor
/// when the input is empty (the placeholder shows).
fn wrapped_input(input: &TextArea<'static>, width: usize) -> (Vec<String>, Option<(usize, usize)>) {
    let (cursor_line, cursor_col) = input.cursor();
    let mut rows: Vec<String> = Vec::new();
    let mut cursor = None;
    for (li, line) in input.lines().iter().enumerate() {
        let wrapped = wrap_to_width(line, width);
        let row_start = rows.len();
        rows.extend(wrapped);
        if li == cursor_line {
            let mut consumed = 0usize;
            for (ri, row) in rows[row_start..].iter().enumerate() {
                let n = row.chars().count();
                if cursor_col <= consumed + n {
                    cursor = Some((row_start + ri, cursor_col.saturating_sub(consumed)));
                    break;
                }
                consumed += n;
            }
            if cursor.is_none() {
                // Clamp to the last row of this logical line.
                let last = rows.len().saturating_sub(1);
                cursor = Some((last, rows[last].chars().count()));
            }
        }
    }
    (rows, cursor)
}

/// Render the input box: word-wrapped rows in a bordered block, scrolled so
/// the cursor row stays visible when the content overflows, with the terminal
/// cursor placed at the mapped position (pi-style editor behaviour).
fn render_input(
    frame: &mut Frame,
    area: Rect,
    input: &TextArea<'static>,
    rows: &[String],
    cursor: Option<(usize, usize)>,
    running: bool,
    spinner: char,
) {
    let width = area.width as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    // Keep the cursor row visible when the content is taller than the box.
    let top = match cursor {
        Some((row, _)) if row >= inner_h => row + 1 - inner_h,
        _ => 0,
    };
    let window: Vec<String> = rows.iter().skip(top).take(inner_h).cloned().collect();

    // Semantic border color: `border` blue at rest, `borderAccent` cyan while
    // a turn runs (ADR-0006 D4). The whole status+border row shares it.
    let border_style = fg(if running {
        Token::BorderAccent
    } else {
        Token::Border
    });

    // Borderless-sides editor (ticket 01, pi editor): full-width top and
    // bottom `─` lines with no corners and no vertical sides. While a turn
    // runs the top border embeds the runner status, left-aligned, matching
    // pi's embedWorkingStatus (`── ⠋ Working... ────`), and the mid-turn key
    // hint after it, so steering and follow-up are discoverable exactly when
    // they are available (ADR-0033 D1).
    let status: String = if running {
        let full = format!("── {spinner} {WORKING_MESSAGE} · {RUNNING_HINT} ");
        // Narrow terminals keep the short status; the hint is a nicety.
        if display_width(full.as_str()) + 2 <= width {
            full
        } else {
            format!("── {spinner} {WORKING_MESSAGE} ")
        }
    } else {
        String::new()
    };
    let status_width = display_width(status.as_str());
    let top_fill = "─".repeat(width.saturating_sub(status_width));
    let mut lines: Vec<Line> = Vec::with_capacity(window.len() + 2);
    lines.push(Line::from(vec![Span::styled(
        format!("{status}{top_fill}"),
        border_style,
    )]));

    let content_width = width.saturating_sub(1); // 1-space left inset
    if input.is_empty() {
        // Placeholder: a cursor-width space plus the dim placeholder text.
        // Running it names the mid-turn gestures, not the idle ones.
        let placeholder = if running {
            RUNNING_PLACEHOLDER.to_string()
        } else {
            input.placeholder_text().to_string()
        };
        let pad = content_width.saturating_sub(1 + display_width(&placeholder));
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(placeholder, Style::default().fg(Color::DarkGray)),
            Span::raw(" ".repeat(pad)),
        ]));
    } else {
        for row in &window {
            let row_width = display_width(row);
            let pad = content_width.saturating_sub(row_width);
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::raw(row.clone()),
                Span::raw(" ".repeat(pad)),
            ]));
        }
    }

    lines.push(Line::from(vec![Span::styled(
        "─".repeat(width),
        border_style,
    )]));
    frame.render_widget(Paragraph::new(lines), area);

    // Place the terminal cursor at the input cursor's visual position.
    if let Some((row, col)) = cursor {
        let visual_row = row.saturating_sub(top);
        let prefix: String = rows[row].chars().take(col).collect();
        let x = area.x + 1 + display_width(prefix.as_str()) as u16;
        let y = area.y + 1 + visual_row as u16;
        if y < area.y + area.height && x < area.x + area.width {
            frame.set_cursor_position(Position { x, y });
        }
    }
}

/// Split a `/command` line into its name (leading slash kept) and optional
/// argument.
fn split_name_arg(line: &str) -> (&str, Option<&str>) {
    let mut parts = line.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("");
    let arg = parts.next().filter(|a| !a.trim().is_empty());
    (name, arg)
}

/// The styled rows an entry contributes to the transcript (block-aware,
/// already width-fitted; see ADR-0006 D2/D4).
#[allow(clippy::too_many_arguments)]
fn entry_rows(
    entry: &Entry,
    width: usize,
    tool_expanded: bool,
    version: &str,
) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    match entry {
        Entry::Header => header_rows(version),
        Entry::UserPrompt { text } => user_box_rows(text, width),
        Entry::Skill { name, content } => skill_box_rows(name, content, width, tool_expanded),
        Entry::Assistant { text } => render_markdown(text, width),
        Entry::Thinking { text } => render_markdown(text, width)
            .into_iter()
            .map(|line| italicize(line, Token::ThinkingText.color()))
            .collect(),
        Entry::Tool {
            name,
            args,
            output,
            status,
            ..
        } => tool_rows(name, args, output, *status, width, tool_expanded),
        Entry::Notice(text) => text
            .lines()
            .map(|l| Line::styled(l.to_string(), fg(Token::Dim)))
            .collect(),
        // A queued entry: dim italic, prefixed with its queue, so it reads as
        // pending rather than as something the model already saw. A multi-line
        // entry keeps its lines indented under the same prefix.
        Entry::Pending { kind, text } => {
            let mut rows: Vec<Line<'static>> = Vec::new();
            let style = fg(Token::Dim).add_modifier(Modifier::ITALIC);
            for (i, line) in text.lines().enumerate() {
                let row = if i == 0 {
                    format!("queued {}: {line}", kind.noun())
                } else {
                    format!("  {line}")
                };
                rows.push(Line::styled(row, style));
            }
            if rows.is_empty() {
                rows.push(Line::styled(format!("queued {}: ", kind.noun()), style));
            }
            rows
        }
        Entry::Error(text) => text
            .lines()
            .map(|l| Line::styled(l.to_string(), fg(Token::Error)))
            .collect(),
    }
}

/// The startup header block: bold accent `slimcode` + dim ` v<version>` + one
/// compact hint line.
fn header_rows(version: &str) -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled("slimcode", fg(Token::Accent).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" v{version}"),
                fg(Token::Dim).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::styled(HEADER_HINTS, fg(Token::Dim)),
    ]
}

/// A boxed user prompt: `userMessageBg`-filled full-width rows with the
/// markdown text padded one column each side (pi Box paddingX=1).
fn user_box_rows(text: &str, width: usize) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(2).max(1);
    let md = render_markdown(text, inner);
    let bg = BgToken::UserMessageBg.color();
    let bg_style = Style::default().bg(bg);
    let mut rows = vec![Line::styled(" ".repeat(width), bg_style)];
    for line in md {
        let mut spans: Vec<Span> = line
            .spans
            .into_iter()
            .map(|s| Span::styled(s.content.clone(), s.style.bg(bg)))
            .collect();
        let content_w: usize = spans.iter().map(|s| display_width(&s.content)).sum();
        let pad = inner.saturating_sub(content_w);
        spans.insert(0, Span::styled(" ", bg_style));
        spans.push(Span::styled(" ".repeat(pad + 1), bg_style));
        rows.push(Line::from(spans));
    }
    rows.push(Line::styled(" ".repeat(width), bg_style));
    rows
}

/// A skill active block (pi `SkillInvocationMessageComponent`): a
/// `customMessageBg`-filled box whose collapsed form is a single
/// `[skill] <name> (Ctrl+O to expand)` line — the skill content is hidden,
/// matching pi. `expanded` (the global Ctrl+O flag, pi's
/// `toolOutputExpanded`) reveals the `[skill]` label, the skill name and the
/// content as markdown.
fn skill_box_rows(name: &str, content: &str, width: usize, expanded: bool) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(2).max(1);
    let bg = BgToken::CustomMessageBg.color();
    let bg_style = Style::default().bg(bg);
    let mut rows = vec![Line::styled(" ".repeat(width), bg_style)];
    let label = Span::styled(
        "[skill]",
        bg_style
            .fg(Token::CustomMessageLabel.color())
            .add_modifier(Modifier::BOLD),
    );
    if expanded {
        // Expanded: the `[skill]` label, then the name and content as
        // markdown (pi renders `**<name>**` + content).
        rows.push(pad_line_to_width(
            vec![Span::styled(" ", bg_style), label],
            width,
            bg_style,
        ));
        let md = render_markdown(&format!("**{name}**\n\n{content}"), inner);
        for line in md {
            let mut spans: Vec<Span> = line
                .spans
                .into_iter()
                .map(|s| Span::styled(s.content.clone(), s.style.bg(bg)))
                .collect();
            let content_w: usize = spans.iter().map(|s| display_width(&s.content)).sum();
            let pad = inner.saturating_sub(content_w);
            spans.insert(0, Span::styled(" ", bg_style));
            spans.push(Span::styled(" ".repeat(pad + 1), bg_style));
            rows.push(Line::from(spans));
        }
    } else {
        // Collapsed: one line, no content (pi's default).
        let text_style = bg_style.fg(Token::CustomMessageText.color());
        let hint_style = bg_style.fg(Token::Muted.color());
        rows.push(pad_line_to_width(
            vec![
                Span::styled(" ", bg_style),
                label,
                Span::styled(format!(" {name}"), text_style),
                Span::styled(" (", hint_style),
                Span::styled("Ctrl+O", bg_style.fg(Token::Dim.color())),
                Span::styled(" to expand)", hint_style),
            ],
            width,
            bg_style,
        ));
    }
    rows.push(Line::styled(" ".repeat(width), bg_style));
    rows
}

///
/// Every non-spacer row is padded to the pane width so the state background
/// reads as one solid full-width band (ticket 05; pi Box paints the whole
/// padded rect). Spacer rows stay `" ".repeat(width)`. Unknown tools (no
/// compact shape) keep pi's fallback header: bold bare name + pretty JSON
/// args.
fn tool_rows(
    name: &str,
    args: &str,
    output: &str,
    status: ToolStatus,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let bg = match status {
        ToolStatus::Pending => BgToken::ToolPendingBg.color(),
        ToolStatus::Success => BgToken::ToolSuccessBg.color(),
        ToolStatus::Error => BgToken::ToolErrorBg.color(),
    };
    let bg_style = Style::default().bg(bg);
    let inner = width.saturating_sub(2).max(1);
    let mut rows: Vec<Line<'static>> = Vec::new();
    rows.push(Line::styled(" ".repeat(width), bg_style));

    match tool_call_title(name, args) {
        // Built-in tool with a compact call-title shape: wrapped title rows
        // (no separate JSON args section).
        Some(parts) => {
            for spans in wrap_call_title(&parts, bg_style, inner) {
                let mut row = vec![Span::styled(" ", bg_style)];
                row.extend(spans);
                rows.push(pad_line_to_width(row, width, bg_style));
            }
        }
        // Unknown tool / unusable args → pi fallback: bold bare name, blank
        // line, pretty JSON args (unchanged layout).
        None => {
            let title = vec![
                Span::styled(" ", bg_style),
                Span::styled(
                    name.to_string(),
                    bg_style
                        .fg(Token::ToolTitle.color())
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            rows.push(pad_line_to_width(title, width, bg_style));
            let pretty = pretty_args(args);
            if !pretty.is_empty() {
                rows.push(Line::styled(" ".repeat(width), bg_style));
                for line in pretty {
                    let style = bg_style.fg(Token::Dim.color());
                    rows.push(pad_line_to_width(
                        vec![Span::styled(
                            format!(" {}", wrap_to_width_join(&line, inner)),
                            style,
                        )],
                        width,
                        bg_style,
                    ));
                }
            }
        }
    }

    // Output: gray (toolOutput), collapsed to the first N lines.
    let out_lines: Vec<String> = output
        .lines()
        .flat_map(|l| wrap_to_width(l, inner))
        .collect();
    let remaining = out_lines.len().saturating_sub(TOOL_PREVIEW_LINES);
    let visible_lines = if expanded || remaining == 0 {
        &out_lines[..]
    } else {
        &out_lines[..TOOL_PREVIEW_LINES]
    };
    for line in visible_lines {
        let style = bg_style.fg(Token::ToolOutput.color());
        rows.push(pad_line_to_width(
            vec![Span::styled(format!(" {line}"), style)],
            width,
            bg_style,
        ));
    }
    if remaining > 0 && !expanded {
        // pi tool-execution collapse hint: muted prefix + dim key hint +
        // muted suffix (the same text parts as keyHint renders).
        let hint_bg = bg_style.fg(Token::Muted.color());
        let hint = vec![
            Span::styled(format!(" ... ({} more lines,", remaining), hint_bg),
            Span::styled(" Ctrl+O", bg_style.fg(Token::Dim.color())),
            Span::styled(" to expand)", hint_bg),
        ];
        rows.push(pad_line_to_width(hint, width, bg_style));
    }
    rows.push(Line::styled(" ".repeat(width), bg_style));
    rows
}

/// Wrap a tool-call title's styled runs to `width` display cells on the block
/// background `bg`. Breaks at spaces when possible (words stay whole) and at
/// character boundaries otherwise, so no title text is dropped and wide CJK
/// characters count double (pi's Text component wraps the same way). Each
/// returned row is the styled title spans without the leading padding column.
fn wrap_call_title(parts: &[CallPart], bg: Style, width: usize) -> Vec<Vec<Span<'static>>> {
    let style_for = |part: &CallPart| {
        let mut style = bg.fg(part.fg.color());
        if part.bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        style
    };
    let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut row_widths = vec![0usize];
    for part in parts {
        let style = style_for(part);
        let mut rest = part.text.as_str();
        while !rest.is_empty() {
            let used = *row_widths.last().unwrap();
            if used > 0 && used >= width {
                rows.push(Vec::new());
                row_widths.push(0);
                continue;
            }
            let mut chunk = String::new();
            let mut chunk_w = 0usize;
            let mut consumed = 0usize;
            let mut word_break = false;
            for (i, c) in rest.char_indices() {
                let cw = c.width().unwrap_or(0);
                consumed = i + c.len_utf8();
                if !chunk.is_empty() && chunk_w + cw > width {
                    // Prefer a word boundary: cut at the last space so words
                    // stay whole; overlong words fall back to a character
                    // break (no text is dropped).
                    if let Some(pos) = chunk.rfind(' ') {
                        consumed = pos + 1;
                        chunk.truncate(pos);
                        chunk_w = display_width(&chunk);
                        word_break = true;
                    }
                    break;
                }
                chunk.push(c);
                chunk_w += cw;
            }
            if !chunk.is_empty() {
                let row = rows.last_mut().unwrap();
                if let Some(prev) = row.last_mut()
                    && prev.style == style
                {
                    prev.content.to_mut().push_str(&chunk);
                } else {
                    row.push(Span::styled(chunk, style));
                }
                *row_widths.last_mut().unwrap() += chunk_w;
            }
            rest = &rest[consumed..];
            if word_break {
                rows.push(Vec::new());
                row_widths.push(0);
            }
        }
    }
    rows
}

/// Pad styled spans to exactly `width` display cells, appending trailing
/// `bg`-styled spaces so a background box reads as one continuous band (pi's
/// Box paints the whole padded rect). Padding is measured with
/// [`display_width`] so double-width (CJK) content stays exact; content
/// already at or past `width` passes through untouched.
fn pad_line_to_width(spans: Vec<Span<'static>>, width: usize, bg: Style) -> Line<'static> {
    let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    let pad = width.saturating_sub(used);
    let mut spans = spans;
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), bg));
    }
    Line::from(spans)
}

/// A header line with `left` at the start and `right` at the end of `width`
/// columns; the right column is dropped first when the pane is too narrow for
/// both.
fn right_aligned_pair(left: &str, right: &str, width: usize) -> Line<'static> {
    let left_w = display_width(left);
    let right_w = display_width(right);
    if left_w + 1 + right_w > width {
        return Line::styled(
            crate::footer::truncate_width_ellipsis(left, width),
            fg(Token::Text),
        );
    }
    Line::from(vec![
        Span::styled(left.to_string(), fg(Token::Text)),
        Span::styled(" ".repeat(width - left_w - right_w), Style::default()),
        Span::styled(right.to_string(), fg(Token::Dim)),
    ])
}

/// One picker row: the `› `/`  ` cursor column, the `* `/`  ` current-session
/// marker column, the title, and the right-aligned meta. The title is
/// truncated with `…` when the row is too narrow, and the meta is dropped
/// before it so the title survives. A selected row is `selectedBg`-filled
/// across the pane and bold; the current session's title is `accent`.
fn picker_row(row: &SessionRow, selected: bool, current: bool, width: usize) -> Line<'static> {
    let base = if selected {
        bg(BgToken::SelectedBg)
    } else {
        Style::default()
    };
    let marker = base.fg(Token::Accent.color());
    let mut title_style = base.fg(if current {
        Token::Accent.color()
    } else {
        Token::Text.color()
    });
    if selected {
        title_style = title_style.add_modifier(Modifier::BOLD);
    }
    let mut spans = vec![
        Span::styled(if selected { "› " } else { "  " }, marker),
        Span::styled(if current { "* " } else { "  " }, marker),
    ];
    let available = width.saturating_sub(4);
    if available == 0 {
        return pad_line_to_width(spans, width, base);
    }
    let meta_w = display_width(&row.meta);
    let gap = 2;
    let title_room = if !row.meta.is_empty() && available > meta_w + gap {
        available - meta_w - gap
    } else {
        available
    };
    let keep_meta = !row.meta.is_empty() && title_room < available;
    let title = crate::footer::truncate_width_ellipsis(&row.title, title_room);
    let title_w = display_width(&title);
    spans.push(Span::styled(title, title_style));
    if keep_meta {
        spans.push(Span::styled(
            " ".repeat(available.saturating_sub(title_w + meta_w)),
            base,
        ));
        spans.push(Span::styled(row.meta.clone(), base.fg(Token::Dim.color())));
    }
    pad_line_to_width(spans, width, base)
}

/// Pretty-print a tool arguments JSON string with two-space indentation;
/// falls back to the raw string when it is not valid JSON (or is empty).
fn pretty_args(raw: &str) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string_pretty(&value)
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_else(|_| vec![raw.to_string()]),
        Err(_) => vec![raw.to_string()],
    }
}

/// Wrap one already-single-line string via `wrap_to_width`, re-joining to a
/// single string (used by the tool block's `  `-prefixed rows).
fn wrap_to_width_join(line: &str, width: usize) -> String {
    wrap_to_width(line, width).join(" ")
}

/// Restyle a markdown line to italic gray (thinking text).
fn italicize(line: Line<'static>, color: Color) -> Line<'static> {
    Line::from(
        line.spans
            .into_iter()
            .map(|s| Span::styled(s.content, s.style.fg(color).add_modifier(Modifier::ITALIC)))
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use crossterm::event::MouseButton;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    // --- helpers -----------------------------------------------------------

    /// The CLI's `/`-candidate provider, faked for these tests (ADR-0014 D3):
    /// the real one lives in the CLI, so the popup tests only need a stable
    /// pool whose ranking they control.
    struct FakeCompletions {
        pool: Vec<CompletionItem>,
    }

    impl FakeCompletions {
        fn new() -> Self {
            Self {
                // Every spelling the real registry advertises (with its
                // description), so the popup mechanics are exercised against a
                // realistic pool.
                pool: [
                    ("/help", "list commands"),
                    ("/new", "start a new session"),
                    ("/session", "browse this project's sessions"),
                    ("/usage", "show token usage"),
                    ("/history", "list input history"),
                    ("/skills", "list installed skills"),
                    ("/install-skill", "install a skill (user or project scope)"),
                    ("/!!", "rerun the most recent prompt"),
                    ("/!", "rerun history entry N (1 = newest)"),
                    ("/exit", "quit the TUI"),
                    ("/quit", "quit the TUI"),
                ]
                .iter()
                .map(|(value, description)| CompletionItem {
                    value: value.to_string(),
                    description: description.to_string(),
                })
                .collect(),
            }
        }
    }

    impl CompletionProvider for FakeCompletions {
        /// Prefix matches in pool order, then any remaining match — enough to
        /// exercise selection, paging and stickiness deterministically.
        fn complete(&self, input: &str) -> Vec<CompletionItem> {
            let trimmed = input.trim();
            let Some(query) = trimmed.strip_prefix('/') else {
                return Vec::new();
            };
            if query.contains(char::is_whitespace) {
                return Vec::new();
            }
            if query.is_empty() {
                return self.pool.clone();
            }
            let bare = query.strip_prefix("skill:").unwrap_or(query);
            let (prefix, rest): (Vec<_>, Vec<_>) = self
                .pool
                .iter()
                .filter_map(|item| {
                    let name = item.value.trim_start_matches('/');
                    let name = name.strip_prefix("skill:").unwrap_or(name);
                    name.contains(bare)
                        .then(|| (item.clone(), name.starts_with(bare)))
                })
                .partition(|(_, is_prefix)| *is_prefix);
            prefix
                .into_iter()
                .chain(rest)
                .map(|(item, _)| item)
                .collect()
        }
    }

    /// Render the app at `w`x`h` and return the resulting frame buffer.
    fn render_buffer(app: &mut App, w: u16, h: u16) -> Buffer {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        let completed = terminal
            .draw(|frame| app.draw(frame, frame.area()))
            .unwrap();
        completed.buffer.clone()
    }

    /// The rendered text of one buffer row.
    fn line_at(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer.cell((x, y)).unwrap().symbol().to_string())
            .collect()
    }

    /// The style of one buffer cell.
    fn cell_style(buffer: &Buffer, x: u16, y: u16) -> Style {
        buffer.cell((x, y)).unwrap().style()
    }

    /// Whether the whole row is filled with `bg` (`None` = some cell differs).
    fn row_bg_equals(buffer: &Buffer, y: u16, bg: Color) -> bool {
        cell_at_row(buffer, y).iter().all(|s| s.bg == Some(bg))
    }

    /// The styles of every cell in one row, skipping trailing fully-reset
    /// cells (the buffer's default blank tail).
    fn cell_at_row(buffer: &Buffer, y: u16) -> Vec<Style> {
        (0..buffer.area.width)
            .map(|x| cell_style(buffer, x, y))
            .collect()
    }

    /// Whether the row has `bg` at column `x` (used for scrollbar thumb
    /// cells, which sit in the rightmost column).
    fn cell_bg_at(buffer: &Buffer, x: u16, y: u16) -> Option<Color> {
        buffer.cell((x, y)).and_then(|c| c.style().bg)
    }

    /// The y of the first row containing `needle`.
    fn row_containing(buffer: &Buffer, needle: &str) -> Option<u16> {
        (0..buffer.area.height).find(|&y| line_at(buffer, y).contains(needle))
    }

    /// Whether any row has a `selectedBg` thumb cell in the rightmost column.
    fn has_thumb(buffer: &Buffer) -> bool {
        let x = buffer.area.width.saturating_sub(1);
        (0..buffer.area.height)
            .any(|y| cell_bg_at(buffer, x, y) == Some(BgToken::SelectedBg.color()))
    }

    /// Whether any buffer row contains `needle`.
    fn buffer_contains(buffer: &Buffer, needle: &str) -> bool {
        (0..buffer.area.height).any(|y| line_at(buffer, y).contains(needle))
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl_key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    /// Type `text` into the input box one key at a time.
    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
    }

    /// A test app with the fake `/` pool injected and the header entry drawn.
    fn seeded_app() -> App {
        App::new(
            "~/proj",
            "sess-1",
            "model-x",
            "9.9.9",
            Box::new(FakeCompletions::new()),
            ContextUsage::new(0.0, 200_000),
        )
    }

    /// The rows a CLI `/session` scan sends: two titled sessions plus the
    /// seeded app's current session (`sess-1`, which has no title).
    fn picker_rows() -> Vec<SessionRow> {
        vec![
            SessionRow {
                id: "sess-3".into(),
                title: "Ship the session picker".into(),
                meta: "4 msgs  2026-02-14 15:40".into(),
            },
            SessionRow {
                id: "sess-2".into(),
                title: "Fix the parser crash".into(),
                meta: "12 msgs  2026-02-14 15:32".into(),
            },
            SessionRow {
                id: "sess-1".into(),
                title: "slimcode-1756-1234-0".into(),
                meta: "1 msg  2026-02-11 09:02".into(),
            },
        ]
    }

    fn open_picker(app: &mut App, rows: Vec<SessionRow>) {
        app.apply(RenderItem::SessionPicker { rows });
    }

    /// The `Effect::Command` a slash line reduces to.
    fn command(name: &str, arg: Option<&str>) -> Effect {
        Effect::Command {
            name: name.to_string(),
            arg: arg.map(str::to_string),
        }
    }

    /// The `Effect::SubmitPrompt` a recalled prompt replays with (never
    /// recorded again in input history).
    fn replay(text: &str) -> Effect {
        Effect::SubmitPrompt(Prompt {
            text: text.to_string(),
            record: false,
        })
    }

    /// The `Effect::SubmitPrompt` a typed prompt reduces to.
    fn prompt(text: &str) -> Effect {
        Effect::SubmitPrompt(Prompt {
            text: text.to_string(),
            record: true,
        })
    }

    /// Render the transcript pane rows (content only, border excluded) of a
    /// seeded app at a fixed size, returning the visible content rows.
    fn transcript_window(app: &mut App, h: u16) -> Vec<String> {
        let buffer = render_buffer(app, 60, h);
        // The transcript pane is the top region: total height minus the input
        // box and footer. The pane is borderless now (pi-style full-bleed),
        // so rows map 1:1 from the top. The status indicator row exists only
        // while running (0 height when idle in these test apps).
        let pane_h = h - INPUT_HEIGHT - FOOTER_HEIGHT;
        (0..pane_h).map(|y| line_at(&buffer, y)).collect()
    }

    // --- tests -------------------------------------------------------------

    #[test]
    fn transcript_separates_every_block_with_one_blank_row() {
        let mut app = seeded_app();
        app.apply(RenderItem::UserPrompt("prompt".to_string()));
        app.apply(RenderItem::Text("answer\n".to_string()));
        app.apply(RenderItem::Reasoning("think\n".to_string()));
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"a.txt"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "ok".to_string(),
        });
        app.apply(RenderItem::Notice("notice".to_string()));
        app.apply(RenderItem::Error("error".to_string()));

        let width = 60;
        let rows = app.all_rows(width);
        // Header flush at the top, then exactly one plain blank row before
        // every block after it. Rebuilding the expected rows entry by entry
        // pins the rule: a spacer before a user prompt or a tool block alone
        // (the old condition) no longer matches.
        let mut expected = entry_rows(&Entry::Header, width, false, "9.9.9");
        for entry in &app.transcript[1..] {
            expected.push(Line::default());
            expected.extend(entry_rows(entry, width, false, "9.9.9"));
        }
        assert_eq!(rows, expected);
        // Nothing precedes the header and no blank row trails the last block.
        assert!(!rows[0].spans.is_empty());
        assert!(!rows.last().unwrap().spans.is_empty());
    }

    #[test]
    fn single_entry_transcript_has_no_separator_rows() {
        let app = seeded_app();
        let width = 60;
        assert_eq!(
            app.all_rows(width),
            entry_rows(&Entry::Header, width, false, "9.9.9")
        );
        assert!(!app.all_rows(width).iter().any(|r| r.spans.is_empty()));
    }

    #[test]
    fn boxed_block_keeps_its_padding_row_plus_the_blank_row_above() {
        let mut app = seeded_app();
        app.apply(RenderItem::UserPrompt("prompt".to_string()));
        app.apply(RenderItem::Text("answer\n".to_string()));

        let buffer = render_buffer(&mut app, 60, 16);
        let y = row_containing(&buffer, "answer").unwrap() as usize;
        // Directly above the answer: a plain spacer row with no block bg.
        assert_ne!(
            cell_bg_at(&buffer, 0, (y - 1) as u16),
            Some(BgToken::UserMessageBg.color())
        );
        // Above the spacer: the user box's own padding row (userMessageBg).
        assert_eq!(
            cell_bg_at(&buffer, 0, (y - 2) as u16),
            Some(BgToken::UserMessageBg.color())
        );
    }

    #[test]
    fn transcript_accumulates_streamed_text() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("hello ".to_string()));
        app.apply(RenderItem::Text("world\n".to_string()));

        let buffer = render_buffer(&mut app, 40, 12);
        // Consecutive streamed text fragments merge onto one transcript line.
        assert!(buffer_contains(&buffer, "hello world"));
        // A single streamed item spanning multiple lines renders fully.
        let mut app = seeded_app();
        app.apply(RenderItem::Text("one\ntwo\n".to_string()));
        let buffer = render_buffer(&mut app, 40, 12);
        assert!(buffer_contains(&buffer, "one"));
        assert!(buffer_contains(&buffer, "two"));
    }

    #[test]
    fn transcript_accumulates_streamed_reasoning() {
        let mut app = seeded_app();
        app.apply(RenderItem::Reasoning("The ".to_string()));
        app.apply(RenderItem::Reasoning("user said".to_string()));

        let buffer = render_buffer(&mut app, 60, 12);
        // Consecutive reasoning deltas merge into one italic thinking block
        // (no `> ` glyph prefix any more).
        assert!(buffer_contains(&buffer, "The user said"));
    }

    #[test]
    fn long_line_wraps_instead_of_truncating() {
        let mut app = seeded_app();
        // A line far wider than the 40-wide pane (content width 38).
        let long = format!("{}END", "x".repeat(60));
        app.apply(RenderItem::Text(long));
        let buffer = render_buffer(&mut app, 40, 12);
        // The tail must be visible: wrapped, not truncated.
        assert!(buffer_contains(&buffer, "END"));
    }

    #[test]
    fn wide_chars_wrap_by_display_width() {
        let mut app = seeded_app();
        // 31 CJK chars = 62 display columns, wider than the 38-column content
        // area: the trailing char must survive via width-aware wrapping.
        let long = format!("{}尾", "好".repeat(30));
        app.apply(RenderItem::Text(long));
        let buffer = render_buffer(&mut app, 40, 12);
        assert!(buffer_contains(&buffer, "尾"));
    }

    #[test]
    fn tool_start_pairs_with_result_into_one_block() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path": "a.txt"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "ok".to_string(),
        });

        let buffer = render_buffer(&mut app, 60, 14);
        // Compact per-tool title + gray output, all inside one state-colored
        // block; the old `▶`/`✔` glyph lines are gone.
        assert!(buffer_contains(&buffer, "read a.txt"));
        assert!(buffer_contains(&buffer, "ok"));
        assert!(!buffer_contains(&buffer, "▶"));
        assert!(!buffer_contains(&buffer, "✔"));
    }

    #[test]
    fn parallel_same_name_tools_pair_by_call_id() {
        // Two parallel calls to the same built-in tool, then results arriving
        // in completion order (call_1 first). Pairing by "last pending block
        // with the same name" would swap the two outputs; pairing by call id
        // must keep each result with its own call.
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_1".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"a.txt"}"#.to_string(),
        });
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_2".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"b.txt"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_1".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "alpha".to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_2".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "beta".to_string(),
        });

        let rows = transcript_window(&mut app, 20);
        let pos = |needle: &str| {
            rows.iter()
                .position(|r| r.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle:?} in {rows:#?}"))
        };
        // Block order: a.txt then its output, then b.txt then its output.
        assert!(pos("a.txt") < pos("alpha"), "rows: {rows:#?}");
        assert!(pos("alpha") < pos("b.txt"), "rows: {rows:#?}");
        assert!(pos("b.txt") < pos("beta"), "rows: {rows:#?}");
    }

    #[test]
    fn failed_tool_result_sets_error_block() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_write".to_string(),
            name: "write".to_string(),
            arguments: "x".to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_write".to_string(),
            name: "write".to_string(),
            ok: false,
            result: "denied".to_string(),
        });

        // The failed result lands in the same block (no separate `✖` line).
        let buffer = render_buffer(&mut app, 60, 14);
        assert!(buffer_contains(&buffer, "denied"));
        assert!(!buffer_contains(&buffer, "✖"));
        assert!(!buffer_contains(&buffer, "⚠ stopped"));
    }

    #[test]
    fn transcript_has_no_turn_marker_or_done_line() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("answer\n".to_string()));

        let buffer = render_buffer(&mut app, 60, 14);
        assert!(buffer_contains(&buffer, "answer"));
        assert!(!buffer_contains(&buffer, "── turn"));
        assert!(!buffer_contains(&buffer, "✓ done"));
    }

    #[test]
    fn cancelled_turn_renders_no_marker() {
        // Esc ends the turn silently: the partial transcript is the feedback
        // (ticket 07), and no stop item reaches the app at all (ADR-0014 D1).
        let mut app = seeded_app();
        app.apply(RenderItem::Text("partial answer\n".to_string()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "partial answer"));
        assert!(!buffer_contains(&buffer, "⚠"));
        assert!(!buffer_contains(&buffer, "cancelled"));
        assert!(!buffer_contains(&buffer, "stopped"));
    }

    #[test]
    fn enter_submits_current_input_and_clears_box() {
        let mut app = seeded_app();
        type_text(&mut app, "explain tests");
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(prompt("explain tests")));
        assert!(app.input_text().is_empty());
        // The prompt is echoed into the transcript as a boxed user block
        // (no `> ` notice line).
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "explain tests"));
        assert!(!buffer_contains(&buffer, "> explain tests"));
    }

    #[test]
    fn shift_enter_inserts_multiline_input() {
        let mut app = seeded_app();
        type_text(&mut app, "first");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        type_text(&mut app, "second");
        assert_eq!(app.input_text(), "first\nsecond");

        // Enter now submits the whole multi-line buffer as a single prompt.
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(prompt("first\nsecond")));
        assert!(app.input_text().is_empty());
    }

    #[test]
    fn ctrl_c_and_ctrl_d_quit() {
        let mut app = seeded_app();
        assert_eq!(app.handle_key(ctrl_key('c')), Some(Effect::Quit));
        assert_eq!(app.handle_key(ctrl_key('d')), Some(Effect::Quit));
    }

    #[test]
    fn empty_enter_does_nothing() {
        let mut app = seeded_app();
        assert_eq!(app.handle_key(key(KeyCode::Enter)), None);
        assert!(app.input_text().is_empty());
    }

    #[test]
    fn auto_scroll_follows_and_yields_to_page_keys() {
        let mut app = seeded_app();
        // Seed 12 single-line items so the transcript is taller than the pane.
        for i in 0..12 {
            app.apply(RenderItem::Text(format!("line {i}\n")));
        }

        // Pane shows only the last couple of rows: follow is on.
        let window = transcript_window(&mut app, 8);
        let last = window.last().unwrap().to_string();
        assert!(last.contains("line 11"), "expected newest, got {last:?}");

        // PageUp stops following and scrolls up (window shifts to older lines).
        app.handle_key(key(KeyCode::PageUp));
        let window = transcript_window(&mut app, 8);
        let last = window.last().unwrap().to_string();
        assert!(
            !last.contains("line 11"),
            "expected scrolled up, got {last:?}"
        );

        // PageDown returns to the bottom and re-follows.
        app.handle_key(key(KeyCode::PageDown));
        let window = transcript_window(&mut app, 8);
        let last = window.last().unwrap().to_string();
        assert!(last.contains("line 11"), "expected bottom, got {last:?}");

        // A new streamed item re-follows to the newest line.
        app.apply(RenderItem::Text("line 12\n".to_string()));
        let window = transcript_window(&mut app, 8);
        let last = window.last().unwrap().to_string();
        assert!(last.contains("line 12"), "expected newest, got {last:?}");
    }

    // --- mouse wheel (tickets 01-03) ---------------------------------------

    /// A mouse event at a pointer position (the wheel itself ignores it).
    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// A transcript taller than any test pane: one single-row notice per line,
    /// so the row math stays exact (streamed text would merge into one entry).
    fn tall_app(lines: usize) -> App {
        let mut app = seeded_app();
        for i in 0..lines {
            app.apply(RenderItem::Notice(format!("notice {i}")));
        }
        app
    }

    #[test]
    fn wheel_scrolls_three_lines_and_never_recalls_history() {
        let mut app = tall_app(20);
        app.set_history(vec![
            "older prompt".to_string(),
            "newest prompt".to_string(),
        ]);
        let before = transcript_window(&mut app, 12);

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 1, 1));

        // One notch moves three rows, stops following, and touches nothing
        // else: no input text, no recall (the bug being fixed).
        assert_eq!(app.scroll, WHEEL_LINES);
        assert!(!app.follow);
        assert!(app.input_text().is_empty());
        assert_eq!(app.recall, None);
        // The visible window moved up by exactly those three rows.
        let after = transcript_window(&mut app, 12);
        for i in WHEEL_LINES..after.len() {
            assert_eq!(
                after[i],
                before[i - WHEEL_LINES],
                "row {i} should carry the row {WHEEL_LINES} lines above it"
            );
        }

        // Scrolling back down re-follows the bottom without recalling either.
        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 1, 1));
        assert_eq!(app.scroll, 0);
        assert!(app.follow);
        assert!(app.input_text().is_empty());
        assert_eq!(app.recall, None);

        // The keyboard ↑ semantics are untouched: it still recalls the newest
        // prompt at the empty input (regression nail against over-reach).
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.input_text(), "newest prompt");
        assert_eq!(app.recall, Some(Recall { index: 1 }));
    }

    #[test]
    fn wheel_stops_at_the_top_with_a_full_pane() {
        let mut app = tall_app(20);
        let pane_h = (12 - INPUT_HEIGHT - FOOTER_HEIGHT) as usize;
        render_buffer(&mut app, 60, 12);

        // Far more notches than the transcript has rows.
        for _ in 0..40 {
            app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        }

        // Stopped where the first content row sits on the pane's first row, so
        // the pane is still full of transcript and no blank space was scrolled
        // into view.
        assert_eq!(app.scroll, app.total_lines() - pane_h);
        let window = transcript_window(&mut app, 12);
        assert!(
            window[0].contains("slimcode v"),
            "the transcript top must be at the pane top: {window:?}"
        );
        assert!(window[1].contains("/help for commands"), "{window:?}");

        // Further notches change nothing: the view is pinned at the top.
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        assert_eq!(transcript_window(&mut app, 12), window);
    }

    #[test]
    fn page_keys_share_the_full_pane_bound() {
        // PgUp/PgDn keep their paging semantics; only their extreme bound is
        // the same "fill the pane" one the wheel uses, so neither gesture can
        // scroll a short transcript off the screen or overshoot the top.
        let mut app = seeded_app();
        app.apply(RenderItem::Notice("only notice".to_string()));
        let before = render_buffer(&mut app, 60, 12);
        app.handle_key(key(KeyCode::PageUp));
        assert_eq!(app.scroll, 0);
        assert!(
            app.follow,
            "a page key must not leave follow mode when nothing scrolled"
        );
        assert_eq!(before, render_buffer(&mut app, 60, 12));

        let mut app = tall_app(20);
        let pane_h = (12 - INPUT_HEIGHT - FOOTER_HEIGHT) as usize;
        render_buffer(&mut app, 60, 12);
        for _ in 0..5 {
            app.handle_key(key(KeyCode::PageUp));
        }
        assert_eq!(app.scroll, app.total_lines() - pane_h);
        let window = transcript_window(&mut app, 12);
        assert!(window[0].contains("slimcode v"), "{window:?}");
    }

    #[test]
    fn wheel_is_a_no_op_when_the_transcript_fits_the_pane() {
        let mut app = seeded_app();
        app.apply(RenderItem::Notice("only notice".to_string()));
        app.set_history(vec!["a prompt".to_string()]);
        // Draw once, so the app knows the pane it would scroll in.
        let before = render_buffer(&mut app, 60, 12);

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 0, 0));

        assert_eq!(app.scroll, 0, "the scroll position must not change");
        assert!(app.follow, "the view must stay at the bottom");
        assert!(!has_thumb(&render_buffer(&mut app, 60, 12)));
        assert_eq!(
            before,
            render_buffer(&mut app, 60, 12),
            "a short transcript must render the same frame"
        );
    }

    #[test]
    fn wheel_scrolls_the_transcript_while_the_completion_popup_is_open() {
        let mut app = tall_app(20);
        type_text(&mut app, "/us");
        render_buffer(&mut app, 60, 16);
        let popup = app.completion.clone().expect("popup should be open");

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));

        // Deliberately *not* PgUp/PgDn's popup-first branch: the wheel always
        // scrolls the transcript, and the highlighted candidate stays put.
        assert_eq!(app.scroll, WHEEL_LINES);
        assert_eq!(app.completion, Some(popup), "the selection must not move");
    }

    #[test]
    fn wheel_output_does_not_depend_on_the_pointer_position() {
        // A transcript row, an input-box row and a footer row of a 60x12
        // frame: every position must yield the same view (coordinates are
        // ignored, the wheel is never routed by region).
        let positions = [(30u16, 2u16), (30, 9), (30, 11)];
        let mut views = Vec::new();
        for (column, row) in positions {
            let mut app = tall_app(20);
            render_buffer(&mut app, 60, 12);
            app.handle_mouse(mouse(MouseEventKind::ScrollUp, column, row));
            views.push((app.scroll, transcript_window(&mut app, 12)));
        }
        assert_eq!(views[0].0, WHEEL_LINES);
        assert_eq!(views[0], views[1], "input-box pointer must behave the same");
        assert_eq!(views[1], views[2], "footer pointer must behave the same");
    }

    #[test]
    fn non_wheel_mouse_events_change_no_state() {
        let mut app = tall_app(20);
        // A collapsed tool block, so a stray click cannot expand or fold it.
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_ls".to_string(),
            name: "ls".to_string(),
            arguments: "{\"path\":\".\"}".to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_ls".to_string(),
            name: "ls".to_string(),
            ok: true,
            result: (0..20)
                .map(|i| format!("out {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        });
        // An active recall, so mouse events cannot silently exit it either.
        app.set_history(vec!["recalled prompt".to_string()]);
        app.handle_key(key(KeyCode::Up));
        let before = render_buffer(&mut app, 60, 12);

        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            app.handle_mouse(mouse(kind, 3, 4));
        }

        assert_eq!(app.scroll, 0);
        assert!(app.follow);
        assert_eq!(app.recall, Some(Recall { index: 0 }));
        assert_eq!(app.input_text(), "recalled prompt");
        assert_eq!(app.completion, None);
        assert!(!app.tool_output_expanded);
        assert_eq!(before, render_buffer(&mut app, 60, 12));
    }

    #[test]
    fn wheel_scrolls_while_a_turn_runs() {
        let mut app = tall_app(20);
        app.set_running(true);
        render_buffer(&mut app, 60, 12);

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        assert_eq!(app.scroll, WHEEL_LINES);
        assert!(app.status.running, "the wheel must not touch the run");

        // The running keyboard semantics are unchanged, and they do not
        // scroll the view either.
        assert_eq!(
            app.handle_key_running(ctrl_key('c')),
            Some(Effect::QuitAfterTurn)
        );
        assert_eq!(app.scroll, WHEEL_LINES);
        assert_eq!(
            app.handle_key_running(key(KeyCode::Esc)),
            Some(Effect::CancelRunning)
        );
        assert_eq!(app.scroll, WHEEL_LINES);
        assert!(app.status.running);
    }

    #[test]
    fn a_parked_view_keeps_reading_while_output_streams() {
        let mut app = tall_app(20);
        app.set_running(true);
        render_buffer(&mut app, 60, 12);

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        let parked = transcript_window(&mut app, 12);

        // Four more rows arrive while the turn streams: the parked window must
        // still show the same rows (the wheel is useless mid-run otherwise).
        app.apply(RenderItem::Notice("streamed 1".to_string()));
        app.apply(RenderItem::Notice("streamed 2".to_string()));
        assert_eq!(transcript_window(&mut app, 12), parked);

        // The offset grew with the transcript, so scrolling back down still
        // reaches the newest row and re-follows.
        for _ in 0..5 {
            app.handle_mouse(mouse(MouseEventKind::ScrollDown, 0, 0));
        }
        assert_eq!(app.scroll, 0);
        assert!(app.follow);
        let window = transcript_window(&mut app, 12);
        assert!(
            window.iter().any(|row| row.contains("streamed 2")),
            "expected the newest row back in view: {window:?}"
        );
    }

    #[test]
    fn wheel_shows_the_scrollbar_which_then_fades() {
        let mut app = tall_app(20);
        assert!(!has_thumb(&render_buffer(&mut app, 60, 12)));

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        assert!(
            has_thumb(&render_buffer(&mut app, 60, 12)),
            "the wheel should show the thumb"
        );

        // Same ~1s auto fade as PgUp/PgDn.
        for _ in 0..SCROLLBAR_FADE_TICKS {
            app.tick();
        }
        assert!(!has_thumb(&render_buffer(&mut app, 60, 12)));
    }

    #[test]
    fn resize_re_renders_layout() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("resize me\n".to_string()));

        let small = render_buffer(&mut app, 60, 10);
        assert!(buffer_contains(&small, "resize me"));
        // The footer is reserved (ticket 03); no `ready` word any more.
        assert!(!buffer_contains(&small, "ready"));

        let wide = render_buffer(&mut app, 100, 16);
        assert!(buffer_contains(&wide, "resize me"));
        assert!(!buffer_contains(&wide, "ready"));
    }

    #[test]
    fn slash_new_clears_transcript() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("old content\n".to_string()));

        type_text(&mut app, "/new");
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(command("/new", None)));

        // The loop fulfils the effect by clearing the transcript.
        app.apply(RenderItem::SessionChanged {
            id: "sess-2".into(),
        });
        app.apply(RenderItem::Notice("new session: sess-2".into()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(!buffer_contains(&buffer, "old content"));
        assert!(buffer_contains(&buffer, "new session: sess-2"));
        assert_eq!(app.status.session_id, "sess-2");
    }

    #[test]
    fn picker_renders_header_rows_markers_and_hint() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("old content\n".to_string()));
        open_picker(&mut app, picker_rows());
        let buffer = render_buffer(&mut app, 60, 10);

        assert!(buffer_contains(&buffer, "Sessions (this project)"));
        assert!(buffer_contains(&buffer, "3 saved"));
        assert!(buffer_contains(&buffer, "Fix the parser crash"));
        assert!(buffer_contains(&buffer, "12 msgs  2026-02-14 15:32"));
        assert!(buffer_contains(&buffer, "Enter load"));
        // The picker replaces the whole frame: no transcript, no dock editor.
        assert!(!buffer_contains(&buffer, "old content"));
        assert!(!buffer_contains(&buffer, "slimcode v"));

        // The cursor sits on row 0; the current session is marked `*` on its
        // own row, and every title column lines up.
        let first = row_containing(&buffer, "Ship the session picker").unwrap();
        assert!(line_at(&buffer, first).starts_with("›   "), "{first}");
        let second = row_containing(&buffer, "Fix the parser crash").unwrap();
        assert!(line_at(&buffer, second).starts_with("    "), "{second}");
        let current = row_containing(&buffer, "slimcode-1756-1234-0").unwrap();
        assert!(line_at(&buffer, current).starts_with("  * "), "{current}");
    }

    #[test]
    fn picker_marks_the_selected_row_with_bg_and_the_current_title_with_accent() {
        let mut app = seeded_app();
        open_picker(&mut app, picker_rows());
        let buffer = render_buffer(&mut app, 60, 10);

        let selected = row_containing(&buffer, "Ship the session picker").unwrap();
        assert!(row_bg_equals(
            &buffer,
            selected,
            BgToken::SelectedBg.color()
        ));
        let title_x = 4;
        assert_eq!(
            cell_style(&buffer, title_x, selected).fg,
            Some(Token::Text.color())
        );
        assert!(
            cell_style(&buffer, title_x, selected)
                .add_modifier
                .contains(Modifier::BOLD)
        );

        let current = row_containing(&buffer, "slimcode-1756-1234-0").unwrap();
        assert!(!row_bg_equals(
            &buffer,
            current,
            BgToken::SelectedBg.color()
        ));
        assert_eq!(
            cell_style(&buffer, title_x, current).fg,
            Some(Token::Accent.color())
        );
    }

    #[test]
    fn picker_arrows_and_pages_clamp_at_both_ends() {
        let mut app = seeded_app();
        open_picker(&mut app, picker_rows());
        let selected = |app: &App| app.picker.as_ref().unwrap().selected;
        assert_eq!(selected(&app), 0);

        // Up at the top clamps.
        assert_eq!(app.handle_key(key(KeyCode::Up)), None);
        assert_eq!(selected(&app), 0);

        assert_eq!(app.handle_key(key(KeyCode::Down)), None);
        assert_eq!(selected(&app), 1);
        // PageDown jumps a page and clamps at the end.
        assert_eq!(app.handle_key(key(KeyCode::PageDown)), None);
        assert_eq!(selected(&app), 2);
        assert_eq!(app.handle_key(key(KeyCode::PageDown)), None);
        assert_eq!(selected(&app), 2);
        // PageUp clamps at the top.
        assert_eq!(app.handle_key(key(KeyCode::PageUp)), None);
        assert_eq!(selected(&app), 0);
        assert_eq!(app.handle_key(key(KeyCode::PageUp)), None);
        assert_eq!(selected(&app), 0);
    }

    #[test]
    fn picker_enter_loads_the_selected_row_and_closes() {
        let mut app = seeded_app();
        open_picker(&mut app, picker_rows());
        app.handle_key(key(KeyCode::Down));
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(Effect::LoadSession {
                id: "sess-2".into()
            })
        );
        assert!(app.picker.is_none());
    }

    #[test]
    fn picker_esc_closes_without_an_effect() {
        let mut app = seeded_app();
        open_picker(&mut app, picker_rows());
        assert_eq!(app.handle_key(key(KeyCode::Esc)), None);
        assert!(app.picker.is_none());
        // The chat view is back, unchanged.
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "slimcode v"));
        assert!(!buffer_contains(&buffer, "Sessions (this project)"));
    }

    #[test]
    fn picker_empty_state_reports_no_sessions() {
        let mut app = seeded_app();
        open_picker(&mut app, Vec::new());
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(buffer_contains(&buffer, "Sessions (this project)"));
        assert!(buffer_contains(&buffer, "0 saved"));
        assert!(buffer_contains(
            &buffer,
            "no saved sessions in this project"
        ));
        assert!(buffer_contains(&buffer, "Esc close"));
        assert!(!buffer_contains(&buffer, "Enter load"));
        // Enter has nothing to load and leaves the view open.
        assert_eq!(app.handle_key(key(KeyCode::Enter)), None);
        assert!(app.picker.is_some());
    }

    #[test]
    fn picker_overflow_shows_the_index_and_follows_the_selection() {
        let mut app = seeded_app();
        let rows = (0..12)
            .map(|i| SessionRow {
                id: format!("sess-{i}"),
                title: format!("session {i}"),
                meta: format!("{i} msgs  2026-02-14 15:32"),
            })
            .collect();
        open_picker(&mut app, rows);

        // A short pane: the last list row becomes the `(i/n)` indicator.
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(buffer_contains(&buffer, "(1/12)"));
        assert!(buffer_contains(&buffer, "session 0"));
        assert!(!buffer_contains(&buffer, "session 11"));

        // Walking to the end keeps the selection visible and updates `i`.
        for _ in 0..12 {
            app.handle_key(key(KeyCode::Down));
        }
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(buffer_contains(&buffer, "(12/12)"));
        assert!(buffer_contains(&buffer, "session 11"));
        assert!(!buffer_contains(&buffer, "session 0"));
    }

    #[test]
    fn picker_truncates_a_long_title_and_drops_the_meta_first() {
        let mut app = seeded_app();
        open_picker(
            &mut app,
            vec![SessionRow {
                id: "sess-x".into(),
                title: "a very long session title that will not fit".into(),
                meta: "3 msgs  2026-02-14 15:32".into(),
            }],
        );
        let buffer = render_buffer(&mut app, 40, 8);
        assert!(row_containing(&buffer, "…").is_some());
        assert!(buffer_contains(&buffer, "2026-02-14 15:32"));

        // Too narrow for both: the meta goes, the title stays.
        let buffer = render_buffer(&mut app, 20, 8);
        assert!(row_containing(&buffer, "…").is_some());
        assert!(!buffer_contains(&buffer, "3 msgs"));
    }

    #[test]
    fn picker_keys_never_reach_the_input_or_history_recall() {
        let mut app = seeded_app();
        app.set_history(vec!["first".into(), "second".into()]);
        open_picker(&mut app, picker_rows());
        for c in "hello".chars() {
            assert_eq!(app.handle_key(key(KeyCode::Char(c))), None);
        }
        // ↑ moves the picker, not the recall.
        assert_eq!(app.handle_key(key(KeyCode::Up)), None);
        assert!(app.input_text().is_empty());
        assert!(app.recall.is_none());
        assert!(app.completion.is_none());
        // The global quit keys still quit.
        assert_eq!(app.handle_key(ctrl_key('c')), Some(Effect::Quit));
        assert_eq!(app.handle_key(ctrl_key('d')), Some(Effect::Quit));
    }

    #[test]
    fn picker_wheel_moves_the_selection_and_not_the_transcript() {
        let mut app = seeded_app();
        for i in 0..40 {
            app.apply(RenderItem::Notice(format!("line {i}")));
        }
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 0, 0));
        let scrolled = app.scroll;
        assert!(scrolled > 0, "the transcript scrolled first");
        app.scrollbar_ticks = 5;
        open_picker(&mut app, picker_rows());

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 0, 0));
        assert_eq!(app.picker.as_ref().unwrap().selected, WHEEL_LINES.min(2));
        assert_eq!(app.scroll, scrolled, "the transcript must not move");
        assert!(!app.follow, "follow must not change");
        assert_eq!(app.scrollbar_ticks, 5, "the fade counter must not restart");
    }

    #[test]
    fn picker_load_clears_the_transcript_and_keeps_the_notice() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("old content\n".to_string()));
        open_picker(&mut app, picker_rows());

        app.handle_key(key(KeyCode::Down));
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(
            effect,
            Some(Effect::LoadSession {
                id: "sess-2".into()
            })
        );

        // The loop fulfils the effect; the notice must survive the clear.
        app.apply(RenderItem::SessionChanged {
            id: "sess-2".into(),
        });
        app.apply(RenderItem::Notice("loaded session: sess-2".into()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(!buffer_contains(&buffer, "old content"));
        assert!(buffer_contains(&buffer, "loaded session: sess-2"));
        assert_eq!(app.status.session_id, "sess-2");
    }

    #[test]
    fn session_changed_resets_header_usage_and_picker() {
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(10, 5, 8, 2),
            context: Some(ContextUsage::new(45.3, 200_000)),
        });
        app.apply(RenderItem::Text("old content".into()));
        open_picker(&mut app, picker_rows());

        app.apply(RenderItem::SessionChanged {
            id: "sess-9".into(),
        });
        assert!(app.picker.is_none());
        assert_eq!(app.status.session_id, "sess-9");
        assert_eq!(app.status.usage, FooterUsage::default());
        // The context segment belongs to the session that just left: hidden
        // until the CLI re-establishes it (ticket 05).
        assert_eq!(app.status.context, None);
        assert_eq!(app.transcript, vec![Entry::Header]);

        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "slimcode v9.9.9"));
        assert!(!buffer_contains(&buffer, "old content"));
        assert!(!buffer_contains(&buffer, "Sessions (this project)"));
        // No stale context segment after the switch.
        assert!(!buffer_contains(&buffer, "%/"));
    }

    #[test]
    fn failed_turn_appends_error_and_returns_to_input() {
        let mut app = seeded_app();
        // The user submits a prompt; the loop starts the turn and it fails.
        type_text(&mut app, "do the thing");
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(prompt("do the thing")));

        app.set_running(true);
        app.apply(RenderItem::Error(
            "provider exploded: model unreachable".into(),
        ));
        app.set_running(false);

        let buffer = render_buffer(&mut app, 80, 12);
        assert!(buffer_contains(
            &buffer,
            "provider exploded: model unreachable"
        ));
        // The input box is empty again and ready for the next prompt.
        assert!(app.input_text().is_empty());
        assert!(!app.status.running);
    }

    #[test]
    fn slash_exit_quits() {
        let mut app = seeded_app();
        type_text(&mut app, "/exit");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/exit", None))
        );
    }

    #[test]
    fn slash_session_usage_history_effects() {
        let mut app = seeded_app();
        type_text(&mut app, "/session");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/session", None))
        );
        type_text(&mut app, "/usage");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/usage", None))
        );
        type_text(&mut app, "/history");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/history", None))
        );
        type_text(&mut app, "/install-skill github:org/repo");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/install-skill", Some("github:org/repo")))
        );
    }

    #[test]
    fn numbered_and_rerun_replay_effects() {
        let mut app = seeded_app();
        type_text(&mut app, "/!!");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/!!", None))
        );
        type_text(&mut app, "/!3");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/!3", None))
        );
        // A malformed index is still just a command: the CLI reports it.
        type_text(&mut app, "/!x");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/!x", None))
        );
    }

    #[test]
    fn usage_item_fills_the_footer_stats() {
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(10, 5, 0, 0),
            context: Some(ContextUsage::new(0.0, 200_000)),
        });
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "↑10"), "{}", line_at(&buffer, 11));
        assert!(buffer_contains(&buffer, "↓5"), "{}", line_at(&buffer, 11));
    }

    #[test]
    fn usage_item_fills_the_cache_counters() {
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(10, 5, 7, 3),
            context: Some(ContextUsage::new(0.0, 200_000)),
        });
        let buffer = render_buffer(&mut app, 80, 12);
        assert!(buffer_contains(&buffer, "R7"), "{}", line_at(&buffer, 11));
        assert!(buffer_contains(&buffer, "W3"), "{}", line_at(&buffer, 11));
        assert!(
            buffer_contains(&buffer, "CH70%"),
            "{}",
            line_at(&buffer, 11)
        );
    }

    // --- history recall (ticket 05) ---------------------------------------

    #[test]
    fn up_at_empty_input_enters_recall_with_newest() {
        let mut app = seeded_app();
        app.set_history(vec!["older".to_string(), "newest".to_string()]);
        let effect = app.handle_key(key(KeyCode::Up));
        assert_eq!(effect, None);
        assert!(app.recall.is_some());
        // Recall starts at the newest entry (last in store order).
        assert_eq!(app.input_text(), "newest");
    }

    #[test]
    fn down_at_empty_input_also_enters_recall() {
        let mut app = seeded_app();
        app.set_history(vec!["only".to_string()]);
        app.handle_key(key(KeyCode::Down));
        assert!(app.recall.is_some());
        assert_eq!(app.input_text(), "only");
    }

    #[test]
    fn up_down_navigates_recall_newest_first() {
        let mut app = seeded_app();
        app.set_history(vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        app.handle_key(key(KeyCode::Up)); // newest
        assert_eq!(app.input_text(), "c");
        app.handle_key(key(KeyCode::Up)); // older
        assert_eq!(app.input_text(), "b");
        app.handle_key(key(KeyCode::Up)); // older
        assert_eq!(app.input_text(), "a");
        app.handle_key(key(KeyCode::Up)); // clamp at the oldest
        assert_eq!(app.input_text(), "a");
        app.handle_key(key(KeyCode::Down)); // newer
        assert_eq!(app.input_text(), "b");
        app.handle_key(key(KeyCode::Down)); // newer
        assert_eq!(app.input_text(), "c");
        // ↓ at the newest entry exits recall back to empty editing.
        app.handle_key(key(KeyCode::Down));
        assert!(app.recall.is_none());
        assert_eq!(app.input_text(), "");
    }

    #[test]
    fn typing_exits_recall_and_keeps_text() {
        let mut app = seeded_app();
        app.set_history(vec!["recalled".to_string()]);
        app.handle_key(key(KeyCode::Up));
        assert!(app.recall.is_some());
        assert_eq!(app.input_text(), "recalled");
        // Typing exits recall; the key is processed normally at the cursor.
        app.handle_key(key(KeyCode::Char('!')));
        assert!(app.recall.is_none());
        assert_eq!(app.input_text(), "recalled!");
    }

    #[test]
    fn vertical_keys_on_nonempty_input_do_not_enter_recall() {
        let mut app = seeded_app();
        app.set_history(vec!["stored".to_string()]);
        type_text(&mut app, "abc");
        app.handle_key(key(KeyCode::Up));
        assert!(app.recall.is_none());
        assert_eq!(app.input_text(), "abc");
    }

    #[test]
    fn enter_in_recall_replays_without_recording() {
        let mut app = seeded_app();
        app.set_history(vec!["older".to_string(), "recent".to_string()]);
        // A fresh prompt is recorded into the snapshot.
        type_text(&mut app, "brand new");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(prompt("brand new"))
        );
        assert_eq!(app.history, vec!["older", "recent", "brand new"]);
        // Recall the newest prompt and press Enter: it re-runs as a fresh
        // turn without being recorded again.
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.input_text(), "brand new");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(replay("brand new"))
        );
        assert_eq!(app.history, vec!["older", "recent", "brand new"]);
    }

    #[test]
    fn replay_commands_do_not_record_history() {
        let mut app = seeded_app();
        app.set_history(vec!["older".to_string(), "recent".to_string()]);
        type_text(&mut app, "/!!");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/!!", None))
        );
        type_text(&mut app, "/!2");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(command("/!2", None))
        );
        // The `/!!` / `/!N` replay path never records into the snapshot.
        assert_eq!(app.history, vec!["older", "recent"]);
    }

    #[test]
    fn ctrl_c_quits_from_recall() {
        let mut app = seeded_app();
        app.set_history(vec!["stored".to_string()]);
        app.handle_key(key(KeyCode::Up));
        assert!(app.recall.is_some());
        assert_eq!(app.handle_key(ctrl_key('c')), Some(Effect::Quit));
    }

    // --- `/` completion popup ---------------------------------------------

    #[test]
    fn typing_slash_opens_completion_with_all_candidates() {
        let mut app = seeded_app();
        type_text(&mut app, "/");
        let comp = app.completion.as_ref().expect("popup should open on /");
        assert_eq!(comp.items.len(), 11);
        assert_eq!(comp.selected, 0);
        assert!(comp.items.iter().any(|i| i.value == "/help"));
        assert!(comp.items.iter().any(|i| i.value == "/session"));
    }

    #[test]
    fn typing_filters_completion_to_matches() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        let comp = app.completion.as_ref().expect("popup open");
        let values: Vec<&str> = comp.items.iter().map(|i| i.value.as_str()).collect();
        assert_eq!(values, vec!["/usage"]);
        assert_eq!(comp.selected, 0);
    }

    #[test]
    fn non_slash_input_does_not_open_completion() {
        let mut app = seeded_app();
        type_text(&mut app, "hello");
        assert!(app.completion.is_none());
    }

    #[test]
    fn space_closes_completion_for_arguments() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        assert!(app.completion.is_some());
        // Typing a space (entering the argument part) closes the popup.
        type_text(&mut app, " ");
        assert!(app.completion.is_none());
    }

    #[test]
    fn tab_commits_selection_with_trailing_space() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        let effect = app.handle_key(key(KeyCode::Tab));
        assert_eq!(effect, None);
        assert!(app.completion.is_none());
        // The selected candidate is committed with a trailing space, ready for
        // an argument; it is NOT submitted.
        assert_eq!(app.input_text(), "/usage ");
    }

    #[test]
    fn tab_commits_alias_spelling() {
        let mut app = seeded_app();
        type_text(&mut app, "/qu");
        app.handle_key(key(KeyCode::Tab));
        // `/qu` completes the `/quit` alias of `/exit`; committing that
        // spelling still resolves to `/exit` on submit.
        assert_eq!(app.input_text(), "/quit ");
    }

    #[test]
    fn enter_commits_selection_and_executes() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        // The popup's best match for `/us` is `/usage`; Enter expands and runs
        // it (Q4: execute the selection, not the literal partial text).
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(command("/usage", None)));
        assert!(app.completion.is_none());
        assert!(app.input_text().is_empty());
    }

    #[test]
    fn enter_runs_selected_not_typed_when_multiple_candidates() {
        let mut app = seeded_app();
        // `/s` matches several commands; the best match (first) is `/session`
        // (registry order, all score equally at a leading-s boundary hit).
        type_text(&mut app, "/s");
        let comp = app.completion.as_ref().unwrap();
        assert_eq!(comp.items[0].value, "/session");
        let effect = app.handle_key(key(KeyCode::Enter));
        assert_eq!(effect, Some(command("/session", None)));
    }

    #[test]
    fn enter_with_no_popup_submits_plain_input() {
        let mut app = seeded_app();
        type_text(&mut app, "plain prompt");
        assert_eq!(
            app.handle_key(key(KeyCode::Enter)),
            Some(prompt("plain prompt"))
        );
    }

    #[test]
    fn up_down_navigates_completion_with_wrap() {
        let mut app = seeded_app();
        type_text(&mut app, "/");
        let len = app.completion.as_ref().unwrap().items.len();
        // Down moves forward.
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.completion.as_ref().unwrap().selected, 1);
        // Up wraps from the top to the last.
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.completion.as_ref().unwrap().selected, len - 1);
    }

    #[test]
    fn selection_survives_recompute_when_still_a_candidate() {
        let mut app = seeded_app();
        // `/s`: candidates include /session (first) and /skills. Move down to
        // /skills, then narrow to `/sk` where /skills is still present: the
        // selection sticks to /skills.
        type_text(&mut app, "/s");
        let before: Vec<&str> = app
            .completion
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|i| i.value.as_str())
            .collect();
        assert!(before.contains(&"/skills"), "{before:?}");
        let skills_idx = app
            .completion
            .as_ref()
            .unwrap()
            .items
            .iter()
            .position(|i| i.value == "/skills")
            .unwrap();
        for _ in 0..skills_idx {
            app.handle_key(key(KeyCode::Down));
        }
        assert_eq!(app.completion.as_ref().unwrap().selected, skills_idx);
        assert_eq!(
            app.completion.as_ref().unwrap().items[skills_idx].value,
            "/skills"
        );
        // Narrowing to `/sk` keeps /skills selected (still the chosen value).
        type_text(&mut app, "k");
        let comp = app.completion.as_ref().unwrap();
        assert_eq!(comp.items[comp.selected].value, "/skills");
    }

    #[test]
    fn esc_closes_completion_and_keeps_text() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        assert!(app.completion.is_some());
        app.handle_key(key(KeyCode::Esc));
        assert!(app.completion.is_none());
        assert_eq!(app.input_text(), "/us");
    }

    #[test]
    fn backspace_into_command_reopens_completion() {
        let mut app = seeded_app();
        // Commit /usage with Tab (trailing space, popup closed), then delete
        // the space: the popup reopens with /usage still the best match.
        type_text(&mut app, "/us");
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/usage ");
        assert!(app.completion.is_none());
        app.handle_key(key(KeyCode::Backspace));
        assert!(app.completion.is_some());
        let comp = app.completion.as_ref().unwrap();
        assert_eq!(comp.items[comp.selected].value, "/usage");
    }

    #[test]
    fn page_keys_scroll_completion_not_transcript() {
        let mut app = seeded_app();
        // Seed a transcript taller than the pane so scrolling is observable.
        for i in 0..12 {
            app.apply(RenderItem::Text(format!("line {i}\n")));
        }
        type_text(&mut app, "/");
        let scroll_before = app.scroll;
        app.handle_key(key(KeyCode::PageDown));
        // The transcript scroll is untouched; the popup selection advanced.
        assert_eq!(app.scroll, scroll_before);
        let comp = app.completion.as_ref().unwrap();
        assert!(comp.selected >= 10, "selected: {}", comp.selected);
    }

    #[test]
    fn completion_popup_renders_above_input_with_selection() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        let buffer = render_buffer(&mut app, 60, 16);
        // The candidate is drawn with its name and description, selected.
        assert!(buffer_contains(&buffer, "/usage"));
        assert!(buffer_contains(&buffer, "show token usage"));
        // No bordered box and no ` completion ` title any more (ticket 02).
        assert!(!buffer_contains(&buffer, "completion"));
        let h: u16 = 16;
        let input_top = h - FOOTER_HEIGHT - INPUT_HEIGHT;
        // The popup rows sit ABOVE the input box's top border row.
        let popup_y = row_containing(&buffer, "→ /usage").unwrap();
        assert!(
            popup_y < input_top,
            "popup above input: {popup_y} vs {input_top}"
        );
    }

    #[test]
    fn completion_popup_does_not_shift_the_input_box() {
        let mut app = seeded_app();
        let h: u16 = 16;
        let input_top = h - FOOTER_HEIGHT - INPUT_HEIGHT;
        // Closed: the input top border is at its anchored row.
        let closed = render_buffer(&mut app, 60, h);
        assert!(line_at(&closed, input_top).trim_matches('─').is_empty());
        // Open: the popup eats into the transcript; the input top border row
        // stays exactly where it was (input position stability).
        type_text(&mut app, "/us");
        let open = render_buffer(&mut app, 60, h);
        assert_eq!(line_at(&open, input_top), line_at(&closed, input_top));
        let closed_top = line_at(&closed, input_top);
        assert!(closed_top.trim_matches('─').is_empty(), "{closed_top:?}");
    }

    #[test]
    fn completion_popup_has_top_separator_line() {
        let mut app = seeded_app();
        type_text(&mut app, "/us");
        let buffer = render_buffer(&mut app, 60, 16);
        // The row directly above the first candidate is a full-width `─`
        // separator line, giving the popup a top border and a clear visual
        // gap from the transcript (ticket 05).
        let popup_y = row_containing(&buffer, "→ /usage").unwrap();
        let sep_y = popup_y - 1;
        let sep = line_at(&buffer, sep_y);
        assert!(sep.starts_with('─'), "separator row: {sep:?}");
        assert_eq!(sep.trim_end_matches('─').len(), 0, "full-width: {sep:?}");
        // The separator uses the semantic border color, matching the editor.
        assert_eq!(
            cell_style(&buffer, 0, sep_y).fg,
            Some(Token::Border.color())
        );
    }

    #[test]
    fn ctrl_c_quits_with_completion_open() {
        let mut app = seeded_app();
        type_text(&mut app, "/sav");
        assert_eq!(app.handle_key(ctrl_key('c')), Some(Effect::Quit));
    }

    // --- pi display alignment features (ticket 02) -------------------------

    #[test]
    fn header_renders_at_startup_and_returns_after_new() {
        let mut app = seeded_app();
        app.apply(RenderItem::Text("old content".to_string()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "slimcode"));
        assert!(buffer_contains(&buffer, "v9.9.9"));
        assert!(buffer_contains(&buffer, "/help for commands"));
        // Brand line: bold accent `slimcode`.
        let y = row_containing(&buffer, "slimcode").unwrap();
        assert_eq!(cell_style(&buffer, 0, y).fg, Some(Token::Accent.color()));
        assert!(
            cell_style(&buffer, 0, y)
                .add_modifier
                .contains(Modifier::BOLD)
        );

        // `/new` clears the transcript and re-pushes the startup header, so
        // the old content is gone but the header is back.
        app.apply(RenderItem::SessionChanged {
            id: "sess-2".into(),
        });
        app.apply(RenderItem::Notice("new session: sess-2".into()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(!buffer_contains(&buffer, "old content"));
        assert!(buffer_contains(&buffer, "slimcode"));
        assert!(buffer_contains(&buffer, "new session: sess-2"));
    }

    #[test]
    fn user_prompt_renders_as_boxed_message_with_bg() {
        let mut app = seeded_app();
        type_text(&mut app, "explain tests");
        app.handle_key(key(KeyCode::Enter));
        let buffer = render_buffer(&mut app, 60, 14);
        assert!(buffer_contains(&buffer, "explain tests"));
        // The prompt rows are full-width `userMessageBg`; no `> ` notice.
        let y = row_containing(&buffer, "explain tests").unwrap();
        assert!(row_bg_equals(&buffer, y, BgToken::UserMessageBg.color()));
        // Padding rows above and below are also bg-filled.
        assert_eq!(
            cell_bg_at(&buffer, 0, y.saturating_sub(1)),
            Some(BgToken::UserMessageBg.color())
        );
        assert_eq!(
            cell_bg_at(&buffer, 0, y.saturating_add(1)),
            Some(BgToken::UserMessageBg.color())
        );
        assert!(!buffer_contains(&buffer, "> explain"));
    }

    #[test]
    fn skill_block_is_collapsed_until_expanded() {
        let mut app = seeded_app();
        app.apply(RenderItem::Skill {
            name: "grill".to_string(),
            content: "References are relative to /x.\n\nBody.".to_string(),
        });
        // Collapsed (pi default): one `[skill] <name> (Ctrl+O to expand)` line,
        // no skill content.
        let buffer = render_buffer(&mut app, 60, 30);
        assert!(buffer_contains(&buffer, "[skill] grill"));
        assert!(buffer_contains(&buffer, "(Ctrl+O to expand)"));
        assert!(!buffer_contains(&buffer, "Body."));
        let y = row_containing(&buffer, "[skill] grill").unwrap();
        let line = line_at(&buffer, y);
        // `[skill]` is the bold custom-message label; the name is custom text.
        let label_x = line.find("[skill]").unwrap() as u16;
        let label = cell_style(&buffer, label_x, y);
        assert_eq!(label.fg, Some(Token::CustomMessageLabel.color()));
        assert!(label.add_modifier.contains(Modifier::BOLD));
        let name_x = line.find("grill").unwrap() as u16;
        assert_eq!(
            cell_style(&buffer, name_x, y).fg,
            Some(Token::CustomMessageText.color())
        );
        // The whole block sits on `customMessageBg`, not the user-prompt bg.
        assert!(row_bg_equals(&buffer, y, BgToken::CustomMessageBg.color()));
        assert_eq!(
            cell_bg_at(&buffer, 0, y.saturating_sub(1)),
            Some(BgToken::CustomMessageBg.color())
        );

        // Ctrl+O expands: the label row plus the name and content as markdown.
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        let buffer = render_buffer(&mut app, 60, 30);
        assert!(buffer_contains(&buffer, "[skill]"));
        assert!(!buffer_contains(&buffer, "(Ctrl+O to expand)"));
        // The name renders as a bold markdown heading, then the content.
        let name_y = row_containing(&buffer, "grill").unwrap();
        let name_x = line_at(&buffer, name_y).find("grill").unwrap() as u16;
        assert!(
            cell_style(&buffer, name_x, name_y)
                .add_modifier
                .contains(Modifier::BOLD)
        );
        let content_y = row_containing(&buffer, "Body.").unwrap();
        assert!(row_bg_equals(
            &buffer,
            content_y,
            BgToken::CustomMessageBg.color()
        ));
    }

    #[test]
    fn thinking_renders_italic_gray() {
        let mut app = seeded_app();
        app.apply(RenderItem::Reasoning("let me think".to_string()));
        let buffer = render_buffer(&mut app, 60, 12);
        assert!(buffer_contains(&buffer, "let me think"));
        let y = row_containing(&buffer, "let me think").unwrap();
        let x = line_at(&buffer, y).find("let me think").unwrap() as u16;
        let style = cell_style(&buffer, x, y);
        assert_eq!(style.fg, Some(Token::ThinkingText.color()));
        assert!(style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn tool_block_pending_then_success_backgrounds() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path": "a.txt"}"#.to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 14);
        // Pending: the title row sits on `toolPendingBg`.
        let y = row_containing(&buffer, "read a.txt").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, 1, y),
            Some(BgToken::ToolPendingBg.color())
        );

        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "ok".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 14);
        let y = row_containing(&buffer, "read a.txt").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, 1, y),
            Some(BgToken::ToolSuccessBg.color())
        );
    }

    /// Render one completed tool block (15-line output so the expand hint row
    /// exists) and return its frame buffer at 60x18.
    fn completed_tool_block_buffer(ok: bool) -> Buffer {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path": "a.txt"}"#.to_string(),
        });
        let output: String = (0..15).map(|i| format!("out line {i}\n")).collect();
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok,
            result: output,
        });
        render_buffer(&mut app, 60, 30)
    }

    /// Every row kind of a tool block — title, an output row, and the expand
    /// hint row — must carry the state background through the pane's rightmost
    /// column (ticket 05: pi Box paints the whole padded rect, not just the
    /// cells under the glyphs).
    #[test]
    fn tool_block_background_reaches_rightmost_column_for_every_row_kind() {
        let w = 60u16;
        let rightmost = w - 1;

        // Pending: the block is open and only the title row exists yet.
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path": "a.txt"}"#.to_string(),
        });
        let buffer = render_buffer(&mut app, w, 18);
        let y = row_containing(&buffer, "read").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(BgToken::ToolPendingBg.color()),
            "pending title row must reach the rightmost column"
        );
        assert!(
            row_bg_equals(&buffer, y, BgToken::ToolPendingBg.color()),
            "pending title row is a solid full-width band"
        );

        // Success: title, output, and hint rows all span the full width.
        let buffer = completed_tool_block_buffer(true);
        let expected = BgToken::ToolSuccessBg.color();
        let y = row_containing(&buffer, "read").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "success title row reaches the rightmost column"
        );
        let y = row_containing(&buffer, "out line 0").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "success output row reaches the rightmost column"
        );
        assert!(
            row_bg_equals(&buffer, y, expected),
            "success output row is a solid full-width band"
        );
        let y = row_containing(&buffer, "more lines").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "success expand-hint row reaches the rightmost column"
        );

        // Error: same three row kinds on `toolErrorBg`.
        let buffer = completed_tool_block_buffer(false);
        let expected = BgToken::ToolErrorBg.color();
        let y = row_containing(&buffer, "read").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "error title row reaches the rightmost column"
        );
        let y = row_containing(&buffer, "out line 0").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "error output row reaches the rightmost column"
        );
        let y = row_containing(&buffer, "more lines").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, rightmost, y),
            Some(expected),
            "error expand-hint row reaches the rightmost column"
        );
    }

    /// A tool output row ending in wide CJK glyphs still pads exactly to the
    /// pane width: padding is measured in display columns, never in chars.
    #[test]
    fn tool_block_padding_is_display_width_exact_for_wide_chars() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path": "a.txt"}"#.to_string(),
        });
        // 30 CJK chars = 60 display columns — wider than the 58-col content
        // area, so wrapping plus width-exact padding must still end at column
        // 59 with the state background (nothing truncated, nothing short).
        let output: String = (0..12).map(|i| format!("\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}\u{597d}line {i}\n")).collect();
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok: true,
            result: output,
        });
        let buffer = render_buffer(&mut app, 60, 18);
        let bg = BgToken::ToolSuccessBg.color();
        // Every row between the first output row and the bottom spacer must be
        // full-width (a short visual band would end before the last column).
        let first = row_containing(&buffer, "好").unwrap();
        let hint_y = row_containing(&buffer, "more lines").unwrap();
        for y in first..=hint_y {
            assert_eq!(
                cell_bg_at(&buffer, 59, y),
                Some(bg),
                "row {y} must carry the state bg to the rightmost column"
            );
        }
    }

    #[test]
    fn tool_block_error_background_and_compact_title() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_edit".to_string(),
            name: "edit".to_string(),
            arguments: r#"{"path":"a.txt","old":"x"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_edit".to_string(),
            name: "edit".to_string(),
            ok: false,
            result: "no match".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 16);
        let y = row_containing(&buffer, "edit a.txt").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, 1, y),
            Some(BgToken::ToolErrorBg.color())
        );
        // Built-in tools show a compact `edit <path>` title — no raw JSON args
        // section (ticket 06).
        assert!(!buffer_contains(&buffer, "\"path\":"));
        assert!(buffer_contains(&buffer, "no match"));
    }

    #[test]
    fn builtin_tool_blocks_never_show_json_args_section() {
        // read with a 1-indexed offset/limit range: the compact title carries
        // the range; the raw JSON never appears.
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"a.txt","offset":2,"limit":3}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_read".to_string(),
            name: "read".to_string(),
            ok: true,
            result: "line2\nline3\nline4".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 16);
        assert!(buffer_contains(&buffer, "read a.txt:2-4"));
        assert!(!buffer_contains(&buffer, "\"path\":"));
        assert!(!buffer_contains(&buffer, "\"offset\":"));

        // bash renders the whole call line as `$ command` (bold), and grep
        // its `/pattern/ in <scope>` shape — again without a JSON dump.
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_bash".to_string(),
            name: "bash".to_string(),
            arguments: r#"{"command":"ls -la"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_bash".to_string(),
            name: "bash".to_string(),
            ok: true,
            result: "total 8".to_string(),
        });
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_grep".to_string(),
            name: "grep".to_string(),
            arguments: r#"{"pattern":"TODO","path":"src"}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_grep".to_string(),
            name: "grep".to_string(),
            ok: true,
            result: "src/main.rs:1: TODO".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 22);
        assert!(buffer_contains(&buffer, "$ ls -la"));
        assert!(buffer_contains(&buffer, "grep /TODO/ in src"));
        assert!(!buffer_contains(&buffer, "\"command\":"));
        assert!(!buffer_contains(&buffer, "\"pattern\":"));
    }

    #[test]
    fn unknown_tool_block_keeps_pretty_json_args_fallback() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_fetch_web".to_string(),
            name: "fetch_web".to_string(),
            arguments: r#"{"url":"https://x","depth":2}"#.to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_fetch_web".to_string(),
            name: "fetch_web".to_string(),
            ok: true,
            result: "<html>".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 16);
        // Unknown tools have no compact shape: pi's fallback (bold name + the
        // args as pretty JSON) is what the user sees.
        assert!(buffer_contains(&buffer, "fetch_web"));
        assert!(buffer_contains(&buffer, "\"url\": \"https://x\""));
        assert!(buffer_contains(&buffer, "<html>"));
    }

    #[test]
    fn tool_call_title_wraps_at_pane_width_without_losing_text() {
        let mut app = seeded_app();
        let long_command = format!(
            "echo {}",
            (0..40)
                .map(|i| format!("word{i:02}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_bash".to_string(),
            name: "bash".to_string(),
            arguments: serde_json::json!({"command": long_command}).to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_bash".to_string(),
            name: "bash".to_string(),
            ok: true,
            result: "done".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 16);
        // The wrapped title keeps every word (the last one only appears on a
        // wrapped row) and the block stays a padded full-width band.
        assert!(buffer_contains(&buffer, "$ echo"));
        assert!(buffer_contains(&buffer, "word39"));
        let y = row_containing(&buffer, "done").unwrap();
        assert_eq!(
            cell_bg_at(&buffer, 59, y),
            Some(BgToken::ToolSuccessBg.color())
        );
    }

    #[test]
    fn tool_output_collapses_to_ten_lines_and_ctrl_o_expands() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_grep".to_string(),
            name: "grep".to_string(),
            arguments: "{\"pattern\":\"x\"}".to_string(),
        });
        let output: String = (0..15).map(|i| format!("line{i}\n")).collect();
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_grep".to_string(),
            name: "grep".to_string(),
            ok: true,
            result: output.clone(),
        });

        let buffer = render_buffer(&mut app, 60, 30);
        let collapsed = line_at(&buffer, row_containing(&buffer, "line0").unwrap());
        // Collapsed: first 10 lines + the expand hint; `line10` hidden.
        assert!(buffer_contains(&buffer, "line0"));
        assert!(buffer_contains(&buffer, "line9"));
        assert!(!buffer_contains(&buffer, "line10"));
        assert!(buffer_contains(&buffer, "5 more lines, Ctrl+O to expand"));
        let _ = collapsed;

        // Ctrl+O expands globally: all 15 lines, hint gone.
        app.handle_key(ctrl_key('o'));
        let buffer = render_buffer(&mut app, 60, 30);
        assert!(buffer_contains(&buffer, "line10"));
        assert!(buffer_contains(&buffer, "line14"));
        assert!(!buffer_contains(&buffer, "more lines"));

        // Ctrl+O again collapses.
        app.handle_key(ctrl_key('o'));
        let buffer = render_buffer(&mut app, 60, 30);
        assert!(!buffer_contains(&buffer, "line10"));
        assert!(buffer_contains(&buffer, "5 more lines, Ctrl+O to expand"));
        assert!(!app.tool_output_expanded);
        assert!(!app.status.running); // untouched by Ctrl+O
    }

    #[test]
    fn tool_output_under_ten_lines_has_no_hint() {
        let mut app = seeded_app();
        app.apply(RenderItem::ToolStart {
            tool_call_id: "call_ls".to_string(),
            name: "ls".to_string(),
            arguments: "{\"path\":\".\"}".to_string(),
        });
        app.apply(RenderItem::ToolResult {
            tool_call_id: "call_ls".to_string(),
            name: "ls".to_string(),
            ok: true,
            result: "a\nb".to_string(),
        });
        let buffer = render_buffer(&mut app, 60, 14);
        assert!(buffer_contains(&buffer, "ls ."));
        assert!(buffer_contains(&buffer, "a"));
        assert!(buffer_contains(&buffer, "b"));
        assert!(!buffer_contains(&buffer, "more lines"));
    }

    #[test]
    fn scrollbar_appears_on_scroll_and_fades_on_ticks() {
        let mut app = seeded_app();
        for i in 0..12 {
            app.apply(RenderItem::Text(format!("line {i}\n")));
        }
        // At the bottom (follow), no thumb.
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(!has_thumb(&buffer));

        app.handle_key(key(KeyCode::PageUp));
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(has_thumb(&buffer), "thumb should appear after scrolling");
        let thumb_fg = cell_bg_at(&buffer, 59, 0).is_some();
        let _ = thumb_fg;

        // Auto fade: after SCROLLBAR_FADE_TICKS frames the thumb is gone.
        for _ in 0..SCROLLBAR_FADE_TICKS {
            app.tick();
        }
        let buffer = render_buffer(&mut app, 60, 8);
        assert!(!has_thumb(&buffer), "thumb should fade after ticks");
    }

    #[test]
    fn editor_border_color_reflects_running_state() {
        let mut app = seeded_app();
        // Input top-border row: y = h - FOOTER_HEIGHT - INPUT_HEIGHT.
        let h: u16 = 12;
        let border_y = h - FOOTER_HEIGHT - INPUT_HEIGHT;
        let buffer = render_buffer(&mut app, 60, h);
        assert_eq!(
            cell_style(&buffer, 5, border_y).fg,
            Some(Token::Border.color())
        );

        app.set_running(true);
        let buffer = render_buffer(&mut app, 60, h);
        assert_eq!(
            cell_style(&buffer, 5, border_y).fg,
            Some(Token::BorderAccent.color())
        );
        // The running border color also carries the embedded status text on
        // the same (top border) row (ticket 01).
        assert!(line_at(&buffer, border_y).contains("Working..."));
    }

    #[test]
    fn completion_popup_uses_select_list_tokens() {
        let mut app = seeded_app();
        type_text(&mut app, "/usage");
        let buffer = render_buffer(&mut app, 80, 16);
        // Selected row: `→ ` cursor + accent name (no bold, no bg
        // inversion — pi select-list `selectedText`).
        assert!(buffer_contains(&buffer, "→ /usage"));
        let y = row_containing(&buffer, "→ /usage").unwrap();
        let x = line_at(&buffer, y).find('/').unwrap() as u16;
        assert_eq!(cell_style(&buffer, x, y).fg, Some(Token::Accent.color()));
        // Description is `muted` (pi select-list `description` token).
        let desc_y = row_containing(&buffer, "show token usage").unwrap();
        let desc_x = line_at(&buffer, desc_y).find("show token usage").unwrap() as u16;
        assert_eq!(
            cell_style(&buffer, desc_x, desc_y).fg,
            Some(Token::Muted.color())
        );
    }

    #[test]
    fn completion_popup_shows_scroll_info_when_overflowing() {
        let mut app = seeded_app();
        type_text(&mut app, "/");
        let buffer = render_buffer(&mut app, 80, 20);
        // Many candidates: the muted `(i/n)` scroll info renders.
        assert!(buffer_contains(&buffer, "(1/"));
        let y = row_containing(&buffer, "(1/").unwrap();
        assert_eq!(cell_style(&buffer, 2, y).fg, Some(Token::Muted.color()));
    }

    #[test]
    fn notice_renders_dim() {
        let mut app = seeded_app();
        app.apply(RenderItem::Notice("hello notice".into()));
        let buffer = render_buffer(&mut app, 60, 12);
        let y = row_containing(&buffer, "hello notice").unwrap();
        assert_eq!(cell_style(&buffer, 0, y).fg, Some(Token::Dim.color()));
    }

    #[test]
    fn error_renders_red() {
        let mut app = seeded_app();
        app.apply(RenderItem::Error("boom".into()));
        let buffer = render_buffer(&mut app, 60, 12);
        let y = row_containing(&buffer, "boom").unwrap();
        assert_eq!(cell_style(&buffer, 0, y).fg, Some(Token::Error.color()));
    }

    // --- footer + status indicator (ticket 03) -----------------------------

    #[test]
    fn footer_renders_two_dim_lines() {
        let mut app = seeded_app();
        app.apply(RenderItem::Branch(Some("main".to_string())));
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(1500, 500, 0, 0),
            context: Some(ContextUsage::new(0.0, 200_000)),
        });
        let h: u16 = 12;
        let buffer = render_buffer(&mut app, 60, h);
        // Footer occupies the bottom two rows.
        let line1 = line_at(&buffer, h - 2);
        assert!(line1.contains("~/proj (main) • sess-1"), "{line1:?}");
        assert_eq!(cell_style(&buffer, 0, h - 2).fg, Some(Token::Dim.color()));
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.contains("↑1.5k ↓500"), "{line2:?}");
        assert!(line2.ends_with("model-x"), "{line2:?}");
        assert_eq!(cell_style(&buffer, 0, h - 1).fg, Some(Token::Dim.color()));
    }

    #[test]
    fn footer_omits_branch_and_usage_when_absent() {
        let mut app = seeded_app();
        let h: u16 = 12;
        let buffer = render_buffer(&mut app, 60, h);
        let line1 = line_at(&buffer, h - 2);
        assert!(line1.contains("~/proj • sess-1"), "{line1:?}");
        assert!(!line1.contains("("), "branch should be omitted");
        // No usage yet: stats line has no stats, just the model right-aligned.
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.trim_end().ends_with("model-x"), "{line2:?}");
    }

    #[test]
    fn footer_context_segment_colors_by_level() {
        let h: u16 = 12;
        // Normal (<= 70%): dim, sits after the stats with its own separator.
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(1500, 500, 0, 0),
            context: Some(ContextUsage::new(45.3, 200_000)),
        });
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.contains("↑1.5k ↓500 45.3%/200k"), "{line2:?}");
        let ctx_x = line2.find("45.3%/200k").unwrap() as u16;
        assert_eq!(
            cell_style(&buffer, ctx_x, h - 1).fg,
            Some(Token::Dim.color()),
            "normal context is dim"
        );

        // Warn (> 70%): yellow.
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::default(),
            context: Some(ContextUsage::new(80.0, 200_000)),
        });
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.contains("80%/200k"), "{line2:?}");
        let ctx_x = line2.find("80%/200k").unwrap() as u16;
        assert_eq!(
            cell_style(&buffer, ctx_x, h - 1).fg,
            Some(Token::Warning.color()),
            "warn context is yellow"
        );

        // Critical (> 90%): red.
        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::default(),
            context: Some(ContextUsage::new(95.0, 200_000)),
        });
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.contains("95%/200k"), "{line2:?}");
        let ctx_x = line2.find("95%/200k").unwrap() as u16;
        assert_eq!(
            cell_style(&buffer, ctx_x, h - 1).fg,
            Some(Token::Error.color()),
            "critical context is red"
        );
    }

    #[test]
    fn footer_hides_the_context_segment_until_usage_arrives() {
        // Startup (ticket 05): the seeded context shows `0%/200k`; after a
        // SessionChanged it hides until the CLI's follow-up Usage item.
        let h: u16 = 12;
        let mut app = seeded_app();
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(
            line2.contains("0%/200k"),
            "startup shows the empty context: {line2:?}"
        );

        let mut app = seeded_app();
        app.apply(RenderItem::Usage {
            usage: FooterUsage::new(10, 5, 0, 0),
            context: Some(ContextUsage::new(45.3, 200_000)),
        });
        app.apply(RenderItem::SessionChanged {
            id: "sess-9".into(),
        });
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(
            !line2.contains("45.3%/200k"),
            "stale context must hide after a session switch: {line2:?}"
        );
        // The CLI's follow-up Usage re-establishes it.
        app.apply(RenderItem::Usage {
            usage: FooterUsage::default(),
            context: Some(ContextUsage::new(0.0, 200_000)),
        });
        let buffer = render_buffer(&mut app, 60, h);
        let line2 = line_at(&buffer, h - 1);
        assert!(line2.contains("0%/200k"), "{line2:?}");
    }

    #[test]
    fn runner_status_embedded_in_input_top_border_and_animates() {
        let mut app = seeded_app();
        let h: u16 = 12;
        let border_y = h - FOOTER_HEIGHT - INPUT_HEIGHT;
        // Idle: the input top border is a plain full-width `─` line, no status.
        let idle = render_buffer(&mut app, 60, h);
        let line = line_at(&idle, border_y);
        assert!(!line.contains("Working"), "{line:?}");
        assert_eq!(
            line.trim_end_matches('─').len(),
            0,
            "plain border: {line:?}"
        );

        // Running: the status sits on the input top border, left-aligned
        // (`── ⠋ Working... ────`), like pi's embedWorkingStatus.
        app.set_running(true);
        let buffer = render_buffer(&mut app, 60, h);
        let line = line_at(&buffer, border_y);
        assert!(line.starts_with("── "), "status prefix: {line:?}");
        assert!(line.contains("Working..."), "{line:?}");
        // The whole status+border row is the running border color (pi embeds
        // the status in the border and colors them together).
        let spinner_x = 3; // after `── `
        assert_eq!(
            cell_style(&buffer, spinner_x, border_y).fg,
            Some(Token::BorderAccent.color())
        );
        assert_eq!(
            cell_style(&buffer, spinner_x + 2, border_y).fg,
            Some(Token::BorderAccent.color())
        );

        // tick() advances the braille frame (each of the 10 frames differs).
        let frame1 = buffer
            .cell((spinner_x, border_y))
            .unwrap()
            .symbol()
            .to_string();
        app.tick();
        let buffer2 = render_buffer(&mut app, 60, h);
        let frame2 = buffer2
            .cell((spinner_x, border_y))
            .unwrap()
            .symbol()
            .to_string();
        assert_ne!(frame1, frame2);

        // Idle again: the border row is a plain `─` line again.
        app.set_running(false);
        let idle2 = render_buffer(&mut app, 60, h);
        let line2 = line_at(&idle2, border_y);
        assert!(!line2.contains("Working"), "{line2:?}");
        assert_eq!(
            line2.trim_end_matches('─').len(),
            0,
            "plain border: {line2:?}"
        );
    }

    #[test]
    fn running_keys_edit_the_composer_and_keep_the_global_bindings() {
        let mut app = seeded_app();
        // Ordinary keys type into the composer (ADR-0033 D1: the box stays
        // live while a turn runs), and Enter on an empty box sends nothing.
        assert_eq!(app.handle_key_running(key(KeyCode::Char('a'))), None);
        assert_eq!(app.input_text(), "a");
        assert_eq!(app.handle_key_running(key(KeyCode::Backspace)), None);
        assert_eq!(app.input_text(), "");
        assert_eq!(app.handle_key_running(key(KeyCode::Enter)), None);
        // Ctrl+O stays idle-only (it is not part of the mid-turn keymap).
        assert_eq!(app.handle_key_running(ctrl_key('o')), None);
        // Ctrl+T still folds the Todo panel: the list changes most while a turn
        // runs, so the gesture must not be swallowed by the running loop.
        let before = app.todo_expanded;
        assert_eq!(app.handle_key_running(ctrl_key('t')), None);
        assert_ne!(app.todo_expanded, before);
        // Ctrl+C / Ctrl+D arm quit-after-turn.
        assert_eq!(
            app.handle_key_running(ctrl_key('c')),
            Some(Effect::QuitAfterTurn)
        );
        assert_eq!(
            app.handle_key_running(ctrl_key('d')),
            Some(Effect::QuitAfterTurn)
        );
        // Idle-only gestures never produce effects mid-turn: history recall,
        // the `/` popup and transcript paging are idle gestures.
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Tab,
            KeyCode::PageUp,
            KeyCode::PageDown,
        ] {
            assert_eq!(app.handle_key_running(key(code)), None, "{code:?}");
        }
        assert_eq!(app.input_text(), "", "none of them touched the composer");
        // Idle state untouched by running keys.
        assert!(!app.status.running);
    }

    #[test]
    fn bare_escape_cancels_the_running_turn() {
        let mut app = seeded_app();
        // Esc while a turn runs → CancelRunning (ticket 07); Ctrl+C/Ctrl+D
        // semantics are unchanged (quit after the turn).
        assert_eq!(
            app.handle_key_running(key(KeyCode::Esc)),
            Some(Effect::CancelRunning)
        );
        // Modified Esc (shift/ctrl/alt) is not a cancel — ticket 07 says bare
        // Esc.
        assert_eq!(
            app.handle_key_running(KeyEvent::new(KeyCode::Esc, KeyModifiers::SHIFT)),
            None,
            "shift+Esc is not a cancel"
        );
        assert_eq!(
            app.handle_key_running(KeyEvent::new(KeyCode::Esc, KeyModifiers::CONTROL)),
            None,
            "ctrl+Esc is not a cancel"
        );
        assert_eq!(
            app.handle_key_running(KeyEvent::new(KeyCode::Esc, KeyModifiers::ALT)),
            None,
            "alt+Esc is not a cancel"
        );
        // A cancel never touches the quit-after-turn flag or running state.
        assert!(!app.status.running);
    }

    // --- steering / follow-up ---------------------------------------------

    fn alt_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    #[test]
    fn enter_while_a_turn_runs_queues_a_steering_message() {
        let mut app = seeded_app();
        app.set_running(true);
        app.apply(RenderItem::Text("working\n".to_string()));

        // The composer stays live while a turn runs: typing edits the box.
        type_text(&mut app, "check the tests");
        assert_eq!(app.input_text(), "check the tests");

        // Enter steers instead of submitting a new prompt (a second prompt is
        // rejected while a turn runs, ADR-0033 D1).
        assert_eq!(
            app.handle_key_running(key(KeyCode::Enter)),
            Some(Effect::Steer("check the tests".to_string()))
        );
        assert_eq!(app.input_text(), "", "the sent text leaves the box");

        // The shell shows the entry only once the runtime accepted it.
        app.pending_queued(PendingKind::Steering, "check the tests");
        let buffer = render_buffer(&mut app, 72, 16);
        assert!(
            buffer_contains(&buffer, "queued steering: check the tests"),
            "the queued text is visible in the transcript"
        );
    }

    #[test]
    fn alt_enter_while_a_turn_runs_queues_a_follow_up() {
        let mut app = seeded_app();
        app.set_running(true);
        type_text(&mut app, "also check the tests");
        assert_eq!(
            app.handle_key_running(alt_key(KeyCode::Enter)),
            Some(Effect::FollowUp("also check the tests".to_string()))
        );
        assert_eq!(app.input_text(), "");

        app.pending_queued(PendingKind::FollowUp, "also check the tests");
        let buffer = render_buffer(&mut app, 72, 16);
        assert!(
            buffer_contains(&buffer, "queued follow-up: also check the tests"),
            "a follow-up reads differently from a steering message"
        );
    }

    #[test]
    fn shift_enter_still_edits_a_multi_line_steering_message() {
        let mut app = seeded_app();
        app.set_running(true);
        type_text(&mut app, "first line");
        assert_eq!(
            app.handle_key_running(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            None,
            "Shift+Enter inserts a newline, never steers"
        );
        type_text(&mut app, "second line");
        assert_eq!(app.input_text(), "first line\nsecond line");
        assert_eq!(
            app.handle_key_running(key(KeyCode::Enter)),
            Some(Effect::Steer("first line\nsecond line".to_string()))
        );
    }

    #[test]
    fn enter_on_an_empty_composer_steers_nothing() {
        let mut app = seeded_app();
        app.set_running(true);
        assert_eq!(app.handle_key_running(key(KeyCode::Enter)), None);
        assert_eq!(app.handle_key_running(alt_key(KeyCode::Enter)), None);
    }

    #[test]
    fn slash_input_stays_idle_only_while_a_turn_runs() {
        let mut app = seeded_app();
        app.set_running(true);
        type_text(&mut app, "/help");
        // A slash line is not a steering message: the literal `/help` must
        // never reach the model, and the command registry is idle-only.
        assert_eq!(app.handle_key_running(key(KeyCode::Enter)), None);
        assert_eq!(app.input_text(), "/help", "the text stays in the box");
        let buffer = render_buffer(&mut app, 72, 16);
        assert!(
            buffer_contains(&buffer, "commands are idle-only"),
            "the refusal says why"
        );
    }

    #[test]
    fn a_delivered_queued_entry_becomes_an_ordinary_user_message_block() {
        let mut app = seeded_app();
        app.set_running(true);
        app.apply(RenderItem::Text("working\n".to_string()));
        app.pending_queued(PendingKind::Steering, "check the tests");

        // The SDK delivered it before the model's next request: the CLI emits
        // the same `UserPrompt` a typed prompt gets (a delivered steering
        // message is an ordinary user message, ADR-0033 D6).
        app.apply(RenderItem::UserPrompt("check the tests".to_string()));

        let buffer = render_buffer(&mut app, 72, 20);
        assert!(
            !buffer_contains(&buffer, "queued steering"),
            "the queue line is gone"
        );
        let y = row_containing(&buffer, "check the tests").expect("the message renders");
        assert_eq!(
            cell_bg_at(&buffer, 0, y),
            Some(BgToken::UserMessageBg.color()),
            "it renders as the boxed user block"
        );
        let rows: Vec<String> = (0..buffer.area.height)
            .map(|y| line_at(&buffer, y))
            .filter(|l| l.contains("check the tests"))
            .collect();
        assert_eq!(rows.len(), 1, "exactly one row, not a duplicate: {rows:?}");
    }

    #[test]
    fn withdrawing_hands_the_queued_text_back_to_the_composer() {
        let mut app = seeded_app();
        app.set_running(true);
        app.pending_queued(PendingKind::Steering, "stop editing that file");
        app.pending_queued(PendingKind::FollowUp, "also check the tests");

        // Esc aborts the turn (unchanged) ...
        assert_eq!(
            app.handle_key_running(key(KeyCode::Esc)),
            Some(Effect::CancelRunning)
        );
        // ... and the shell withdraws the queues, handing the text back.
        app.withdraw_pending(&[
            "stop editing that file".to_string(),
            "also check the tests".to_string(),
        ]);

        assert_eq!(
            app.input_text(),
            "stop editing that file\nalso check the tests",
            "nothing is lost: both entries wait in the composer"
        );
        let buffer = render_buffer(&mut app, 72, 16);
        assert!(!buffer_contains(&buffer, "queued"));
        let input_top = 16 - FOOTER_HEIGHT - INPUT_HEIGHT;
        let composer: String = (input_top..16 - FOOTER_HEIGHT)
            .map(|y| line_at(&buffer, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            composer.contains("stop editing that file"),
            "the composer shows it: {composer:?}"
        );
    }

    #[test]
    fn a_withdraw_keeps_what_the_user_typed_meanwhile() {
        let mut app = seeded_app();
        app.set_running(true);
        app.pending_queued(PendingKind::Steering, "queued");
        // The composer stays editable during the turn, so a withdrawal must not
        // throw away what was typed into it after the queued entry.
        type_text(&mut app, "draft");
        assert_eq!(
            app.handle_key_running(key(KeyCode::Esc)),
            Some(Effect::CancelRunning)
        );
        app.withdraw_pending(&["queued".to_string()]);
        assert_eq!(app.input_text(), "draft\nqueued");
    }

    #[test]
    fn a_rejected_queue_entry_returns_to_the_composer() {
        let mut app = seeded_app();
        app.set_running(true);
        type_text(&mut app, "check the tests");
        assert_eq!(
            app.handle_key_running(key(KeyCode::Enter)),
            Some(Effect::Steer("check the tests".to_string()))
        );
        // The runtime refused it (a full queue): the shell shows the error and
        // hands the text back instead of dropping it.
        app.apply(RenderItem::Error(
            "steering message not queued: queue is full (64)".to_string(),
        ));
        app.restore_input("check the tests");
        let buffer = render_buffer(&mut app, 72, 16);
        assert!(buffer_contains(&buffer, "queue is full (64)"));
        assert!(!buffer_contains(&buffer, "queued steering"));
        let input_top = 16 - FOOTER_HEIGHT - INPUT_HEIGHT;
        let composer: String = (input_top..16 - FOOTER_HEIGHT)
            .map(|y| line_at(&buffer, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(composer.contains("check the tests"), "{composer:?}");
    }

    #[test]
    fn the_running_border_advertises_the_queue_keys() {
        let mut app = seeded_app();
        app.set_running(true);
        let buffer = render_buffer(&mut app, 100, 12);
        let line = line_at(&buffer, 12 - FOOTER_HEIGHT - INPUT_HEIGHT);
        assert!(line.contains("Enter steer"), "{line:?}");
        assert!(line.contains("Alt+Enter follow-up"), "{line:?}");
        assert!(line.contains("Esc abort"), "{line:?}");

        // The empty composer names the mid-turn gestures too, not the idle
        // `Enter submits` one.
        let input_row = line_at(&buffer, 12 - FOOTER_HEIGHT - INPUT_HEIGHT + 1);
        assert!(input_row.contains("Enter steers"), "{input_row:?}");
        assert!(!input_row.contains("Enter submits"), "{input_row:?}");

        // A narrow terminal keeps the short status: the hint is a nicety.
        let narrow = render_buffer(&mut app, 40, 12);
        let line = line_at(&narrow, 12 - FOOTER_HEIGHT - INPUT_HEIGHT);
        assert!(line.contains("Working..."), "{line:?}");
        assert!(!line.contains("Alt+Enter"), "{line:?}");

        // Idle: the placeholder is the idle one again.
        app.set_running(false);
        let idle = render_buffer(&mut app, 100, 12);
        let input_row = line_at(&idle, 12 - FOOTER_HEIGHT - INPUT_HEIGHT + 1);
        assert!(input_row.contains("Enter submits"), "{input_row:?}");
    }

    #[test]
    fn a_session_change_drops_the_queued_lines() {
        let mut app = seeded_app();
        app.set_running(true);
        app.pending_queued(PendingKind::Steering, "for the old session");
        app.apply(RenderItem::SessionChanged {
            id: "sess-2".to_string(),
        });
        assert!(!buffer_contains(
            &render_buffer(&mut app, 72, 16),
            "for the old session"
        ));
    }

    // --- Todo panel -------------------------------------------------------

    fn todo_rows(n: usize) -> Vec<TodoRow> {
        (1..=n)
            .map(|i| {
                let (mark, tone) = match i % 3 {
                    0 => ("- [x]", TodoTone::Muted),
                    1 => ("- [ ]", TodoTone::Normal),
                    _ => ("- [*]", TodoTone::Accent),
                };
                TodoRow {
                    id: i as u64,
                    title: format!("task{i}"),
                    mark: mark.into(),
                    tone,
                }
            })
            .collect()
    }

    // Finished rows from the CLI adapter: `total` / `done` describe the whole
    // Todo list and can exceed the rows the projection clipped into view.
    fn emit_todos(app: &mut App, rows: Vec<TodoRow>, total: usize, done: usize) {
        app.apply(RenderItem::TodoList { rows, total, done });
    }

    #[test]
    fn todo_panel_hides_when_empty_and_folds_to_one_progress_line() {
        let mut app = seeded_app();
        let h: u16 = 20;
        assert!(!buffer_contains(&render_buffer(&mut app, 60, h), "todo ("));

        emit_todos(&mut app, todo_rows(5), 8, 2);
        let folded = render_buffer(&mut app, 60, h);
        assert!(
            buffer_contains(&folded, "todo (2/8)"),
            "progress on the fold line"
        );
        assert!(!buffer_contains(&folded, "task1"), "folded shows no rows");
        // The panel is docked directly above the input box, whose top border
        // stays anchored from the bottom of the frame.
        let input_top = h - FOOTER_HEIGHT - INPUT_HEIGHT;
        assert_eq!(row_containing(&folded, "todo (2/8)"), Some(input_top - 1));
        assert!(line_at(&folded, input_top).trim_matches('─').is_empty());
    }

    #[test]
    fn ctrl_t_expands_the_todo_panel_with_three_markers_and_five_rows() {
        let mut app = seeded_app();
        emit_todos(&mut app, todo_rows(5), 8, 2);
        let h: u16 = 20;
        assert_eq!(app.handle_key(ctrl_key('t')), None, "pure view gesture");
        let expanded = render_buffer(&mut app, 60, h);
        for mark in ["- [ ]", "- [*]", "- [x]"] {
            assert!(buffer_contains(&expanded, mark), "missing {mark}");
        }
        assert!(buffer_contains(&expanded, "1. task1"));
        let checklist_rows = (0..h)
            .filter(|&y| line_at(&expanded, y).contains("- ["))
            .count();
        assert_eq!(checklist_rows, 5, "exactly five finished rows visible");
        let title_y = row_containing(&expanded, "todo (2/8)").unwrap();
        let first_y = row_containing(&expanded, "1. task1").unwrap();
        assert_eq!(first_y, title_y + 1);
        assert!(first_y < h - FOOTER_HEIGHT - INPUT_HEIGHT);

        // A second press folds again; Ctrl+T never touches the running state.
        assert_eq!(app.handle_key(ctrl_key('t')), None);
        assert!(!buffer_contains(&render_buffer(&mut app, 60, h), "task1"));
        assert!(!app.status.running);
    }

    #[test]
    fn completion_popup_stays_above_the_todo_panel() {
        let mut app = seeded_app();
        emit_todos(&mut app, todo_rows(3), 3, 1);
        type_text(&mut app, "/us");
        let buffer = render_buffer(&mut app, 60, 20);
        let popup_y = row_containing(&buffer, "→ /usage").unwrap();
        let todo_y = row_containing(&buffer, "todo (1/3)").unwrap();
        let input_top = 20 - FOOTER_HEIGHT - INPUT_HEIGHT;
        assert!(popup_y < todo_y, "popup above todo: {popup_y} vs {todo_y}");
        assert!(todo_y < input_top);
    }

    #[test]
    fn a_session_change_clears_the_todo_panel_and_its_fold_state() {
        let mut app = seeded_app();
        emit_todos(&mut app, todo_rows(3), 3, 1);
        app.handle_key(ctrl_key('t'));
        assert!(app.todo_expanded);
        app.apply(RenderItem::SessionChanged { id: "other".into() });
        assert!(app.todo.is_empty());
        assert_eq!(app.todo_total, 0);
        assert!(!app.todo_expanded);
        assert!(!buffer_contains(&render_buffer(&mut app, 60, 20), "todo ("));
    }

    #[test]
    fn the_todo_panel_paints_the_literal_marker_it_receives() {
        // The marker comes from the Todo projection, never from a TUI-owned
        // status table. A marker this crate does not know must survive
        // verbatim: that is the seam the CLI adapter now feeds.
        let mut app = seeded_app();
        app.apply(RenderItem::TodoList {
            rows: vec![TodoRow {
                id: 42,
                title: "from the projection".into(),
                mark: "- [?]".into(),
                tone: TodoTone::Normal,
            }],
            total: 1,
            done: 0,
        });
        app.handle_key(ctrl_key('t'));
        let expanded = render_buffer(&mut app, 60, 20);
        assert!(buffer_contains(&expanded, "- [?] 42. from the projection"));
    }

    #[test]
    fn a_todo_refresh_never_resets_a_parked_transcript_view() {
        let mut app = tall_app(20);
        render_buffer(&mut app, 60, 12);
        app.scroll_up(1);
        assert!(!app.follow, "the view is parked");
        let scroll = app.scroll;
        emit_todos(&mut app, todo_rows(2), 2, 0);
        assert!(!app.follow, "a Todo item must not re-follow the transcript");
        assert_eq!(app.scroll, scroll);
    }
}
