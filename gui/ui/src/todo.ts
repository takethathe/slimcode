// The Todo panel's pure display logic (ADR-0032). The three-state markers
// are rendered HERE, never through the Markdown renderer (ADR-0028 D5
// downgrades GFM task lists to plain text), and the five-row window mirrors
// the Rust `slimcode_core::todo::window_start` case for case.

import type { Todo, TodoStatus } from "./types";

/** Maximum number of Todo rows the expanded panel shows. */
export const TODO_WINDOW = 5;

/** Literal markers, drawn by the panel itself — not GFM, not Markdown. */
export const TODO_MARK: Record<TodoStatus, string> = {
  pending: "- [ ]",
  in_progress: "- [*]",
  completed: "- [x]",
};

export type TodoWindow = {
  rows: Todo[];
  hiddenBefore: number;
  hiddenAfter: number;
  total: number;
  done: number;
};

/**
 * The five-row window:
 *  - no `in_progress`: show the last five;
 *  - `in_progress` present and their span fits: show all of them, with one
 *    row of context above the first;
 *  - `in_progress` span wider than the window: anchor on the first one;
 *  - more than five `in_progress`: show the first five;
 *  - never scroll manually: the window is recomputed on every Todo change.
 */
export function todoWindow(todos: Todo[], size = TODO_WINDOW): TodoWindow {
  const total = todos.length;
  const done = todos.filter((todo) => todo.status === "completed").length;
  if (total === 0 || size === 0) {
    return { rows: [], hiddenBefore: 0, hiddenAfter: 0, total, done };
  }
  const inProgress: number[] = [];
  todos.forEach((todo, index) => {
    if (todo.status === "in_progress") inProgress.push(index);
  });
  let start: number;
  if (total <= size) {
    start = 0;
  } else if (inProgress.length === 0) {
    start = total - size;
  } else if (inProgress.length > size) {
    start = 0;
  } else {
    const first = inProgress[0];
    const last = inProgress[inProgress.length - 1];
    const context = Math.max(0, first - 1);
    start =
      last - first < size
        ? Math.max(context, Math.max(0, last + 1 - size))
        : context;
    start = Math.min(start, total - size);
  }
  const rows = todos.slice(start, start + size);
  return {
    rows,
    hiddenBefore: start,
    hiddenAfter: Math.max(0, total - (start + rows.length)),
    total,
    done,
  };
}
