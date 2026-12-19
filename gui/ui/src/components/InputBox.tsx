import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api";
import { INTERCEPTED_COMMANDS } from "../commands";
import { chipCategoryForCommitted, CHIP_TONE } from "../chip";
import { queuedEntries } from "../queue";
import type {
  Attachment,
  CompletionItem,
  NewAttachment,
  PendingMessages,
} from "../types";

// Encode one image blob on the frontend. Non-`image/*` files are dropped here,
// so no invalid part can reach the host; there is deliberately no count or
// size cap — the provider owns those limits (ADR-0037 D5).
function readImageFile(file: File, add: (item: NewAttachment) => void): void {
  if (!file.type.startsWith("image/")) return;
  const reader = new FileReader();
  reader.onload = () => {
    if (typeof reader.result === "string") {
      add({ dataUrl: reader.result, name: file.name || "pasted image" });
    }
  };
  reader.readAsDataURL(file);
}

// The bottom input bar: a multi-line textarea with Enter-to-send and
// Shift+Enter for a newline (spec user story 21), plus the send / stop buttons
// (running disables send and enables stop).
//
// While a turn runs the same buffer feeds the **steering** / **follow-up**
// queues instead of being rejected (ADR-0033 D3, ticket 05): Enter (or the
// `Steer` button) queues text the model reads before its next request, and
// Cmd/Ctrl+Enter (or `Follow-up`) queues text it answers once it would stop.
// The host owns the resulting list and publishes it back, so the strip above
// the box always shows what is still pending; `Withdraw` hands the text back
// to the buffer. The buffer itself is owned by `App` — that is what lets a stop
// or a withdrawal refill it instead of losing what was queued.
//
// Typing a leading `/` token opens the Completion popup above the box — the
// same fuzzy, best-first Commands + Skills list the TUI shows, fetched per
// keystroke from the host `complete` IPC (ADR-0026). `↑`/`↓` move the selection
// (auto-tracking the top match while typing, sticky by value after a manual
// move — ADR-0005); `Tab` — and `Enter` while the popup is open — Commit to
// buffer (write the spelling with a trailing space, no submit); `Esc` closes the
// popup leaving the buffer intact; a committed, recognised token shows as a
// Command chip; `Shift+Enter` still inserts a newline; `Enter` with the popup
// closed submits. On submit the effect-mapped Commands (the shared
// INTERCEPTED_COMMANDS set) fire their GUI actions instead of starting a model
// turn — while a turn runs, the buffer is model text and no Command is
// intercepted.

export function InputBox({
  running,
  text,
  onChange,
  onSend,
  onFollowUp,
  onStop,
  pending,
  onWithdraw,
  disabled,
  onNewSession,
  onCompact,
  onUsage,
  onExit,
  onHelp,
  attachments,
  onAddAttachment,
  onRemoveAttachment,
}: {
  running: boolean;
  /** The composer buffer, owned by `App` so a withdrawal can refill it. */
  text: string;
  onChange: (text: string) => void;
  /** Submit: starts a prompt when idle, queues a steering message when not. */
  onSend: (text: string) => void;
  /** Queue a follow-up for the running turn (answered once it would stop). */
  onFollowUp: (text: string) => void;
  onStop: () => void;
  /** Text queued and not yet delivered, as the host last published it. */
  pending: PendingMessages;
  onWithdraw: () => void;
  disabled: boolean;
  onNewSession: () => void;
  onCompact: () => void;
  onUsage: () => void;
  onExit: () => void;
  onHelp: () => void;
  /** Images queued for the next send, owned by `App` (ticket 06). */
  attachments: Attachment[];
  onAddAttachment: (item: NewAttachment) => void;
  onRemoveAttachment: (id: string) => void;
}) {
  const [candidates, setCandidates] = useState<CompletionItem[]>([]);
  const [dismissedToken, setDismissedToken] = useState<string | null>(null);
  const [selectedValue, setSelectedValue] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const mirrorRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  // The leading `/` token: the first run of non-whitespace, but only when the
  // buffer starts with `/`. An empty string means no completion context.
  const token = useMemo(() => {
    const ws = text.search(/\s/);
    const first = ws === -1 ? text : text.slice(0, ws);
    return first.startsWith("/") ? first : "";
  }, [text]);

  // Fetch candidates per keystroke while a `/` token is being typed.
  useEffect(() => {
    if (!token) {
      setCandidates([]);
      return;
    }
    let active = true;
    api
      .complete(token)
      .then((items) => {
        if (active) setCandidates(items);
      })
      .catch(() => {
        if (active) setCandidates([]);
      });
    return () => {
      active = false;
    };
  }, [token]);

  // The popup is open only while actively typing the token (no trailing
  // whitespace yet) and it has not been dismissed for this exact token.
  const typingToken = text === token;
  const dismissed = dismissedToken !== null && dismissedToken === token;
  const popupOpen =
    !!token && typingToken && !dismissed && candidates.length > 0 && !running && !disabled;

  // Auto-track the top match, or keep the manual pick sticky by value until it
  // is filtered out (ADR-0005).
  const trackedIndex = useMemo(() => {
    if (selectedValue) {
      const idx = candidates.findIndex((c) => c.value === selectedValue);
      if (idx >= 0) return idx;
    }
    return 0;
  }, [candidates, selectedValue]);

  // The Command chip: a recognised, committed token, emphasised *inline* in the
  // input via a highlight mirror behind the (transparent-text) textarea — the
  // same teal/amber reading as the Transcript chip. It shows only while the
  // popup is closed and the token is an exact candidate spelling; the buffer
  // stays plain editable text.
  const chip = useMemo(() => {
    if (!token || popupOpen) return null;
    const match = candidates.find((c) => c.value === token);
    return match
      ? {
          value: match.value,
          description: match.description,
          category: chipCategoryForCommitted(match.value),
        }
      : null;
  }, [token, popupOpen, candidates]);

  // Focus the input on mount and whenever the send path re-enables after a
  // turn, so the user can keep typing without clicking (ticket 07).
  useEffect(() => {
    ref.current?.focus();
  }, [running, disabled]);

  const reset = useCallback(() => {
    onChange("");
    setCandidates([]);
    setSelectedValue(null);
    setDismissedToken(null);
  }, [onChange]);

  // Commit the selected candidate into the buffer with a trailing space,
  // without submitting, so an argument can follow. Only fires while the popup
  // is open (the buffer is exactly the token), so any trailing text is empty.
  const commit = useCallback(
    (item: CompletionItem) => {
      onChange(`${item.value} `);
      setSelectedValue(null);
      setDismissedToken(null);
      requestAnimationFrame(() => ref.current?.focus());
    },
    [onChange],
  );

  function move(delta: number): void {
    if (candidates.length === 0) return;
    const next = (trackedIndex + delta + candidates.length) % candidates.length;
    setSelectedValue(candidates[next].value);
  }

  // Keep the highlight mirror aligned when the textarea scrolls internally.
  function onScroll(e: React.UIEvent<HTMLTextAreaElement>): void {
    if (mirrorRef.current) {
      mirrorRef.current.scrollTop = e.currentTarget.scrollTop;
    }
  }

  // The three image input channels all funnel through readImageFile, so the
  // `image/*` filter and the data: URL encoding live in exactly one place.
  function onPaste(e: React.ClipboardEvent<HTMLTextAreaElement>): void {
    const items = e.clipboardData?.items;
    if (!items) return;
    let pastedImage = false;
    for (const item of Array.from(items)) {
      if (item.kind !== "file" || !item.type.startsWith("image/")) continue;
      const file = item.getAsFile();
      if (!file) continue;
      pastedImage = true;
      readImageFile(file, onAddAttachment);
    }
    // Only swallow a paste that actually carried an image; plain text keeps
    // the textarea's native paste behavior (including mid-turn steering).
    if (pastedImage) e.preventDefault();
  }

  function onFileChange(e: React.ChangeEvent<HTMLInputElement>): void {
    const files = e.target.files;
    if (files) {
      for (const file of Array.from(files)) readImageFile(file, onAddAttachment);
    }
    // Allow re-picking the same file after a preview was removed.
    e.target.value = "";
  }

  function onDrop(e: React.DragEvent<HTMLDivElement>): void {
    const files = e.dataTransfer?.files;
    if (!files || files.length === 0) return;
    e.preventDefault();
    for (const file of Array.from(files)) readImageFile(file, onAddAttachment);
  }

  function submit(mode: "send" | "follow-up"): void {
    const value = text.trim();
    const hasAttachments = attachments.length > 0;
    // Images alone are a valid message: send with an empty text part omitted.
    if ((!value && !hasAttachments) || disabled) return;
    if (mode === "follow-up") {
      if (running && value) onFollowUp(value);
      return;
    }
    // While a turn runs the buffer is model text: `App` routes it to `steer`
    // instead of the single-flight prompt rejection, and no Command is
    // intercepted (a `/new` mid-turn would only error).
    if (running) {
      if (value) onSend(value);
      return;
    }
    const command = value.split(/\s+/)[0].toLowerCase();
    // With attachments queued, a leading `/` is prompt text, not a Command —
    // intercepting here would silently drop the attachments.
    if (value && !hasAttachments && INTERCEPTED_COMMANDS.has(command)) {
      reset();
      if (command === "/new") onNewSession();
      else if (command === "/compact") onCompact();
      else if (command === "/usage") onUsage();
      else if (command === "/exit") onExit();
      else onHelp();
      return;
    }
    // The buffer is cleared by `App` once the host accepted the text, so a
    // rejected submit (a full queue, a disposed host) keeps it here.
    onSend(value);
  }

  function onKeyDown(e: React.KeyboardEvent<HTMLTextAreaElement>): void {
    const composing = e.nativeEvent.isComposing;
    if (e.key === "Enter" && e.shiftKey) return; // newline, always
    if (popupOpen && !composing) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        move(1);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        move(-1);
        return;
      }
      if (e.key === "Tab" || e.key === "Enter") {
        e.preventDefault();
        const item = candidates[trackedIndex];
        if (item) commit(item);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setDismissedToken(token);
        return;
      }
    }
    if (e.key === "Enter" && !composing) {
      e.preventDefault();
      // Cmd/Ctrl+Enter queues a follow-up: the second running-state affordance
      // next to plain Enter's steering message.
      submit(e.metaKey || e.ctrlKey ? "follow-up" : "send");
    }
  }

  const queued = queuedEntries(pending);

  return (
    <div
      className="relative shrink-0 border-t border-slate-200 bg-white px-4 py-3"
      onDragOver={(e) => e.preventDefault()}
      onDrop={onDrop}
    >
      {attachments.length > 0 ? (
        <ul
          aria-label="Attachments"
          className="mx-auto mb-2 flex max-w-3xl flex-wrap gap-2"
        >
          {attachments.map((a) => (
            <li
              key={a.id}
              className="relative overflow-hidden rounded-lg border border-slate-200 bg-slate-50"
            >
              <img src={a.dataUrl} alt={a.name} className="h-16 w-16 object-cover" />
              <button
                type="button"
                aria-label={`Remove ${a.name}`}
                title={`Remove ${a.name}`}
                onClick={() => onRemoveAttachment(a.id)}
                className="absolute right-0 top-0 rounded-bl bg-white/90 px-1 text-xs text-slate-700 hover:bg-white"
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      ) : null}
      {popupOpen ? (
        <div className="absolute bottom-full left-4 right-4 z-10 mb-1 overflow-hidden rounded-lg border border-slate-200 bg-white shadow-lg">
          <ul className="max-h-60 overflow-y-auto py-1" role="listbox" aria-label="Commands">
            {candidates.map((item, i) => (
              <li key={item.value}>
                <button
                  type="button"
                  role="option"
                  aria-selected={i === trackedIndex}
                  onClick={() => commit(item)}
                  className={`flex w-full items-baseline gap-3 px-3 py-1.5 text-left text-sm ${
                    i === trackedIndex ? "bg-indigo-50" : "hover:bg-slate-50"
                  }`}
                >
                  <span className="shrink-0 font-mono text-indigo-700">{item.value}</span>
                  <span className="min-w-0 flex-1 truncate text-xs text-slate-500">
                    {item.description}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {queued.length > 0 ? (
        <div className="mx-auto mb-2 max-w-3xl rounded-lg border border-slate-200 bg-slate-50 px-3 py-2">
          <div className="flex items-center justify-between gap-2 pb-1">
            <span className="text-xs font-medium text-slate-600">
              Queued ({queued.length})
            </span>
            <button
              type="button"
              onClick={onWithdraw}
              className="text-xs font-medium text-indigo-700 underline hover:text-indigo-500"
            >
              Withdraw
            </button>
          </div>
          <ul aria-label="Queued messages" className="space-y-1">
            {queued.map((entry, index) => (
              <li
                key={`${entry.kind}-${index}`}
                className="flex items-baseline gap-2 text-xs text-slate-700"
              >
                <span
                  className={`shrink-0 rounded px-1 py-0.5 font-mono text-[10px] ring-1 ring-inset ${
                    entry.kind === "steer"
                      ? "bg-indigo-50 text-indigo-700 ring-indigo-200"
                      : "bg-amber-50 text-amber-700 ring-amber-200"
                  }`}
                >
                  {entry.kind}
                </span>
                <span className="min-w-0 flex-1 whitespace-pre-wrap break-words">
                  {entry.text}
                </span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <div className="mx-auto flex max-w-3xl items-end gap-2">
        <input
          ref={fileInputRef}
          type="file"
          accept="image/*"
          multiple
          className="hidden"
          aria-label="Image files"
          onChange={onFileChange}
        />
        <button
          type="button"
          onClick={() => fileInputRef.current?.click()}
          disabled={disabled}
          title="Attach images"
          aria-label="Attach images"
          className="rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm font-medium text-slate-700 shadow-sm hover:bg-slate-50 disabled:opacity-40"
        >
          Attach
        </button>
        <div className="relative flex-1 overflow-hidden rounded-lg border border-slate-200 bg-white shadow-sm focus-within:border-indigo-300 focus-within:ring-2 focus-within:ring-indigo-100">
          {/* Highlight mirror: identical metrics to the textarea, sitting behind
              its transparent text so the recognised leading token reads as a
              chip inline. The token span adds no horizontal padding, so glyph
              advance (monospace) matches the caret exactly. */}
          <div
            ref={mirrorRef}
            aria-hidden
            className="pointer-events-none absolute inset-0 overflow-hidden whitespace-pre-wrap break-words px-3 py-2 font-mono text-sm leading-relaxed text-slate-800"
          >
            {chip ? (
              <>
                <span
                  className={`rounded ring-1 ring-inset ${CHIP_TONE[chip.category]}`}
                >
                  {chip.value}
                </span>
                {text.slice(chip.value.length)}
              </>
            ) : (
              text
            )}
          </div>
          <textarea
            ref={ref}
            value={text}
            onChange={(e) => onChange(e.target.value)}
            onPaste={onPaste}
            onScroll={onScroll}
            onKeyDown={onKeyDown}
            rows={1}
            placeholder={
              running
                ? "Type to steer the running turn… (Enter to steer, Cmd+Enter to queue a follow-up)"
                : "Type a prompt… (/ for commands, Enter to send, Shift+Enter for a newline)"
            }
            disabled={disabled}
            className="relative z-10 block max-h-48 min-h-10 w-full resize-none overflow-y-auto bg-transparent px-3 py-2 font-mono text-sm leading-relaxed text-transparent caret-slate-800 shadow-sm outline-none placeholder:font-sans placeholder:text-slate-400 disabled:opacity-50"
          />
        </div>
        {running ? (
          <>
            <button
              type="button"
              onClick={() => submit("follow-up")}
              disabled={!text.trim()}
              title="Queue a follow-up: answered once the agent would stop, in the same turn"
              className="rounded-lg border border-slate-200 bg-white px-3 py-2 text-sm font-medium text-slate-700 shadow-sm hover:bg-slate-50 disabled:opacity-40"
            >
              Follow-up
            </button>
            <button
              type="button"
              onClick={() => submit("send")}
              disabled={!text.trim()}
              title="Steer: delivered before the model's next request"
              className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white shadow-sm hover:bg-indigo-500 disabled:opacity-40"
            >
              Steer
            </button>
            <button
              type="button"
              onClick={onStop}
              className="rounded-lg border border-red-200 bg-red-50 px-4 py-2 text-sm font-medium text-red-700 hover:bg-red-100"
            >
              Stop
            </button>
          </>
        ) : (
          <button
            type="button"
            onClick={() => submit("send")}
            disabled={disabled || (!text.trim() && attachments.length === 0)}
            className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white shadow-sm hover:bg-indigo-500 disabled:opacity-40"
          >
            Send
          </button>
        )}
      </div>
    </div>
  );
}
