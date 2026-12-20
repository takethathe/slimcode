// The GUI wire event contract: the flat `{kind: ...}` JSON the Tauri host
// pushes over the per-prompt Channel (mirrors the Rust `GuiWireEvent`).
// The frontend never sees an `SdkEvent`.

export type StopReason = "completed" | "cancelled";

export type TokenUsage = {
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  prompt_tokens_details: {
    cached_tokens: number;
    cache_creation_input_tokens: number;
  } | null;
};

export type ToolCall = {
  id: string;
  name: string;
  /** Raw JSON arguments string as the model emitted it. */
  arguments: string;
};

export type Part =
  | { type: "text"; text: string }
  /** A base64 data URL, stored verbatim (only `data:image/` is rendered). */
  | { type: "image"; data_url: string };

/** One image queued in the composer before a send (ADR-0037 D5). The blob is
 *  encoded to a `data:` URL on the frontend; the host and provider own limits. */
export type Attachment = {
  id: string;
  /** `data:` URL produced by `FileReader.readAsDataURL`. */
  dataUrl: string;
  name: string;
};

/** An attachment before the frontend assigns its local `id`. */
export type NewAttachment = Omit<Attachment, "id">;

export type AgentMessage =
  | {
      kind: "llm";
      role: "user" | "assistant" | "tool" | "system";
      parts: Part[];
      tool_calls?: ToolCall[];
      tool_call_id?: string;
    }
  | {
      kind: "compact_summary";
      summary: string;
      tokens_before: number;
      previous_summary?: string;
    };

/** ADR-0039 lifecycle metadata, present on every semantic lifecycle kind. */
export type TurnKind = "attended" | "unattended";
export type EventExtensions = Record<string, string>;
export type LifecycleMeta = {
  run_id: string;
  turn_kind: TurnKind;
  extensions: EventExtensions;
};

/** Additive lifecycle kinds: the frontend may ignore any of them. */
type Lifecycle<K extends string, T = Record<string, never>> = LifecycleMeta & {
  kind: K;
} & T;

export type GuiWireEvent =
  | { kind: "turn"; turn: number }
  | { kind: "reasoning"; text: string }
  | { kind: "text"; text: string }
  | {
      kind: "tool_start";
      tool_call_id: string;
      name: string;
      arguments: string;
    }
  | {
      kind: "tool_result";
      tool_call_id: string;
      name: string;
      ok: boolean;
      result: string;
    }
  | { kind: "stop"; reason: StopReason }
  | { kind: "usage"; usage: TokenUsage }
  | { kind: "message"; message: AgentMessage; usage: TokenUsage | null }
  | { kind: "turn_finished"; stop_reason: StopReason }
  | { kind: "compacted"; before: number; after: number }
  | { kind: "error"; message: string }
  | Lifecycle<"task_started">
  | Lifecycle<"task_completed", { stop_reason: StopReason }>
  | Lifecycle<"task_failed", { error: string }>
  | Lifecycle<"pre_iteration", { iteration: number }>
  | Lifecycle<"post_iteration", { iteration: number }>
  | Lifecycle<
      "assistant_message",
      { message: AgentMessage; usage: TokenUsage | null }
    >
  | Lifecycle<
      "tool_call",
      { tool_call_id: string; name: string; arguments: string }
    >
  | Lifecycle<
      "tool_result_event",
      { tool_call_id: string; name: string; ok: boolean; result: string }
    >
  | Lifecycle<"approval_redeemed", { approval_id: string }>;

export type ContextInfo = {
  percent: number;
  window: number;
};

/** One row of the `/` Completion popup: the exact spelling to commit and its
 *  short description (mirrors the Rust `CompletionItem`, ADR-0026). */
export type CompletionItem = {
  value: string;
  description: string;
};

export type SessionInfo = {
  id: string;
  title: string | null;
  /** Unix seconds of the log's last modification. */
  modified: number;
  messages: number;
};

/** The three states a Todo can hold; also carried on each finished row for styling. */
export type TodoStatus = "pending" | "in_progress" | "completed";

/** One finished row of the Todo projection (GLOSSARY: Todo projection). The
 *  host derives it from Message history; the GUI is read-only and paints
 *  `mark` verbatim instead of recomputing a three-state table. */
export type TodoProjectionRow = {
  /** Monotonic id assigned by the `todo` tool, never reused. */
  id: number;
  title: string;
  /** Literal checklist marker produced by the host's derivation. */
  mark: string;
  status: TodoStatus;
};

export type TodoProjection = {
  rows: TodoProjectionRow[];
  /** Counts over the whole Todo list, not just the visible rows. */
  total: number;
  done: number;
};

export type SessionSnapshot = {
  id: string;
  title: string | null;
  model: string;
  context: ContextInfo;
  messages: AgentMessage[];
  usage: TokenUsage;
  warning: string | null;
  /** Derived by the host from Message history; empty for a fresh session. */
  todos: TodoProjection;
};

/** Loop guardrails in gui.toml's `[run_config]` table. Every field is optional:
 *  `null` keeps the SDK's `RunConfig::default()` value. */
export type GuiRunConfig = {
  parallel_tools: boolean | null;
  max_iterations: number | null;
  timeout_ms: number | null;
};

export type GuiSettings = {
  model: string | null;
  base_url: string | null;
  cache: boolean | null;
  api_key: string | null;
  /** Session-only settings (mirroring the FFI options JSON); `null` / absent
   *  leaves the SDK default in place. */
  system_prompt?: string | null;
  system_prompt_exact?: boolean | null;
  thinking?: boolean | null;
  temperature?: number | null;
  run_config?: GuiRunConfig | null;
};

/** The pending-input list (mirrors the Rust `PendingMessages`): text queued
 *  through `steer` / `follow_up` that has not been delivered yet. The host owns
 *  the list — the SDK has no peek API — and prunes it as each entry reaches
 *  history. */
export type PendingMessages = {
  /** Queued steering messages, in push order. */
  steering: string[];
  /** Queued follow-ups, in push order (including demoted steering). */
  follow_up: string[];
};

/** One event on the queue channel: the whole pending list, replaced wholesale
 *  on every change (a queue, a withdrawal, a delivery, a session swap). */
export type GuiQueueEvent = {
  kind: "queue";
  steering: string[];
  follow_up: string[];
};
