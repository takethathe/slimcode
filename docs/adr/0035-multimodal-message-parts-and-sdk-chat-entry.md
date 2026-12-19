# Multimodal message parts and an SDK chat entry

An SDK host could not send an image to the model: the wire `Part` model had a single text variant,
the Bailian wire mapper hard-coded every content block as `text`, and the SDK's only turn entry was
`prompt(&str)`. This ADR records the shape added so a host can pass text and images in one turn, and
the caching constraints that shape had to respect. Source spec:
`.scratch/image-content-and-sdk-chat/spec.md`. Terms: **Part**, **Image part**, **Message**,
**AgentSession**, **Prompt** (`GLOSSARY.md`). With no image part supplied, requests and every public
observable surface stay byte-identical to the previous behavior.

## Decisions

### D1 — An image is a Part holding a base64 data URL

`Part::Image` carries one `data_url: String`, stored verbatim. A convenience constructor takes a
data URL string; encoding bytes into a data URL is the host's job, so no encoding dependency is
added and no mime or base64 validation runs in `ai`. The provider owns payload acceptance
(ADR-0016). The variant is additive under the existing serde tag, so old session logs still parse.

This representation was chosen over raw `{mime, bytes}` and remote URL variants because `ai::Part`
is the model-facing wire shape (ADR-0012): a data URL maps 1:1 to Bailian's `image_url.url`, keeps
the model layer free of encoding work, and survives a JSONL **Session log** round-trip unchanged.

### D2 — The SDK chat entry accepts parts, fixed to the user role

`AgentSession::chat(Vec<Part>)` starts one turn from a part list, always as a `user` message; there is
no role parameter and no message-list overload. Multi-turn conversation remains the session's
responsibility. `prompt` delegates to it with one text part, so the two entries cannot drift. An
empty part list is rejected before taking the turn lock; a list with at least one image part is
valid even when its text is empty.

### D3 — Only user messages emit image blocks on the wire

The wire mapper walks parts in order and emits `text` or `image_url` blocks. An Image part on a
`system`, `assistant` or `tool` message is dropped at this boundary, matching Bailian's rule that
tool content must be a string. This is the only place the role restriction is enforced: the domain
model stays a pure wire-shape layer with no validation (ADR-0012).

### D4 — The cache marker is provider-internal and lands on the last content block

No cache field or marker appears on `Part`, `Message`, `AgentMessage`, `AgentSessionOptions` or any
SDK event. The existing cache switch stays a provider behavior toggle; the marker is generated only
inside the Bailian wire mapping. An image-bearing message is always array-form content, and when
caching is on the marker is placed on the **last content block** of the marked message — text or
image — under one rule rather than a branch on the final block's type.

Bailian's explicit-cache docs put the marker in message content, require array form for explicit
caching, and state that for multimodal user messages the marker position does not change the cached
span. They publish no `image_url` + `cache_control` example, so this is a deliberate choice under
documented uncertainty rather than a copied pattern. The cache-markable predicate is widened from
"non-empty text" to "has a text part, or is a user message with an image part" so a pure-image
message can still be the prefix endpoint; the tail scan otherwise skips empty-text messages as
before. Text-only messages keep their exact wire form in both cache modes, so cached prefixes and
goldens do not change.

## Consequences

- FFI and GUI keep their text-only behavior; the new part is ignored by their text-only consumers.
  Image input and rendering there are separate tickets.
- `text_content()` ignores Image parts, so compaction sizing, title inference and context-marker
  scans see the same text as before. Images are treated as zero text tokens locally.
- A future change that adds a new part kind must revisit the wire mapper's block emission, the
  user-only filter and the cache-markable predicate together — they are the single coupled seam.
