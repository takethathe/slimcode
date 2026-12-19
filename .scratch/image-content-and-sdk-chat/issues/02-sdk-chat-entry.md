# 02: SDK chat entry with prompt delegation

**What to build:** An SDK host can start a turn from a list of parts. `AgentSession::chat(Vec<Part>)` opens one turn with the parts fixed to the user role; there is no role parameter and no message-list overload, and multi-turn conversation stays the session's responsibility. The turn reuses the existing pipeline unchanged, so a part-bearing prompt enters Message history, the Session log, events, hooks, steering and follow-up exactly as a text prompt does. `prompt` becomes a thin wrapper that builds one text part and calls `chat`, so the two entries cannot drift. An empty part list is rejected before taking the turn lock, and a list holding only empty text is rejected the same way; a list with at least one image part is valid even when its text is empty. The async facade offers the same entry.

**Blocked by:** 01 (Image part and SDK re-export)

**Status:** resolved

- [x] A scripted provider sees one user message whose parts equal the list passed to `chat`, in order.
- [x] A pure-image part list reaches the provider and enters Message history as a user message.
- [x] The part-bearing prompt appears in the session log and in the message event, and survives a resume replay.
- [x] An empty part list, and a list of only empty text parts, are rejected before a turn lock is taken and consume no turn.
- [x] `chat([text])` and `prompt(text)` produce the same provider request and the same observable events.
- [x] Hooks, steering, follow-up and single-flight behavior are unchanged for a `chat` turn.
- [x] The async facade exposes the same entry and behaves identically to the synchronous one.

## Comments
