# Image message parts and an SDK chat entry

Status: resolved

Source conversation: `/grill-with-docs` design rounds (2026-12-19). Terms: **Part** (new),
**Image part** (new), **Message**, **AgentMessage**, **SDK**, **AgentSession**, **Prompt**,
**ProviderConfig**, **provider-owned concern**, **Message history**, **Session log** (`GLOSSARY.md`).
Decision record: ADR-0035 (to be written); respects ADR-0012, ADR-0016, ADR-0021, ADR-0023,
ADR-0024, ADR-0031, ADR-0034.

## Problem Statement

An SDK host cannot send an image to the model. The wire message model owns a `Part` abstraction that
is documented as leaving room for image parts later, but today it has a single text variant; the
Bailian provider supports array-form user content with an `image_url` block, yet the wire mapper
hard-codes every block as `text` and derives content solely from concatenated text. There is no
path from an SDK caller to a provider request that carries pixels.

The SDK's only turn entry is `prompt(&str)`, which accepts plain text and rejects empty input. A
host that already holds a list of content parts (text plus one or more images) has nowhere to hand
them: it cannot express the turn without flattening the images away, and re-implementing the turn
pipeline outside the SDK would bypass the single emission point that keeps **Message history**, the
**Session log** and `SdkEvent::Message` in agreement (ADR-0033 D2).

Explicit caching adds a second constraint. The cache marker is a provider-internal wire concern and
must never appear on the domain message types or the SDK surface. Adding a new content block must
therefore be placed by the Bailian wire mapper alone, and must not change the bytes of any existing
text-only request, nor break the cached-prefix match by changing a message's form between turns.

## Solution

Add one new **Image part** variant to the wire `Part` model and one new SDK turn entry that accepts
a list of parts:

1. **Image part** — `Part::Image { data_url }` carries a base64 data URL string. It is a first-class
   part alongside text, so a user message may hold text and images in call order. No mime or base64
   validation is performed; the part only requires a non-empty data URL, and the provider owns the
   acceptance of the payload (ADR-0016). A convenience constructor builds an image part from a data
   URL string; encoding bytes into a data URL is the host's responsibility and no new encoding
   dependency is introduced.
2. **SDK chat entry** — `AgentSession::chat(parts: Vec<Part>)` starts one turn from a list of parts,
   fixed to the `user` role, reusing the existing turn pipeline unchanged. The existing `prompt`
   delegates to it with one text part. Message history, session log, events, hooks, steering and
   follow-up behave exactly as for a text prompt. An empty part list is rejected.
3. **Provider wire mapping** — the mapper builds content blocks by walking parts in order: text
   parts become `text` blocks, image parts become `image_url` blocks. Only `user` messages may emit
   image blocks; an image part on any other role is ignored at the wire boundary (the domain model
   stays free of validation). A text-only message keeps its existing wire shape byte-for-byte in
   both cache modes. An image-bearing message is always emitted as an array, and the cache marker,
   when caching is on, is placed on the **last content block** of the marked message — text or
   image — matching the provider's documented behavior for multimodal content. The cache-markable
   predicate is widened to consider parts rather than concatenated text, so a pure-image message can
   still be the cache prefix endpoint.

## User Stories

1. As an SDK host developer, I want to send a message with text and an image in one turn, so that the model can reason about the picture in context.
2. As an SDK host developer, I want to send an image-only message, so that a picture with no caption is still delivered to the model.
3. As an SDK host developer, I want to pass an image through a data URL, so that I do not need a publicly reachable host for the file.
4. As an SDK host developer, I want a `chat` entry that takes a list of parts, so that I do not flatten my multimodal input down to text.
5. As an SDK host developer, I want `prompt` to keep working exactly as before, so that upgrading does not change my existing calls.
6. As an SDK host developer, I want an empty part list rejected up front, so that a mistaken call does not silently consume a turn.
7. As an SDK host developer, I want the part list to keep its order on the wire, so that the model sees text and image in the sequence I intended.
8. As an SDK host developer, I want image messages to enter Message history like any prompt, so that the model sees them in later iterations and turns.
9. As an SDK host developer, I want the session log to round-trip image parts, so that a resumed session replays the same message to the model.
10. As an SDK host developer, I want `SdkEvent::Message` to carry the image part, so that my event observer sees the same history the model does.
11. As an SDK host developer, I want caching to keep working on image-bearing conversations, so that a multimodal session still benefits from a cached prefix.
12. As an SDK host developer, I want no cache marker on the domain message or SDK surface, so that provider-internal wire detail does not leak into my application.
13. As an SDK host developer, I want text-only requests to stay byte-identical, so that my cached prefixes and goldens do not change.
14. As an SDK host developer, I want a text-only `chat` call and a `prompt` call to be equivalent, so that the two entries cannot drift.
15. As a maintainer, I want only `user` messages to emit image blocks on the wire, so that an image part on a tool result cannot produce an invalid provider request.
16. As a maintainer, I want the domain model free of validation, so that `ai` stays a pure wire-shape layer under ADR-0012.
17. As a maintainer, I want the cache-markable predicate to walk parts, so that a pure-image message is not silently skipped as a cache endpoint.
18. As a maintainer, I want the new vocabulary in the glossary, so that "content type" and "part" are not used interchangeably.
19. As a documentation reader, I want the provider's multimodal wire behavior and its caveats written down, so that a future reader understands why the marker lands on the last block.
20. As a frontend owner, I want FFI and GUI untouched by this change, so that their existing text-only rendering keeps compiling and behaving the same.

## Implementation Decisions

### Message model

- Add a second `Part` variant named `Image` holding one `data_url: String`. The enum keeps its
  serde tag so existing logged messages still parse; the new variant is additive and old logs are
  unchanged.
- Add a convenience constructor on `Part` for a data URL. It takes a string-like value and stores
  it verbatim. No mime or base64 validation, no byte-to-data-URL encoding, no new dependency.
- Keep `text_content()` returning only the text of text parts. Image parts contribute no text, so
  compaction sizing, title inference and context-marker scans see the same text they do today.
- Re-export `Part` from the SDK alongside `Message` / `Role` / `AgentMessage`, so a host depending
  only on `slimcode-sdk` can build a part list without a separate `ai` dependency.

### SDK chat entry

- Add `AgentSession::chat(parts: Vec<Part>) -> Result<StopReason, String>`. The role is fixed to
  `user`; there is no role parameter and no message-list overload. Multi-turn conversation stays
  the session's responsibility.
- The turn reuses the same pipeline as `prompt`: staged user message, the same hooks, the same
  event stream, the same session log and the same single-flight guard. `prompt` becomes a thin
  wrapper that builds one text part and calls `chat`.
- Reject an empty part list before taking the turn lock, mirroring `prompt`'s empty-text rejection.
  A part list holding only empty text is rejected the same way; a list holding at least one image
  part is accepted.
- The async facade gets the same entry so the sync and async surfaces do not drift.

### Provider wire mapping

- Build content blocks by walking `parts` in order instead of reading concatenated text. A text
  part becomes a `text` block; an image part becomes an `image_url` block whose URL is the data URL.
- Only `user` messages emit image blocks. An image part on a `system`, `assistant` or `tool` message
  is dropped at this boundary. This is the single place where the role restriction is enforced;
  the message model does not validate.
- A message with any image part is emitted as array-form content in both cache modes, because a
  string content cannot carry an image. A text-only message keeps its current form: string content
  when caching is off, single text-block array when caching is on. No existing text-only request
  changes a byte.
- Assistant messages with tool calls and tool-result messages keep their existing empty-content and
  string-content rules; an image on those roles never reaches the wire.

### Cache marker placement

- Generate the marker only inside the Bailian wire mapping. No cache field or marker appears on
  `Part`, `Message`, `AgentMessage`, `AgentSessionOptions` or any SDK event. The existing cache
  switch stays a provider behavior toggle.
- When caching is on, the marked message carries `cache_control` on its **last content block**,
  whether that block is text or image. The provider documents that marker position does not change
  the cached span for multimodal user messages, and shows text-block examples only; placing it on
  the last block keeps one rule for every message shape and avoids a branch on the final block's
  type.
- Widen the cache-markable predicate from "non-empty text" to "has a text part with text, or a user
  message with an image part", so a pure-image message can be the prefix endpoint. The tail scan
  still skips empty-text non-image messages exactly as before.
- The marker is comparison-exempt on the provider side, so a message that stops being "last" changes
  only by dropping the marker and keeps its cached prefix match.

## Testing Decisions

A good test asserts provider-visible or caller-visible behavior: the JSON that crosses the provider
seam, the parts a caller reads back from history or events, and the rejection of invalid input. No
test asserts private helper structure or internal enum layout.

Seams, from highest to lowest, all existing:

- **SDK scripted-provider seam** — the same shape used by `steering`, `follow_up` and
  `exact_system_prompt` tests. A scripted provider records the message list it receives. This is
  the primary seam for `chat`: order of parts, fixed user role, empty-list rejection, image in
  Message history, event payload, session-log round-trip after resume, and equivalence of
  `chat([text])` with `prompt(text)`.
- **Provider wire seam** — the existing wire mapper tests that assert serialized request bodies.
  Covers `image_url` block shape, text-only byte identity in both cache modes, image-bearing array
  form, marker on the last block including an image block, role-based image dropping, and the
  widened cache-markable predicate.
- **Message model seam** — the existing serde tests on the message type. Covers additive
  deserialization of old logged messages, the new part's tagged shape, and `text_content()` ignoring
  images.

Prior art: the scripted-provider tests in `crates/sdk/tests`, the serialized request assertions in the
`ai` wire module, and the message serde tests in the `ai` message module. No new test harness is
introduced.

## Out of Scope

- FFI image input and GUI image rendering. FFI and GUI keep their text-only behavior; the new part
  is ignored by their text-only consumers. Separate tickets will cover those surfaces.
- Roles other than `user` carrying images on the wire. Tool results, assistant messages and system
  messages stay text-only, matching the provider's tool-content contract.
- Encoding local files or raw bytes into a data URL, image size or pixel-budget options, image
  detail/quality parameters, and URL-based images. Only a base64 data URL is modeled.
- Mime or base64 validation. The provider owns payload acceptance.
- Audio, video and other multimodal block types.
- Changing compaction's token estimate to account for image pixels. Images contribute no text and
  are treated as zero text tokens locally.
- Adding a new provider or a provider-neutral content abstraction. This change follows the current
  Bailian-owned wire seam (ADR-0016).

## Further Notes

- Provider research at `.scratch/slimcode-v1/research/bailian-openai-compatible-api.md` records that
  Bailian user content accepts `image_url`, while tool content must be a string. The explicit-cache
  documentation confirms that the marker belongs in message content, that array form is required
  for explicit caching, and that for multimodal user messages the marker position does not affect
  the cached span; it publishes no `image_url` + `cache_control` example. The last-block rule is a
  deliberate choice under that uncertainty and is recorded in ADR-0035.
- The glossary gains **Part** and **Image part**. "Content type" is avoided in favor of "part",
  which is the model's own vocabulary.
- Landing order: message model and SDK entry first, then wire mapping and marker placement, then
  docs equivalence and the final gate. Each ticket leaves text-only behavior byte-identical.
- ADR-0035 records the data-URL representation, the user-only restriction, the last-block marker
  rule and the provider-internal cache boundary together, since these are coupled decisions that a
  future reader would otherwise be tempted to "fix".
