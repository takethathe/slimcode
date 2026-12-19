//! The Tauri command layer: a thin forwarding shell over the
//! [`AppController`] (spec §Implementation Decisions — the Tauri command
//! surface is a thin forwarding layer carrying no logic). Every command
//! validates nothing beyond what the controller reports; all host logic lives
//! in the pure-Rust controller so it is testable off the Tauri runtime.

use slimcode_sdk::Part;
use tauri::State;
use tauri::ipc::Channel;

use crate::cards::{CardEvent, CardSnapshot};
use crate::controller::{AppController, CompletionItem, SessionInfo, SessionSnapshot};
use crate::settings::GuiSettings;
use crate::wire::{GuiQueueEvent, GuiWireEvent, PendingMessages};

/// Open a fresh empty session.
#[tauri::command]
pub fn new_session(state: State<'_, AppController>) -> Result<(), String> {
    state.new_session()
}

/// Resume a session by id from the shared session repository.
#[tauri::command]
pub fn resume_session(state: State<'_, AppController>, id: String) -> Result<(), String> {
    state.resume_session(&id)
}

/// Remove a session's log; the current session is disposed first when it is
/// the one deleted.
#[tauri::command]
pub fn delete_session(state: State<'_, AppController>, id: String) -> Result<(), String> {
    state.delete_session(&id)
}

/// The shared repository's session list (title + time), newest first.
#[tauri::command]
pub fn list_sessions(state: State<'_, AppController>) -> Result<Vec<SessionInfo>, String> {
    state.list_sessions()
}

/// The current session's full snapshot (history / title / model / context
/// usage) for the frontend's (re)load.
#[tauri::command]
pub fn get_session(state: State<'_, AppController>) -> Result<SessionSnapshot, String> {
    state.get_session()
}

/// Ranked `/` completion candidates (Commands + installed Skills, filtered to
/// the GUI-applicable set) for the frontend's Completion popup, fetched per
/// keystroke (ADR-0026).
#[tauri::command]
pub fn complete(state: State<'_, AppController>, input: String) -> Vec<CompletionItem> {
    state.complete(&input)
}

/// Run one whole turn for `text`, streaming `GuiWireEvent`s over `channel`.
/// Kept for existing callers; the text becomes one text part for `chat`.
#[tauri::command]
pub fn prompt(
    state: State<'_, AppController>,
    text: String,
    channel: Channel<GuiWireEvent>,
) -> Result<(), String> {
    state.prompt(&text, move |event| {
        // Best-effort: a dead webview (window closed) must not abort the turn.
        let _ = channel.send(event);
    })
}

/// Run one whole turn from a list of content parts (text and/or images),
/// streaming `GuiWireEvent`s over `channel` (ADR-0037 D5).
#[tauri::command]
pub fn chat(
    state: State<'_, AppController>,
    parts: Vec<Part>,
    channel: Channel<GuiWireEvent>,
) -> Result<(), String> {
    state.chat(parts, move |event| {
        // Best-effort: a dead webview (window closed) must not abort the turn.
        let _ = channel.send(event);
    })
}

/// Cancel the running turn (`abort()`; kills a running bash child) and hand
/// back the text that had been queued but never delivered, so the composer can
/// refill instead of losing it.
#[tauri::command]
pub fn cancel(state: State<'_, AppController>) -> PendingMessages {
    state.cancel()
}

/// Queue a **steering message** for the running turn: the composer's submit
/// path while a turn runs (`prompt` stays single-flight). A full queue is an
/// error naming the capacity, never a silent drop.
#[tauri::command]
pub fn steer(state: State<'_, AppController>, text: String) -> Result<(), String> {
    state.steer(&text)
}

/// Queue a **follow-up message**: answered once the agent would stop, in the
/// same run.
#[tauri::command]
pub fn follow_up(state: State<'_, AppController>, text: String) -> Result<(), String> {
    state.follow_up(&text)
}

/// Withdraw every queued entry that has not been delivered and return the
/// texts (nothing withdrawn is ever delivered).
#[tauri::command]
pub fn clear_pending(state: State<'_, AppController>) -> PendingMessages {
    state.clear_pending()
}

/// Subscribe to the queue channel: the return value is the current pending
/// list, and every later change arrives on `channel` as one whole-list event.
#[tauri::command]
pub fn subscribe_queue(
    state: State<'_, AppController>,
    channel: Channel<GuiQueueEvent>,
) -> PendingMessages {
    state.subscribe_queue(move |event| {
        // Best-effort: a closed window must not break the turn that is queuing.
        let _ = channel.send(event);
    })
}

/// Force an on-demand compaction, streaming `GuiWireEvent`s over `channel`.
#[tauri::command]
pub fn compact_now(
    state: State<'_, AppController>,
    channel: Channel<GuiWireEvent>,
) -> Result<(), String> {
    state.compact_now(move |event| {
        let _ = channel.send(event);
    })
}

/// The GUI settings (model / base_url / cache / optional api_key).
#[tauri::command]
pub fn get_settings(state: State<'_, AppController>) -> Result<GuiSettings, String> {
    Ok(state.get_settings())
}

/// Persist new GUI settings to `gui.toml` (never `config.toml`).
#[tauri::command]
pub fn set_settings(state: State<'_, AppController>, settings: GuiSettings) -> Result<(), String> {
    state.set_settings(settings)
}

/// Subscribe to the Card channel (ADR-0030 D4): the return value is the
/// current snapshot, and every later change arrives on `channel`. The system
/// prompt is generated by the webview from its catalog and handed over here.
#[tauri::command]
pub fn subscribe_cards(
    state: State<'_, AppController>,
    channel: Channel<CardEvent>,
    system_prompt: String,
) -> Vec<CardSnapshot> {
    state.subscribe_cards(
        move |event| {
            // Best-effort: a closed window must not break the generator.
            let _ = channel.send(event);
        },
        system_prompt,
    )
}

/// Generate (or refresh) the Cards now — the panel's Generate / retry path.
#[tauri::command]
pub fn regenerate_cards(
    state: State<'_, AppController>,
    system_prompt: String,
) -> Result<(), String> {
    state.regenerate_cards(system_prompt)
}
