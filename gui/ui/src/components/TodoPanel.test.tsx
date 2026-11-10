// @vitest-environment jsdom
// DOM assertions for the standalone Todo panel (ADR-0032): empty state,
// fold/unfold, the literal markers and a session swap. Every case feeds a
// finished Todo projection; clipping lives at the one Rust derivation seam,
// so no test here recomputes a window.

import { useState } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { TodoPanel } from "./TodoPanel";
import type { TodoProjection, TodoProjectionRow, TodoStatus } from "../types";

afterEach(cleanup);

function row(
  id: number,
  status: TodoStatus,
  title = `task ${id}`,
  mark?: string,
): TodoProjectionRow {
  const literal =
    status === "pending" ? "- [ ]" : status === "in_progress" ? "- [*]" : "- [x]";
  return { id, title, status, mark: mark ?? literal };
}

function rows(count: number, status: TodoStatus = "pending"): TodoProjectionRow[] {
  return Array.from({ length: count }, (_, index) => row(index + 1, status));
}

function projection(
  values: TodoProjectionRow[],
  total = values.length,
  done = values.filter((value) => value.status === "completed").length,
): TodoProjection {
  return { rows: values, total, done };
}

// The fold state is controlled by <App> in production; a tiny harness keeps
// the component's own contract testable without mounting the whole app.
function Harness({
  todos,
  initial = false,
}: {
  todos: TodoProjection;
  initial?: boolean;
}) {
  const [collapsed, setCollapsed] = useState(initial);
  return (
    <TodoPanel
      todos={todos}
      collapsed={collapsed}
      onToggle={() => setCollapsed((value) => !value)}
    />
  );
}

describe("TodoPanel", () => {
  it("is fully hidden for an empty Todo projection", () => {
    const { container } = render(<Harness todos={projection([])} />);
    expect(container.innerHTML).toBe("");
    expect(screen.queryByRole("button", { name: /todo/i })).toBeNull();
  });

  it("folds on a header click and keeps done/total visible", () => {
    render(<Harness todos={projection([row(1, "completed"), row(2, "pending")])} />);
    fireEvent.click(screen.getByRole("button", { name: "Collapse todo" }));
    expect(screen.getByRole("button", { name: "Expand todo" })).toBeTruthy();
    expect(screen.getByText("1/2")).toBeTruthy();
    expect(screen.queryByText("1. task 1")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Expand todo" }));
    expect(screen.getByText("1. task 1")).toBeTruthy();
  });

  it("keeps the folded line to done/total without a window range", () => {
    render(<Harness todos={projection(rows(5), 8, 0)} initial />);
    expect(screen.getByText("0/8")).toBeTruthy();
    expect(screen.queryByText(/rows/)).toBeNull();
    expect(screen.queryByRole("listitem")).toBeNull();
    expect(screen.getByRole("region", { name: "Todo" }).getAttribute("data-todo-total")).toBe(
      "8",
    );
  });

  it("paints the literal markers it receives as plain text", () => {
    render(
      <Harness
        todos={projection([
          row(1, "pending"),
          row(2, "in_progress"),
          row(3, "completed"),
        ])}
      />,
    );
    expect(screen.getByText("- [ ]")).toBeTruthy();
    expect(screen.getByText("- [*]")).toBeTruthy();
    expect(screen.getByText("- [x]")).toBeTruthy();
    // The Markdown renderer's downgraded boxes never appear.
    expect(screen.queryByText(/☐|☑/)).toBeNull();
  });

  it("renders the finished rows without inventing a marker", () => {
    render(
      <Harness
        todos={projection([
          row(42, "pending", "from the projection", "- [?]"),
          ...rows(4),
        ])}
      />,
    );
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
    expect(screen.getByText("- [?]")).toBeTruthy();
    expect(screen.getByText("42. from the projection")).toBeTruthy();
  });

  it("refreshes from a new snapshot on a session switch", () => {
    const { rerender } = render(
      <Harness todos={projection([row(1, "pending", "old session")])} />,
    );
    expect(screen.getByText("1. old session")).toBeTruthy();
    rerender(<Harness todos={projection([])} />);
    expect(screen.queryByText("1. old session")).toBeNull();
    rerender(
      <Harness todos={projection([row(7, "completed", "new session")])} />,
    );
    expect(screen.getByText("7. new session")).toBeTruthy();
    expect(screen.queryByText("1. old session")).toBeNull();
  });
});
