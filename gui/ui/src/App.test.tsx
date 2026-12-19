// @vitest-environment jsdom
// Wiring assertions for the resident Usage HUD in <App>: which host event
// recalibrates the cumulative total from a snapshot, and that a snapshot which
// lands after a newer local delta never rolls the total back (spec
// .scratch/gui-usage-hud, ADR-0029 D5). Events are pushed through the very
// callback the host streams them on, so the queue/flush path is exercised.
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "./App";
import type { CardEvent, CardSnapshot } from "./cards";
import type {
  GuiQueueEvent,
  GuiWireEvent,
  PendingMessages,
  SessionSnapshot,
  TodoProjection,
  TodoProjectionRow,
  TodoStatus,
  TokenUsage,
} from "./types";

// The host seam is stubbed wholesale: these tests hand-drive the wire events,
// so nothing here needs a Tauri runtime.
const host = vi.hoisted(() => ({
  newSession: vi.fn(),
  resumeSession: vi.fn(),
  deleteSession: vi.fn(),
  listSessions: vi.fn(),
  getSession: vi.fn(),
  complete: vi.fn(),
  cancel: vi.fn(),
  getSettings: vi.fn(),
  setSettings: vi.fn(),
  prompt: vi.fn(),
  chat: vi.fn(),
  steer: vi.fn(),
  followUp: vi.fn(),
  clearPending: vi.fn(),
  subscribeQueue: vi.fn(),
  compactNow: vi.fn(),
  subscribeCards: vi.fn(),
  regenerateCards: vi.fn(),
}));

vi.mock("./api", () => ({
  api: host,
  errorMessage: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ close: () => Promise.resolve() }),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

function usage(prompt: number, completion: number, cached = 0): TokenUsage {
  return {
    prompt_tokens: prompt,
    completion_tokens: completion,
    total_tokens: prompt + completion,
    prompt_tokens_details: {
      cached_tokens: cached,
      cache_creation_input_tokens: 0,
    },
  };
}

const EMPTY_TODO_PROJECTION: TodoProjection = { rows: [], total: 0, done: 0 };

// A hand-built projection: the DOM tests feed finished rows, never a window.
function todoRow(id: number, status: TodoStatus, title: string): TodoProjectionRow {
  const mark =
    status === "pending" ? "- [ ]" : status === "in_progress" ? "- [*]" : "- [x]";
  return { id, title, mark, status };
}

function projection(rows: TodoProjectionRow[]): TodoProjection {
  return {
    rows,
    total: rows.length,
    done: rows.filter((row) => row.status === "completed").length,
  };
}

function snapshot(value: TokenUsage, percent = 0): SessionSnapshot {
  return {
    id: "s1",
    title: null,
    model: "gpt",
    context: { percent, window: 200_000 },
    messages: [],
    usage: value,
    warning: null,
    todos: EMPTY_TODO_PROJECTION,
  };
}

function snapshotWithRows(rows: TodoProjectionRow[]): SessionSnapshot {
  return { ...snapshot(usage(0, 0)), todos: projection(rows) };
}

// The queue callback the host streams events on; captured from the Compact
// button, which is the shortest path to `api.compactNow(onEvent)`.
let emit: ((event: GuiWireEvent) => void) | null = null;
// The Card channel's callback, captured from the mount-time subscription.
let emitCard: ((event: CardEvent) => void) | null = null;
// The queue channel's callback, likewise captured from its mount subscription.
let emitQueue: ((event: GuiQueueEvent) => void) | null = null;

function pendingMessages(
  steering: string[] = [],
  followUp: string[] = [],
): PendingMessages {
  return { steering, follow_up: followUp };
}

beforeEach(() => {
  emit = null;
  emitCard = null;
  emitQueue = null;
  for (const fn of Object.values(host)) fn.mockReset();
  host.getSession.mockResolvedValue(snapshot(usage(0, 0)));
  host.listSessions.mockResolvedValue([]);
  host.complete.mockResolvedValue([]);
  host.subscribeCards.mockImplementation(
    (onEvent: (event: CardEvent) => void) => {
      emitCard = onEvent;
      return Promise.resolve([] as CardSnapshot[]);
    },
  );
  host.cancel.mockResolvedValue(pendingMessages());
  host.clearPending.mockResolvedValue(pendingMessages());
  host.subscribeQueue.mockImplementation(
    (onEvent: (event: GuiQueueEvent) => void) => {
      emitQueue = onEvent;
      return Promise.resolve(pendingMessages());
    },
  );
  host.compactNow.mockImplementation(
    (onEvent: (event: GuiWireEvent) => void) => {
      emit = onEvent;
      return Promise.resolve();
    },
  );
  // jsdom has no frame clock; run the flush inline so each batch lands inside
  // the `act` that emitted it.
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    cb(0);
    return 0;
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

async function mountApp(): Promise<void> {
  render(<App />);
  await waitFor(() => expect(host.getSession).toHaveBeenCalledTimes(1));
  await waitFor(() => expect(emitCard).not.toBeNull());
  await waitFor(() => expect(emitQueue).not.toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "Compact" }));
  await waitFor(() => expect(emit).not.toBeNull());
}

// The default rAF stub flushes inline, so every event is its own batch. These
// tests hold the frames back to drive one real multi-event batch at a time.
function holdFlushes(): () => void {
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    frames.push(cb);
    return frames.length;
  });
  return () => {
    act(() => {
      for (const cb of frames.splice(0)) cb(0);
    });
  };
}

function assistantMessage(): GuiWireEvent {
  return {
    kind: "message",
    message: { kind: "llm", role: "assistant", parts: [] },
    usage: null,
  };
}

describe("Usage HUD recalibration", () => {
  it("refreshes the snapshot when a batch carries `compacted`", async () => {
    await mountApp();
    host.getSession.mockResolvedValue(snapshot(usage(1_500, 200), 4.5));

    act(() => emit?.({ kind: "compacted", before: 1_500, after: 300 }));

    await waitFor(() => expect(screen.getByText("↑1.5k")).toBeTruthy());
    expect(screen.getByText("↓200")).toBeTruthy();
    expect(screen.getByText("4.5%/200k")).toBeTruthy();
  });

  it("keeps a newer local total when an older snapshot lands late", async () => {
    await mountApp();

    // The `message` batch asks for a snapshot; hold the answer back so the
    // following `usage` event is folded into the total first.
    let answer: ((value: SessionSnapshot) => void) | null = null;
    host.getSession.mockImplementationOnce(
      () =>
        new Promise<SessionSnapshot>((resolve) => {
          answer = resolve;
        }),
    );
    act(() =>
      emit?.({
        kind: "message",
        message: { kind: "llm", role: "assistant", parts: [] },
        usage: null,
      }),
    );
    await waitFor(() => expect(host.getSession).toHaveBeenCalledTimes(2));

    act(() => emit?.({ kind: "usage", usage: usage(120, 12) }));
    expect(screen.getByText("↑120")).toBeTruthy();

    // The stale snapshot predates the delta and must be ignored.
    await act(async () => {
      answer?.(snapshot(usage(0, 0)));
    });
    expect(screen.getByText("↑120")).toBeTruthy();
    expect(screen.getByText("↓12")).toBeTruthy();
  });
});

describe("Card view", () => {
  const spec = {
    root: "root",
    elements: {
      root: { type: "Card", props: { title: "Result" }, children: ["body"] },
      body: { type: "Text", props: { content: "The turn is done." }, children: [] },
    },
  };

  it("grows a Card from the channel's begin / op / end events", async () => {
    await mountApp();
    act(() => emitCard?.({ kind: "card_begin", card_id: "result" }));
    expect(
      screen.getByRole("progressbar", { name: "Card generation progress" }),
    ).toBeTruthy();

    act(() =>
      emitCard?.({
        kind: "card_op",
        card_id: "result",
        op: `${JSON.stringify({ op: "add", path: "/root", value: "root" })}\n${JSON.stringify({
          op: "add",
          path: "/elements/root",
          value: { type: "Card", props: { title: "Result" }, children: [] },
        })}\n`,
      }),
    );
    // A later fragment grows the Card: the body lands first, then the root
    // points at it, so the tree never references a missing element.
    act(() =>
      emitCard?.({
        kind: "card_op",
        card_id: "result",
        op: `${JSON.stringify({ op: "add", path: "/elements/body", value: spec.elements.body })}\n${JSON.stringify(
          { op: "replace", path: "/elements/root/children", value: ["body"] },
        )}\n`,
      }),
    );
    act(() => emitCard?.({ kind: "card_end", card_id: "result", ok: true }));

    await waitFor(() => expect(screen.getByText("The turn is done.")).toBeTruthy());
    expect(screen.queryByRole("progressbar", { name: "Card generation progress" })).toBeNull();
  });

  it("restores the Cards the host's snapshot carries on subscribe", async () => {
    host.subscribeCards.mockImplementation(
      (onEvent: (event: CardEvent) => void) => {
        emitCard = onEvent;
        return Promise.resolve([
          { id: "result", kind: "result", spec, updated: 1 } as CardSnapshot,
        ]);
      },
    );
    await mountApp();
    await waitFor(() => expect(screen.getByText("The turn is done.")).toBeTruthy());
  });

  it("keeps a rejected generation inside the panel", async () => {
    host.regenerateCards.mockRejectedValue(new Error("card generation already running"));
    await mountApp();
    fireEvent.click(screen.getByRole("button", { name: "Generate cards" }));
    await waitFor(() =>
      expect(screen.getByText("Card generation is already running.")).toBeTruthy(),
    );
    // The conversation's banner never learns about a Card failure (D8).
    expect(screen.queryByText("card generation already running")).toBeNull();
  });
});

// The Todo list rides the Session snapshot (ADR-0032 D5): these exercise the
// App-level wiring, not just the panel's props (ticket 04).
describe("Todo panel from the Session snapshot", () => {
  const oldRow = todoRow(1, "pending", "old session");

  it("renders the Todo projection the host put in the mount snapshot", async () => {
    host.getSession.mockResolvedValue(snapshotWithRows([oldRow]));
    await mountApp();
    expect(screen.getByText("1. old session")).toBeTruthy();
    expect(screen.getByText("0/1")).toBeTruthy();
  });

  it("replaces the Todo projection from a snapshot refreshed by `compacted`", async () => {
    host.getSession.mockResolvedValue(snapshotWithRows([oldRow]));
    await mountApp();
    host.getSession.mockResolvedValue(
      snapshotWithRows([todoRow(7, "completed", "after compaction")]),
    );

    act(() => emit?.({ kind: "compacted", before: 100, after: 50 }));

    await waitFor(() =>
      expect(screen.getByText("7. after compaction")).toBeTruthy(),
    );
    expect(screen.queryByText("1. old session")).toBeNull();
    expect(screen.getByText("1/1")).toBeTruthy();
  });

  it("hides the previous session's Todo projection on a new session", async () => {
    host.getSession.mockResolvedValue(snapshotWithRows([oldRow]));
    await mountApp();
    host.getSession.mockResolvedValue(snapshotWithRows([]));

    fireEvent.click(screen.getByRole("button", { name: "New session" }));

    await waitFor(() =>
      expect(screen.queryByText("1. old session")).toBeNull(),
    );
    expect(screen.queryByRole("region", { name: "Todo" })).toBeNull();
  });

  it("shows the resumed session's Todo projection instead of the old one", async () => {
    host.getSession.mockResolvedValue(snapshotWithRows([oldRow]));
    host.listSessions.mockResolvedValue([
      { id: "s2", title: "other session", modified: 1, messages: 1 },
    ]);
    await mountApp();
    expect(screen.getByText("1. old session")).toBeTruthy();
    host.getSession.mockResolvedValue(
      snapshotWithRows([todoRow(9, "in_progress", "resumed session")]),
    );

    fireEvent.click(screen.getByText("other session"));

    await waitFor(() =>
      expect(screen.getByText("9. resumed session")).toBeTruthy(),
    );
    expect(screen.queryByText("1. old session")).toBeNull();
  });

  it("refreshes when a batch ends in a non-message event", async () => {
    await mountApp();
    const flush = holdFlushes();
    host.getSession.mockResolvedValue(
      snapshotWithRows([todoRow(5, "pending", "after the batch")]),
    );

    act(() => {
      emit?.(assistantMessage());
      emit?.({ kind: "usage", usage: usage(1, 1) });
    });
    flush();

    await waitFor(() =>
      expect(screen.getByText("5. after the batch")).toBeTruthy(),
    );
    expect(host.getSession).toHaveBeenCalledTimes(2);
  });

  it("keeps `turn_finished` as a refresh trigger", async () => {
    await mountApp();
    const flush = holdFlushes();
    host.getSession.mockResolvedValue(
      snapshotWithRows([todoRow(6, "in_progress", "after the turn")]),
    );

    act(() => {
      emit?.({ kind: "text", text: "partial" });
      emit?.({ kind: "turn_finished", stop_reason: "completed" });
    });
    flush();

    await waitFor(() =>
      expect(screen.getByText("6. after the turn")).toBeTruthy(),
    );
  });

  it("ignores a late older snapshot after a newer one wrote the panel", async () => {
    await mountApp();
    const flush = holdFlushes();
    let resolveOlder: ((value: SessionSnapshot) => void) | null = null;
    let resolveNewer: ((value: SessionSnapshot) => void) | null = null;
    host.getSession
      .mockImplementationOnce(
        () =>
          new Promise<SessionSnapshot>((resolve) => {
            resolveOlder = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<SessionSnapshot>((resolve) => {
            resolveNewer = resolve;
          }),
      );

    act(() => emit?.(assistantMessage()));
    flush();
    await waitFor(() => expect(host.getSession).toHaveBeenCalledTimes(2));

    act(() => emit?.({ kind: "turn_finished", stop_reason: "completed" }));
    flush();
    await waitFor(() => expect(host.getSession).toHaveBeenCalledTimes(3));

    await act(async () => {
      resolveNewer?.(
        snapshotWithRows([todoRow(2, "completed", "newer snapshot")]),
      );
    });
    await waitFor(() =>
      expect(screen.getByText("2. newer snapshot")).toBeTruthy(),
    );

    await act(async () => {
      resolveOlder?.(
        snapshotWithRows([todoRow(1, "pending", "stale snapshot")]),
      );
    });
    expect(screen.getByText("2. newer snapshot")).toBeTruthy();
    expect(screen.queryByText("1. stale snapshot")).toBeNull();
  });
});

// Ticket 05: every send goes through the host's chat entry (text-only sends
// carry one text part, so their behavior stays equivalent to `prompt`).
describe("Chat entry from the composer", () => {
  it("sends a text-only message as one text part through api.chat", async () => {
    await mountApp();
    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "hello chat" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(host.chat).toHaveBeenCalledWith(
        [{ type: "text", text: "hello chat" }],
        expect.any(Function),
      ),
    );
    expect(host.prompt).not.toHaveBeenCalled();
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("");
  });
});

// Ticket 05: the composer's entry points into the steering / follow-up queues
// (ADR-0033 D3/D5). These drive the real <App> wiring — the composer's props,
// the submit routing and the queue channel — not just the reducer.
describe("Steering and follow-up from the composer", () => {
  function composer(): HTMLTextAreaElement {
    return screen.getByRole("textbox") as HTMLTextAreaElement;
  }

  // Start a turn through the composer: `chat` resolves immediately but the
  // turn stays running until the host sends `turn_finished` / `error`.
  async function startTurn(text = "first question"): Promise<void> {
    fireEvent.change(composer(), { target: { value: text } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(host.chat).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: "Steer" })).toBeTruthy();
  }

  it("routes a submit while a turn runs to steering, not to a second chat", async () => {
    await mountApp();
    await startTurn();
    // Accepted text leaves the composer once the host took it.
    expect(composer().value).toBe("");

    fireEvent.change(composer(), { target: { value: "also check the tests" } });
    fireEvent.click(screen.getByRole("button", { name: "Steer" }));

    await waitFor(() =>
      expect(host.steer).toHaveBeenCalledWith("also check the tests"),
    );
    expect(host.chat).toHaveBeenCalledTimes(1);
    expect(composer().value).toBe("");
  });

  it("queues a follow-up from the button and from Cmd+Enter", async () => {
    await mountApp();
    await startTurn();

    fireEvent.change(composer(), { target: { value: "and the changelog" } });
    fireEvent.click(screen.getByRole("button", { name: "Follow-up" }));
    await waitFor(() =>
      expect(host.followUp).toHaveBeenCalledWith("and the changelog"),
    );

    fireEvent.change(composer(), { target: { value: "then the tests" } });
    fireEvent.keyDown(composer(), { key: "Enter", metaKey: true });
    await waitFor(() =>
      expect(host.followUp).toHaveBeenCalledWith("then the tests"),
    );
    // Plain Enter steers instead.
    fireEvent.change(composer(), { target: { value: "and stop editing" } });
    fireEvent.keyDown(composer(), { key: "Enter" });
    await waitFor(() =>
      expect(host.steer).toHaveBeenCalledWith("and stop editing"),
    );
  });

  it("keeps the text in the composer and surfaces a full-queue error", async () => {
    host.steer.mockRejectedValue(
      new Error("user message queue is full (capacity 64)"),
    );
    await mountApp();
    await startTurn();

    fireEvent.change(composer(), { target: { value: "one too many" } });
    fireEvent.click(screen.getByRole("button", { name: "Steer" }));

    await waitFor(() =>
      expect(screen.getByText(/capacity 64/)).toBeTruthy(),
    );
    // Nothing is silently dropped: the rejected text is still editable.
    expect(composer().value).toBe("one too many");
  });

  it("shows the pending list the host publishes and withdraws it into the composer", async () => {
    await mountApp();
    act(() =>
      emitQueue?.({
        kind: "queue",
        steering: ["fix the typo"],
        follow_up: ["then the changelog"],
      }),
    );
    expect(screen.getByText("Queued (2)")).toBeTruthy();
    expect(screen.getByText("fix the typo")).toBeTruthy();
    expect(screen.getByText("then the changelog")).toBeTruthy();

    host.clearPending.mockResolvedValue(
      pendingMessages(["fix the typo"], ["then the changelog"]),
    );
    fireEvent.click(screen.getByRole("button", { name: "Withdraw" }));

    await waitFor(() =>
      expect(composer().value).toBe("fix the typo\n\nthen the changelog"),
    );
    expect(screen.queryByText("Queued (2)")).toBeNull();
  });

  it("returns undelivered text to the composer when the turn is stopped", async () => {
    await mountApp();
    await startTurn();
    act(() =>
      emitQueue?.({ kind: "queue", steering: ["keep me"], follow_up: [] }),
    );
    fireEvent.change(composer(), { target: { value: "half a thought" } });
    host.cancel.mockResolvedValue(pendingMessages(["keep me"]));

    fireEvent.click(screen.getByRole("button", { name: "Stop" }));

    await waitFor(() =>
      expect(composer().value).toBe("keep me\n\nhalf a thought"),
    );
    expect(host.cancel).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Queued (1)")).toBeNull();
  });

  it("empties the queue strip when a delivery arrives", async () => {
    await mountApp();
    act(() =>
      emitQueue?.({ kind: "queue", steering: ["delivered soon"], follow_up: [] }),
    );
    expect(screen.getByText("Queued (1)")).toBeTruthy();
    // The host prunes a delivered entry and publishes the emptied list.
    act(() => emitQueue?.({ kind: "queue", steering: [], follow_up: [] }));
    expect(screen.queryByText("Queued (1)")).toBeNull();
  });
});

// Ticket 06: the App owns attachment state and assembles the chat parts. Drive
// images in through the real file-picker channel so the data: URL the test
// asserts is the one the preview actually rendered, not a re-computation.
describe("Image attachments in the send path", () => {
  async function attach(
    name: string,
    type = "image/png",
    body = "image-bytes",
  ): Promise<string> {
    const input = document.querySelector(
      'input[type="file"]',
    ) as HTMLInputElement;
    await act(async () => {
      fireEvent.change(input, { target: { files: [new File([body], name, { type })] } });
    });
    await waitFor(() => expect(screen.getByRole("img", { name })).toBeTruthy());
    return (screen.getByRole("img", { name }) as HTMLImageElement).getAttribute(
      "src",
    ) as string;
  }

  it("sends text first, then images in attachment order", async () => {
    await mountApp();
    const first = await attach("one.png", "image/png", "AAA");
    const second = await attach("two.png", "image/png", "BBB");
    expect(first).not.toBe(second);

    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "look at these" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(host.chat).toHaveBeenCalledTimes(1));
    expect(host.chat).toHaveBeenCalledWith(
      [
        { type: "text", text: "look at these" },
        { type: "image", data_url: first },
        { type: "image", data_url: second },
      ],
      expect.any(Function),
    );
  });

  it("sends only image parts when the text is empty", async () => {
    await mountApp();
    const src = await attach("only.png");
    const send = screen.getByRole("button", { name: "Send" }) as HTMLButtonElement;
    expect(send.disabled).toBe(false);

    fireEvent.click(send);

    await waitFor(() =>
      expect(host.chat).toHaveBeenCalledWith(
        [{ type: "image", data_url: src }],
        expect.any(Function),
      ),
    );
  });

  it("excludes a removed attachment from the sent parts", async () => {
    await mountApp();
    const keep = await attach("keep.png", "image/png", "KEEP");
    await attach("drop.png", "image/png", "DROP");
    fireEvent.click(screen.getByRole("button", { name: "Remove drop.png" }));
    await waitFor(() =>
      expect(screen.queryByRole("img", { name: "drop.png" })).toBeNull(),
    );

    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(host.chat).toHaveBeenCalledWith(
        [{ type: "image", data_url: keep }],
        expect.any(Function),
      ),
    );
  });

  it("clears the previews once the host accepts the send", async () => {
    await mountApp();
    await attach("gone.png");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(host.chat).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.queryByRole("img", { name: "gone.png" })).toBeNull(),
    );
  });

  it("surfaces a host rejection and keeps the previews for retry", async () => {
    host.chat.mockRejectedValue(new Error("chat rejected by host"));
    await mountApp();
    await attach("retry.png");

    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(screen.getByText("chat rejected by host")).toBeTruthy());
    expect(screen.getByRole("img", { name: "retry.png" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Send" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Steer" })).toBeNull();
  });

  it("keeps single-flight: a submit during a running turn steers, it does not chat again", async () => {
    await mountApp();
    await attach("running.png");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "first" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(host.chat).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("img", { name: "running.png" })).toBeNull();

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "steer me" } });
    fireEvent.click(screen.getByRole("button", { name: "Steer" }));

    await waitFor(() => expect(host.steer).toHaveBeenCalledWith("steer me"));
    expect(host.chat).toHaveBeenCalledTimes(1);
  });
});
