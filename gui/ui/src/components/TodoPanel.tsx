// The standalone Todo panel (ADR-0032, GLOSSARY "Todo panel"): a bordered
// panel above the Cards, data-independent. The list arrives with the Session
// snapshot, not through the Card generator: it registers no Card kind, never
// enters the cards array, and is unaffected by LRU / regeneration / the
// three-card cap (ADR-0030 D1/D2/D4). Click the header to fold; the fold
// keeps the `done/total` progress visible.

import type { Todo } from "../types";
import { TODO_MARK, todoWindow } from "../todo";

export function TodoPanel({
  todos,
  collapsed,
  onToggle,
}: {
  todos: Todo[];
  collapsed: boolean;
  onToggle: () => void;
}) {
  // Empty state: the whole card is hidden and takes no space.
  if (todos.length === 0) return null;

  const { rows, hiddenBefore, hiddenAfter, total, done } = todoWindow(todos);
  const clipped = hiddenBefore + hiddenAfter > 0;
  const range = clipped
    ? ` · rows ${hiddenBefore + 1}–${hiddenBefore + rows.length}/${total}`
    : "";

  return (
    <section
      aria-label="Todo"
      data-todo-total={total}
      className="mx-3 mt-3 shrink-0 rounded-lg border border-slate-200 bg-white shadow-sm"
    >
      <button
        type="button"
        aria-label={collapsed ? "Expand todo" : "Collapse todo"}
        aria-expanded={!collapsed}
        onClick={onToggle}
        className="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-left hover:bg-slate-50"
      >
        <span className="flex-1 text-xs font-semibold uppercase tracking-wide text-slate-500">
          Todo
        </span>
        <span className="font-mono text-xs text-slate-400">
          {done}/{total}
          {range}
        </span>
        <span aria-hidden="true" className="text-slate-400">
          {collapsed ? "‹" : "›"}
        </span>
      </button>
      {collapsed ? null : (
        <ul className="space-y-1 border-t border-slate-100 px-3 py-2">
          {rows.map((todo) => (
            <li
              key={todo.id}
              data-todo-id={todo.id}
              data-todo-status={todo.status}
              className="flex items-start gap-2 text-xs leading-5"
            >
              {/* Plain text, never a form control and never the Markdown
                  renderer: `- [*]` is not GFM and must survive verbatim. */}
              <span className="shrink-0 select-none font-mono text-slate-400">
                {TODO_MARK[todo.status]}
              </span>
              <span
                className={
                  todo.status === "completed"
                    ? "text-slate-400 line-through"
                    : todo.status === "in_progress"
                      ? "font-medium text-slate-900"
                      : "text-slate-700"
                }
              >
                {todo.id}. {todo.title}
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
