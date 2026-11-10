// @vitest-environment jsdom
// DOM assertions for the standalone Todo panel (ADR-0032): empty state,
// fold/unfold, five-row window clipping, the three literal markers (never
// the Markdown renderer's ☐/☑), and a session swap that refreshes the list.

import { useState } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { TodoPanel } from "./TodoPanel";
import type { Todo, TodoStatus } from "../types";

afterEach(cleanup);

function todo(id: number, status: TodoStatus, title = `task ${id}`): Todo {
  return { id, title, status };
}

function list(count: number, status: TodoStatus = "pending"): Todo[] {
  return Array.from({ length: count }, (_, index) => todo(index + 1, status));
}

// The fold state is controlled by <App> in production; a tiny harness keeps
// the component's own contract testable without mounting the whole app.
function Harness({ todos, initial = false }: { todos: Todo[]; initial?: boolean }) {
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
  it("is fully hidden for an empty Todo list", () => {
    const { container } = render(<Harness todos={[]} />);
    expect(container.innerHTML).toBe("");
    expect(screen.queryByRole("button", { name: /todo/i })).toBeNull();
  });

  it("folds on a header click and keeps done/total visible", () => {
    render(<Harness todos={[todo(1, "completed"), todo(2, "pending")]} />);
    fireEvent.click(screen.getByRole("button", { name: "Collapse todo" }));
    expect(screen.getByRole("button", { name: "Expand todo" })).toBeTruthy();
    expect(screen.getByText("1/2")).toBeTruthy();
    expect(screen.queryByText("1. task 1")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Expand todo" }));
    expect(screen.getByText("1. task 1")).toBeTruthy();
  });

  it("keeps the folded line to done/total without a window range", () => {
    render(<Harness todos={list(8)} initial />);
    expect(screen.getByText("0/8")).toBeTruthy();
    expect(screen.queryByText(/rows/)).toBeNull();
    expect(screen.queryByRole("listitem")).toBeNull();
  });

  it("renders all three markers itself as literal text", () => {
    render(
      <Harness
        todos={[
          todo(1, "pending"),
          todo(2, "in_progress"),
          todo(3, "completed"),
        ]}
      />,
    );
    expect(screen.getByText("- [ ]")).toBeTruthy();
    expect(screen.getByText("- [*]")).toBeTruthy();
    expect(screen.getByText("- [x]")).toBeTruthy();
    // The Markdown renderer's downgraded boxes never appear.
    expect(screen.queryByText(/☐|☑/)).toBeNull();
  });

  it("shows at most the last five rows when nothing is in progress", () => {
    render(<Harness todos={list(8)} />);
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
    expect(screen.queryByText("1. task 1")).toBeNull();
    expect(screen.getByText("4. task 4")).toBeTruthy();
    expect(screen.getByText("8. task 8")).toBeTruthy();
    expect(screen.getByRole("region", { name: "Todo" }).getAttribute("data-todo-total")).toBe(
      "8",
    );
  });

  it("anchors the window on an in_progress row", () => {
    const todos = list(9);
    todos[2] = todo(3, "in_progress", "task 3");
    render(<Harness todos={todos} />);
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
    expect(screen.getByText("3. task 3")).toBeTruthy();
    expect(screen.queryByText("9. task 9")).toBeNull();
  });

  it("caps at the first five when in_progress exceeds five", () => {
    render(<Harness todos={list(8, "in_progress")} />);
    expect(screen.getAllByRole("listitem")).toHaveLength(5);
    expect(screen.getByText("1. task 1")).toBeTruthy();
    expect(screen.queryByText("6. task 6")).toBeNull();
  });

  it("refreshes from a new snapshot on a session switch", () => {
    const { rerender } = render(<Harness todos={[todo(1, "pending", "old session")]} />);
    expect(screen.getByText("1. old session")).toBeTruthy();
    rerender(<Harness todos={[]} />);
    expect(screen.queryByText("1. old session")).toBeNull();
    rerender(<Harness todos={[todo(7, "completed", "new session")]} />);
    expect(screen.getByText("7. new session")).toBeTruthy();
    expect(screen.queryByText("1. old session")).toBeNull();
  });
});
