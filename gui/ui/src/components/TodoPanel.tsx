// The standalone Todo panel (ADR-0032, GLOSSARY "Todo panel"): a bordered
// panel above the Cards, data-independent. The Todo projection arrives with
// the Session snapshot, not through the Card generator: it registers no Card
// kind, never enters the cards array, and is unaffected by LRU /
// regeneration / the three-card cap (ADR-0030 D1/D2/D4). The panel only
// paints the finished rows and literal markers it receives. Click the header
// to fold; the fold keeps the `done/total` progress visible.

import type { TodoProjection } from "../types";

export function TodoPanel({
  todos,
  collapsed,
  onToggle,
}: {
  todos: TodoProjection;
  collapsed: boolean;
  onToggle: () => void;
}) {
  // Empty state: the whole panel is hidden and takes no space.
  if (todos.total === 0) return null;

  const { rows, total, done } = todos;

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
                {todo.mark}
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
