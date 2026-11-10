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
import type { GuiWireEvent, SessionSnapshot, Todo, TokenUsage } from "./types";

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

function snapshot(value: TokenUsage, percent = 0): SessionSnapshot {
  return {
    id: "s1",
    title: null,
    model: "gpt",
    context: { percent, window: 200_000 },
    messages: [],
    usage: value,
    warning: null,
    todos: [],
  };
}

function snapshotWithTodos(todos: Todo[]): SessionSnapshot {
  return { ...snapshot(usage(0, 0)), todos };
}

// The queue callback the host streams events on; captured from the Compact
// button, which is the shortest path to `api.compactNow(onEvent)`.
let emit: ((event: GuiWireEvent) => void) | null = null;
// The Card channel's callback, captured from the mount-time subscription.
let emitCard: ((event: CardEvent) => void) | null = null;

beforeEach(() => {
  emit = null;
  emitCard = null;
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
  fireEvent.click(screen.getByRole("button", { name: "Compact" }));
  await waitFor(() => expect(emit).not.toBeNull());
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
  const oldTodo: Todo = { id: 1, title: "old session", status: "pending" };

  it("renders the Todo list the host put in the mount snapshot", async () => {
    host.getSession.mockResolvedValue(snapshotWithTodos([oldTodo]));
    await mountApp();
    expect(screen.getByText("1. old session")).toBeTruthy();
    expect(screen.getByText("0/1")).toBeTruthy();
  });

  it("replaces the Todo list from a snapshot refreshed by `compacted`", async () => {
    host.getSession.mockResolvedValue(snapshotWithTodos([oldTodo]));
    await mountApp();
    host.getSession.mockResolvedValue(
      snapshotWithTodos([
        { id: 7, title: "after compaction", status: "completed" },
      ]),
    );

    act(() => emit?.({ kind: "compacted", before: 100, after: 50 }));

    await waitFor(() =>
      expect(screen.getByText("7. after compaction")).toBeTruthy(),
    );
    expect(screen.queryByText("1. old session")).toBeNull();
    expect(screen.getByText("1/1")).toBeTruthy();
  });

  it("hides the previous session's Todo list on a new session", async () => {
    host.getSession.mockResolvedValue(snapshotWithTodos([oldTodo]));
    await mountApp();
    host.getSession.mockResolvedValue(snapshotWithTodos([]));

    fireEvent.click(screen.getByRole("button", { name: "New session" }));

    await waitFor(() =>
      expect(screen.queryByText("1. old session")).toBeNull(),
    );
    expect(screen.queryByRole("region", { name: "Todo" })).toBeNull();
  });

  it("shows the resumed session's Todo list instead of the old one", async () => {
    host.getSession.mockResolvedValue(snapshotWithTodos([oldTodo]));
    host.listSessions.mockResolvedValue([
      { id: "s2", title: "other session", modified: 1, messages: 1 },
    ]);
    await mountApp();
    expect(screen.getByText("1. old session")).toBeTruthy();
    host.getSession.mockResolvedValue(
      snapshotWithTodos([
        { id: 9, title: "resumed session", status: "in_progress" },
      ]),
    );

    fireEvent.click(screen.getByText("other session"));

    await waitFor(() =>
      expect(screen.getByText("9. resumed session")).toBeTruthy(),
    );
    expect(screen.queryByText("1. old session")).toBeNull();
  });
});
