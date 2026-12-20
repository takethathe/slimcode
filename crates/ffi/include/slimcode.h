/*
 * slimcode.h — the complete C ABI of the slimcode FFI module (ABI version 1).
 *
 * slimcode-ffi is a cdylib that drives one slimcode agent session per opaque
 * handle. It is the interface for non-Rust hosts (Node >= 26 with the built-in
 * `node:ffi`, Python via ctypes/cffi, C, …): the C side never calls back into
 * the host language, no host runtime is assumed, and every payload is a UTF-8
 * JSON string.
 *
 * ---------------------------------------------------------------------------
 * Quick start
 * ---------------------------------------------------------------------------
 *
 *   void *session = slimcode_session_create("{\"cwd\":\"/work\",\"persist\":true,"
 *                                           "\"base_url\":\"https://…/v1\","
 *                                           "\"model\":\"qwen3-max\","
 *                                           "\"api_key\":\"sk-…\"}");
 *   if (!session) { fprintf(stderr, "%s\n", slimcode_last_error()); exit(1); }
 *
 *   // A real-time host runs the turn on a worker thread and pumps the queue
 *   // on its UI thread:
 *   //   worker: code = slimcode_session_prompt(session, "list the files");
 *   //   UI:     while ((e = slimcode_session_next_event(session, -1)))
 *   //               { handle_json(e); slimcode_free_string(e); }
 *
 *   slimcode_session_dispose(session);
 *
 * ---------------------------------------------------------------------------
 * ABI version
 * ---------------------------------------------------------------------------
 *
 * slimcode_abi_version() returns the integer ABI version this library
 * implements. A binding should assert it equals the version the binding was
 * written against (currently 1) and refuse to run otherwise.
 *
 * The ABI only changes compatibly: new symbols (for example a future
 * callback-based `subscribe`) and new optional JSON fields are additive and do
 * NOT bump the version; the version is bumped only when an existing signature,
 * return code or ownership rule changes incompatibly.
 *
 * ---------------------------------------------------------------------------
 * SDK-only surface
 * ---------------------------------------------------------------------------
 *
 * Callback hooks (`after_iteration`, `provider_policy` and `after_turn`) and
 * the async facade (`prompt_async` / `event_stream`) are SDK-only and are
 * intentionally absent from this C ABI: no C callback is introduced, and a
 * host pumps the event queue itself from its own thread. This is the same
 * queue-over-callback version policy stated above; a future callback-based
 * subscription would be an additive symbol, not a reason to bump the version.
 *
 * ---------------------------------------------------------------------------
 * Errors, return codes and ownership
 * ---------------------------------------------------------------------------
 *
 * A failing call returns NULL (pointer results) or -1 (int32_t results) and
 * stores a human-readable message in the calling thread's last error.
 * slimcode_last_error() returns that message, or NULL when the call that last
 * updated it on this thread succeeded. One internal case is deliberately loud
 * rather than silent: if an event could not be encoded for the queue (it
 * cannot happen for the event shapes this version defines), the turn's thread
 * records the reason there even though the call itself reports success.
 *
 * The rule, stated once: every FALLIBLE entry point clears the previous
 * message on entry and sets this one on failure. The entry points that never
 * touch it are slimcode_abi_version(), slimcode_session_abort(),
 * slimcode_session_dispose(), slimcode_last_error() and
 * slimcode_free_string(), so the pointer stays valid until the next call that
 * updates it on the same thread; copy the message if it must outlive that.
 * The message is owned by the library: do NOT pass it to
 * slimcode_free_string. The state is thread-local: a failure on one thread
 * never shows up on another, and a fresh thread starts with no error.
 *
 * Every string RETURNED by the library (session_id, title, usage_json,
 * messages_json, next_event, compact_now, clear_pending) is allocated by the
 * library and must be released with slimcode_free_string() exactly once;
 * slimcode_free_string(NULL) is a no-op. Every returned string is UTF-8: an
 * interior NUL byte cannot exist in a C string, so it is escaped as the two
 * characters `\0` (backslash, zero) instead of truncating the payload.
 *
 * Rust panics never cross this ABI: an internal panic surfaces as the same
 * NULL / -1 plus a last_error, never as a crash.
 *
 * A cancelled turn is NOT an error: slimcode_session_prompt returns 1 and
 * last_error stays empty.
 *
 * ---------------------------------------------------------------------------
 * Queued user input: steering and follow-up
 * ---------------------------------------------------------------------------
 *
 * A turn is single-flight, but text often arrives while it runs. Two bounded
 * queues accept it (64 entries each, drained in full at every boundary):
 *
 *  - slimcode_session_steer() queues a **steering message**: it enters history
 *    as an ordinary user message before the model's next request, and is also
 *    picked up at the would-stop boundary, so a steer typed during the final
 *    answer is not stranded. The request in flight is never interrupted.
 *  - slimcode_session_follow_up() queues a **follow-up message**: it is the
 *    text the agent answers only after it finishes what it is doing, extending
 *    the same run by one more iteration (no second turn, no second
 *    turn_finished). Queued before the prompt, it is answered after that turn's
 *    first answer.
 *  - slimcode_session_clear_pending() withdraws everything still queued in
 *    both of them and hands the text back, so a host can refill its composer.
 *    Nothing withdrawn is ever delivered.
 *
 * Both queueing calls are safe from any thread while prompt is blocked in a
 * provider or tool call: they never wait on the session lock. A full queue is
 * an explicit error naming its capacity — text is never dropped silently. The
 * one drop path is dispose, whose teardown clears both queues.
 *
 * A delivered steering or follow-up message is an ordinary user message: it
 * arrives as the same {"kind":"message",…} event, and the same messages_json /
 * JSONL session-log entry, as a typed prompt, carrying no tag or metadata. A
 * replay therefore CANNOT tell a delivered steering or follow-up message from a
 * typed prompt — the same limitation pi has; a host that needs the distinction
 * has to record it itself.
 *
 * ---------------------------------------------------------------------------
 * Threading
 * ---------------------------------------------------------------------------
 *
 * A handle is process-global and may be used from any thread:
 *
 *  - create / session_id / title / usage_json / messages_json / prompt /
 *    compact_now / steer / follow_up / clear_pending / dispose: callable from
 *    any thread. prompt and compact_now are single-flight per handle (a second
 *    concurrent call returns -1). steer / follow_up / clear_pending never wait
 *    on the session lock, so they work while a turn is running.
 *  - abort: safe from any thread at any time, including while a prompt is
 *    running; it does not wait for the session's lock.
 *  - next_event: blocks the calling thread by design — the C side never calls
 *    back into the host language, so any host language can pump it.
 *
 * ---------------------------------------------------------------------------
 * Options JSON (slimcode_session_create)
 * ---------------------------------------------------------------------------
 *
 * One JSON object; unknown fields are an error (a mistyped `api_key` must not
 * silently fall back to config.toml):
 *
 *   {
 *     "cwd": "/path/to/project",   // tools + project resolution bind here
 *     "persist": true,             // false = in-memory, zero files (default true)
 *     "session_id": "slimcode-…",  // resume a persisted session (needs persist)
 *     "base_url": "http://…",      // provider endpoint override
 *     "model": "…",                // model override
 *     "api_key": "…",              // key override
 *     "cache": false,              // explicit-cache flag override
 *     "home": "/path/to/home",     // pin the slimcode home (sessions/skills/…)
 *     "system_prompt": "…",        // host-owned base system message text
 *     "system_prompt_exact": false, // send that base alone (default false)
 *     "thinking": true,             // static provider thinking (SDK default on)
 *     "temperature": 0.7,           // static sampling temperature (SDK default unset)
 *     "run_config": {               // loop guardrails (optional)
 *       "parallel_tools": true,     // concurrent tool batches (SDK default true)
 *       "max_iterations": 10,       // non-negative iteration cap (SDK default unset)
 *       "timeout_ms": 5000          // non-negative milliseconds (SDK default unset)
 *     }
 *   }
 *
 * The eight fields above `system_prompt` fall through to the SDK's four-layer
 * resolution (explicit options > environment > config.toml > defaults) when
 * omitted. The two system prompt fields have no environment or config.toml
 * layer: omitting them means the SDK default — no host base prompt, exact mode
 * off (`system_prompt_exact: false`). `persist` defaults to true, exactly like
 * the CLI; `session_id` together with `persist: false` is an error. Provider /
 * tools / skills injection is deliberately not exposed — Rust trait objects and
 * tool values cannot cross a C ABI; `base_url` is the one external dependency a
 * host can replace.
 *
 * The two system prompt fields mirror the SDK's Exact system prompt capability,
 * names and semantics included: `system_prompt` is the host-owned base system
 * message text, `system_prompt_exact` is the boolean that selects exact mode.
 * With exact mode on, the provider receives exactly that text — or the SDK's
 * default base prompt when `system_prompt` is absent — as the system message:
 * no `## Environment`, `## Project context` or `## Skills` section. With exact
 * mode off (the default), a supplied `system_prompt` is the base and those
 * sections are still appended.
 *
 * The bridge never trims, truncates or rewrites the value: empty, long and CJK
 * strings cross exactly as the host wrote them. JSON transport escapes quotes
 * and newlines on the way — that is the encoder, not a transformation of the
 * value — so the model receives the host's text byte for byte. A wrong type or
 * an unknown / misspelled key is a create-time error (the unknown-field rule
 * above), never a silent fall-through to the default prompt.
 *
 * The system message is derived for every agent-turn request and is never
 * stored in the session or its JSONL log, so a resumed session must be given
 * the same options again to get the same system message. Turn-end compaction
 * keeps its own fixed summarization system message: exact mode governs
 * agent-turn requests only, not the compaction summary.
 *
 * Both fields are additive JSON surface: no new symbol, no ABI version change.
 *
 * `thinking` (bool) and `temperature` (number) are static defaults for loop
 * iteration requests only; omitted means the SDK default (thinking on, no
 * temperature on the wire). The optional `run_config` object carries
 * `parallel_tools` (bool), `max_iterations` (non-negative integer) and
 * `timeout_ms` (non-negative integer milliseconds, converted to a Duration).
 * When `run_config` is present but only some fields are given, it starts from
 * the SDK's `RunConfig` defaults and overrides only the supplied fields.
 * Boundary values such as `max_iterations: 0` and `timeout_ms: 0` pass through
 * unchanged. Unknown keys are rejected at both levels, and wrong types are
 * rejected too; every one of these fields is creation-time only and is never
 * persisted, so a resumed session must be given the same options again.
 *
 * ---------------------------------------------------------------------------
 * Events JSON (slimcode_session_next_event)
 * ---------------------------------------------------------------------------
 *
 * Every event is one flat JSON object with a "kind" field, ready for a host
 * `switch (event.kind)`:
 *
 *   {"kind":"turn","turn":1}
 *   {"kind":"reasoning","text":"…"}
 *   {"kind":"text","text":"…"}
 *   {"kind":"tool_start","tool_call_id":"…","name":"…","arguments":"{…}"}
 *   {"kind":"tool_result","tool_call_id":"…","name":"…","ok":true,"result":"…"}
 *   {"kind":"stop","reason":"completed"|"cancelled"|"max_iterations"|"timeout"}
 *   {"kind":"usage","usage":{"prompt_tokens":0,"completion_tokens":0,
 *                            "total_tokens":0,
 *                            "prompt_tokens_details":{"cached_tokens":0,
 *                                                     "cache_creation_input_tokens":0}}}
 *   // `prompt_tokens_details` is null, not a zeroed object, when the endpoint
 *   // reported no details.
 *   {"kind":"message","message":{"kind":"llm","…":"…"},"usage":null}
 *   {"kind":"turn_finished","stop_reason":"completed"|"cancelled"|"max_iterations"|"timeout"}
 *   {"kind":"compacted","before":0,"after":0}
 *
 * ADR-0039 adds these semantic lifecycle kinds without changing any kind
 * above. Every one carries `run_id`, `turn_kind` ("attended" / "unattended")
 * and a host-owned `extensions` object of string values. Hosts that do not
 * know a kind may ignore it; ABI version stays 1.
 *
 *   {"kind":"task_started","run_id":"…","turn_kind":"attended","extensions":{…}}
 *   {"kind":"task_completed","run_id":"…","turn_kind":"attended","extensions":{…},
 *    "stop_reason":"completed"|"cancelled"|"max_iterations"|"timeout"}
 *   {"kind":"task_failed","run_id":"…","turn_kind":"attended","extensions":{…},"error":"…"}
 *   {"kind":"pre_iteration","run_id":"…","turn_kind":"attended","extensions":{…},"iteration":1}
 *   {"kind":"post_iteration","run_id":"…","turn_kind":"attended","extensions":{…},"iteration":1}
 *   {"kind":"assistant_message","run_id":"…","turn_kind":"attended","extensions":{…},
 *    "message":{…},"usage":null|{…}}
 *   {"kind":"tool_call","run_id":"…","turn_kind":"attended","extensions":{…},
 *    "tool_call_id":"…","name":"…","arguments":"{…}"}
 *   {"kind":"tool_result_event","run_id":"…","turn_kind":"attended","extensions":{…},
 *    "tool_call_id":"…","name":"…","ok":true,"result":"…"}
 *   {"kind":"approval_redeemed","run_id":"…","turn_kind":"attended","extensions":{…},
 *    "approval_id":"…"}
 *
 * `tool_result_event` is the semantic lifecycle result; the older
 * `tool_result` kind remains the streamed display item and is unchanged.
 *
 * `message.message` uses the persisted session-log shape ({"kind":"llm",…} /
 * {"kind":"compact_summary",…}), so a host can share one decoder with the JSONL
 * session files.
 *
 * `usage` payloads are the SDK's own TokenUsage serialization: the details
 * object shown above becomes `null` — never a zeroed object — when the endpoint
 * reported no `prompt_tokens_details`, so read it defensively. A `message`
 * event's `usage` is `null` for the user prompt and for tool results, and the
 * request's usage for an assistant reply.
 *
 * A delivered steering or follow-up message (see "Queued user input" above) is
 * one of those same `message` events, indistinguishable from a typed prompt:
 * no tag, no metadata.
 *
 * Order for one text turn: the user `message` first (the prompt enters history
 * before the model is called), then `turn`, then the streamed `reasoning` /
 * `text` items, then the assistant `message` (with its usage) followed by the
 * `usage` item, then `stop`, and finally `turn_finished` — the authoritative
 * end of the turn, always last (a turn-end auto-compaction's `compacted` may
 * follow it). With the ADR-0039 lifecycle kinds, `task_started` comes first,
 * `pre_iteration` precedes each provider call, `post_iteration` follows each
 * tool batch, and `task_completed` (or `task_failed` on a provider error)
 * precedes `turn_finished`; the old kinds keep exactly this relative order.
 * A `max_iterations` / `timeout` guardrail stop is a control stop,
 * not an error: the turn call returns 0 and the exact reason is on these
 * events. A turn that failed before reaching the provider has no `stop`
 * and no `turn_finished`; the prompt return code plus slimcode_last_error()
 * carry the failure.
 *
 * ---------------------------------------------------------------------------
 * Handle lifetime
 * ---------------------------------------------------------------------------
 *
 * One handle = one session. create returns a handle or NULL. The pointer is
 * opaque: never dereference it, never pass it to another process.
 * slimcode_session_dispose() disposes the SDK session and invalidates the
 * handle: threads blocked in next_event wake up with NULL, the queue's
 * unconsumed events are dropped, later calls on the pointer fail, and a second
 * dispose is a no-op — do not use the pointer afterwards. abort(NULL) and
 * dispose(NULL) are no-ops.
 *
 * Each handle's event queue is unbounded: drain it while a turn runs (or it
 * grows with every unconsumed event). ABI version 1 has no multiplexing across
 * handles: pump one thread per session (or poll next_event(handle, 0)).
 */

#ifndef SLIMCODE_H
#define SLIMCODE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * The ABI version implemented by this library (currently 1).
 * No preconditions, never fails.
 */
uint32_t slimcode_abi_version(void);

/*
 * Create a session from the options JSON described at the top of this file.
 *
 * Returns an opaque handle, or NULL on failure (malformed JSON, an unknown
 * option field, a missing API key, `session_id` with `persist: false`, …) with
 * the reason in slimcode_last_error().
 *
 * The handle is owned by the caller until slimcode_session_dispose().
 */
void* slimcode_session_create(const char* options_json);

/*
 * Run one whole agent turn for `text` on the calling thread (synchronous). The
 * turn's events go to this handle's queue — a real-time host calls prompt on a
 * worker thread and pumps slimcode_session_next_event() on its UI thread.
 *
 * Returns:
 *    0  Completed: the turn ended under control — a final answer or a
 *       `max_iterations` / `timeout` guardrail stop (returned as 0 just like
 *       the text prompt). The events are queued, including one `message`
 *       event per history entry and a final `turn_finished` whose
 *       `stop_reason` carries the exact stop.
 *    1  Cancelled: abort / dispose interrupted the turn. Text streamed so far
 *       was delivered as display events but does not enter history;
 *       last_error stays empty (cancellation is not an error).
 *   -1  Error: empty / whitespace-only text, a turn (or compact_now) already
 *       running on this handle, a disposed session, or a provider / tool
 *       failure. See slimcode_last_error(); the session stays usable.
 *
 * Single-flight: a concurrent prompt (or compact_now) on the same handle
 * returns -1 immediately.
 */
int32_t slimcode_session_prompt(void* session, const char* text);

/*
 * Run one turn like slimcode_session_prompt, but with `system` replacing the
 * session's base system message for this turn only (the SDK's Exact system
 * prompt override). Only exact-mode sessions accept it: a non-exact session
 * fails with -1 and the SDK's own message in slimcode_last_error(). The FFI
 * does not reimplement or soften that rule.
 *
 * `system` must be a NUL-terminated UTF-8 C string; NULL (or invalid UTF-8)
 * fails with -1, while an empty string is a valid exact system message. The
 * text is passed through byte-for-byte and is never stored in the session's
 * history or JSONL log: the next slimcode_session_prompt uses the session's
 * base again. Events, history and usage follow the prompt contract.
 *
 * Return codes and error clearing are identical to slimcode_session_prompt:
 *   0  Completed (a guardrail stop also returns 0, with the exact reason on
 *      the `turn_finished` event);
 *   1  Cancelled (not an error);
 *  -1  error.
 * This symbol is additive; the ABI version stays 1.
 */
int32_t slimcode_session_prompt_with_system(void* session, const char* text, const char* system);

/*
 * Run one whole agent turn from a JSON array of content parts (synchronous).
 * This mirrors the SDK's `AgentSession::chat(Vec<Part>)`; there is no
 * combined parts-plus-system entry point.
 *
 * `parts_json` is a NUL-terminated UTF-8 C string holding a JSON array of Part
 * objects in the SDK serde shape (the same shape message events and the JSONL
 * log use), for example:
 *
 *   [{"type":"text","text":"describe this"},
 *    {"type":"image","data_url":"data:image/png;base64,..."}]
 *
 * `{"type":"text","text":"..."}` is a text part and
 * `{"type":"image","data_url":"..."}` is an image part. Parts are forwarded in
 * array order; `data_url` values pass through verbatim with no mime/base64
 * validation or rewriting by the library. An image-only array is accepted when
 * the SDK accepts it.
 *
 * Returns the same codes as slimcode_session_prompt:
 *    0  Completed: the turn ended under control (a final answer or a
 *       `max_iterations` / `timeout` guardrail stop, both returned as 0); the
 *       events are queued, ending with `turn_finished` whose `stop_reason`
 *       carries the exact stop.
 *    1  Cancelled: abort / dispose interrupted the turn; last_error stays
 *       empty (cancellation is not an error).
 *   -1  Error: a NULL / invalid-UTF-8 `parts_json`, malformed JSON, an empty
 *       or all-empty-text part array (rejected by the SDK), a null / disposed
 *       handle, a concurrent turn, or a provider / tool failure. The reason is
 *       in slimcode_last_error(); the session stays usable.
 *
 * Single-flight: a concurrent prompt / chat (or compact_now) on the same
 * handle returns -1 immediately.
 */
int32_t slimcode_session_chat(void* session, const char* parts_json);

/*
 * Take the next queued event (one JSON object; release it with
 * slimcode_free_string) or block until one arrives.
 *
 * `timeout_ms` semantics:
 *   < 0  block indefinitely (the pump-loop form),
 *   = 0  return immediately (poll),
 *   > 0  wait at most that many milliseconds.
 *
 * Returns:
 *   - an event as one flat JSON object (see "Events JSON"); release it with
 *     slimcode_free_string;
 *   - NULL with an EMPTY last_error when the timeout expires, when a timeout
 *     of 0 finds the queue empty, or when the call was already blocked and the
 *     handle then got disposed — "nothing yet" / "the session ended", not a
 *     failure;
 *   - NULL with last_error SET when the handle is NULL, unknown or already
 *     disposed at call time.
 *
 * Those last two cases are both NULL and are told apart by last_error alone;
 * that is what a host pump loop branches on.
 *
 * Unbounded queue: events are never dropped or merged; take them while the
 * turn runs.
 */
char* slimcode_session_next_event(void* session, int32_t timeout_ms);

/*
 * Force one compaction of the history outside a turn (the `/compact` command).
 *
 * Returns {"before":N,"after":M} (release it with slimcode_free_string) and
 * queues a {"kind":"compacted","before":N,"after":M} event; NULL plus
 * last_error on failure (the history is left untouched).
 *
 * Single-flight with slimcode_session_prompt: calling it while a turn runs
 * returns NULL with "a turn is already running".
 */
char* slimcode_session_compact_now(void* session);

/*
 * Cancel the in-flight turn: callable from any thread, at any time, including
 * while prompt is blocked in a provider or tool call (it also terminates a
 * running `bash` child of the default tool set).
 *
 * Touches only the cancel token and never waits for the session lock, so it
 * returns promptly. A no-op (no error) when no turn is running, and for NULL /
 * unknown handles.
 */
void slimcode_session_abort(void* session);

/*
 * Dispose the session and invalidate the handle: blocked next_event callers
 * wake up with NULL, later calls on the pointer fail, and a second dispose is
 * a no-op. NULL / unknown handles are a silent no-op; like abort, dispose
 * never touches last_error (see "Errors, return codes and ownership" at the
 * top of this file).
 */
void slimcode_session_dispose(void* session);

/*
 * The session id (`slimcode-<unix>-<pid>-<n>`); release the string with
 * slimcode_free_string. NULL plus last_error for a NULL / disposed handle.
 */
char* slimcode_session_id(void* session);

/*
 * The inferred session title, or the EMPTY STRING (never NULL) for a session
 * that has no title yet; release the string with slimcode_free_string.
 */
char* slimcode_session_title(void* session);

/*
 * The session's accumulated token usage as a JSON object in the same shape as
 * the `usage` event payload; release the string with slimcode_free_string.
 * NULL plus last_error for a NULL / disposed handle.
 */
char* slimcode_session_usage_json(void* session);

/*
 * The session's message history as a JSON array of session-log-shaped objects
 * ({"kind":"llm",…} / {"kind":"compact_summary",…}); release the string with
 * slimcode_free_string. NULL plus last_error for a NULL / disposed handle.
 *
 * Delivered steering and follow-up messages are in it as ordinary user
 * messages, with nothing marking where they came from (see "Queued user input"
 * above).
 */
char* slimcode_session_messages_json(void* session);

/*
 * Queue one steering message for the session (see "Queued user input").
 *
 * Returns:
 *    0  queued. It reaches the model before its next request — or at the
 *       would-stop boundary if the agent was already finishing — as an ordinary
 *       user message. The request in flight is never interrupted.
 *   -1  Error: NULL / unknown / disposed handle, NULL or non-UTF-8 text, or a
 *       full queue (the message names the capacity; nothing is dropped
 *       silently). See slimcode_last_error(); the session stays usable.
 *
 * Callable from any thread while a prompt runs: it never waits on the session
 * lock, so a UI or RPC thread can steer without owning the turn call.
 */
int32_t slimcode_session_steer(void* session, const char* text);

/*
 * Queue one follow-up message: text the agent answers after it finishes what it
 * is doing (see "Queued user input"). The same run takes exactly one more
 * iteration — no new prompt and no second turn_finished.
 *
 * Returns 0 when queued and -1 with slimcode_last_error() set for the same
 * reasons as slimcode_session_steer, including the full-queue error that names
 * the capacity.
 */
int32_t slimcode_session_follow_up(void* session, const char* text);

/*
 * Withdraw every undelivered message and hand the text back as one JSON object
 * (release it with slimcode_free_string):
 *
 *   {"steering":["…"],"follow_up":["…"]}
 *
 * Both arrays are always present, with each queue's entries in push order;
 * follow_up also carries steering demoted at the end of an earlier turn (that
 * is where it waits). Withdrawing delivers nothing: the history and the
 * provider request in flight are untouched, so a host may withdraw while a turn
 * runs and refill its composer with the returned text.
 *
 * NULL plus last_error for a NULL / unknown / disposed handle.
 */
char* slimcode_session_clear_pending(void* session);

/*
 * The calling thread's most recent error message, or NULL when the call that
 * last updated it on this thread succeeded.
 *
 * Library-owned: do NOT free this pointer. It stays valid until the next call
 * that updates it on the same thread (see "Errors, return codes and
 * ownership" at the top of this file), so copy it if it must outlive that.
 */
const char* slimcode_last_error(void);

/*
 * Release a string the library returned. NULL is a no-op. The pointer must
 * come from one of the functions above that documents slimcode_free_string as
 * the release path, and must be released exactly once; the pointer returned by
 * slimcode_last_error() must never be passed here.
 */
void slimcode_free_string(char* s);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* SLIMCODE_H */