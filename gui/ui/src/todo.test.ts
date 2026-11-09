// Table-driven mirror of the Rust `window_start` cases. The two front ends
// never call each other, so the shared contract is locked by the same cases
// on both sides (ADR-0032).

import { describe, expect, it } from "vitest";
import { TODO_MARK, TODO_WINDOW, todoWindow } from "./todo";
import type { Todo, TodoStatus } from "./types";

function list(count: number, status: TodoStatus = "pending"): Todo[] {
  return Array.from({ length: count }, (_, index) => ({
    id: index + 1,
    title: `task ${index + 1}`,
    status,
  }));
}

describe("TODO_MARK", () => {
  it("uses the three literal checklist markers", () => {
    expect(TODO_MARK).toEqual({
      pending: "- [ ]",
      in_progress: "- [*]",
      completed: "- [x]",
    });
    expect(TODO_WINDOW).toBe(5);
  });
});

describe("todoWindow", () => {
  it("is empty for an empty Todo list", () => {
    expect(todoWindow([])).toEqual({
      rows: [],
      hiddenBefore: 0,
      hiddenAfter: 0,
      total: 0,
      done: 0,
    });
  });

  it("does not scroll a list that already fits", () => {
    const todos = list(3);
    const window = todoWindow(todos);
    expect(window.rows.map((row) => row.id)).toEqual([1, 2, 3]);
    expect(window.hiddenBefore).toBe(0);
    expect(window.hiddenAfter).toBe(0);
  });

  it("shows the last five when nothing is in progress", () => {
    const window = todoWindow(list(9));
    expect(window.rows.map((row) => row.id)).toEqual([5, 6, 7, 8, 9]);
    expect(window.hiddenBefore).toBe(4);
    expect(window.hiddenAfter).toBe(0);
    expect(window.total).toBe(9);
  });

  it("anchors on the first in_progress with one row before it", () => {
    const todos = list(9);
    todos[2] = { ...todos[2], status: "in_progress" };
    const window = todoWindow(todos);
    expect(window.rows.map((row) => row.id)).toEqual([2, 3, 4, 5, 6]);
    expect(window.rows.some((row) => row.status === "in_progress")).toBe(true);
  });

  it("clamps the anchor to the tail but keeps in_progress visible", () => {
    const todos = list(9);
    todos[6] = { ...todos[6], status: "in_progress" };
    const window = todoWindow(todos);
    expect(window.rows.map((row) => row.id)).toEqual([5, 6, 7, 8, 9]);
    expect(window.rows[2].status).toBe("in_progress");
  });

  it("keeps two in_progress rows visible when their span fits", () => {
    const todos = list(9);
    todos[1] = { ...todos[1], status: "in_progress" };
    todos[5] = { ...todos[5], status: "in_progress" };
    const window = todoWindow(todos);
    expect(window.rows.map((row) => row.id)).toEqual([2, 3, 4, 5, 6]);
    expect(
      window.rows.filter((row) => row.status === "in_progress").map((row) => row.id),
    ).toEqual([2, 6]);
  });

  it("shows the first five when in_progress exceeds five", () => {
    const window = todoWindow(list(8, "in_progress"));
    expect(window.rows.map((row) => row.id)).toEqual([1, 2, 3, 4, 5]);
    expect(window.hiddenAfter).toBe(3);
  });

  it("counts done across the whole list, not just the visible rows", () => {
    const todos = list(9);
    todos[0] = { ...todos[0], status: "completed" };
    todos[1] = { ...todos[1], status: "completed" };
    expect(todoWindow(todos).done).toBe(2);
  });
});
