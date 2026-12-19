# 04: Cache marker on the last content block

**What to build:** Explicit caching keeps working for multimodal conversations without leaking provider detail into the domain model. The cache marker is generated only inside the Bailian wire mapping; no cache field or marker appears on a Part, Message, AgentMessage, SDK session option or any SDK event, and the existing cache switch stays a provider behavior toggle. When caching is on, the marked message carries its marker on the last content block of that message, whether the block is text or image, under one rule rather than a branch on the final block's type. The cache-markable predicate widens from non-empty text to having a text part, or being a user message with an image part, so a pure-image message can still be the prefix endpoint; the tail scan otherwise skips empty-text messages as before. A message that stops being marked changes only by dropping the marker, so its cached prefix match survives.

**Blocked by:** 03 (Provider image content blocks)

**Status:** resolved

- [x] With caching on, an image-bearing message that is the cache endpoint has its marker on the final content block.
- [x] The final block being an image is handled by the same rule as a final text block.
- [x] A pure-image user message can be selected as the cache endpoint by the tail scan.
- [x] A message that stops being the last cacheable one changes only by losing its marker; the rest of its wire form is unchanged.
- [x] No cache marker or cache field is observable on any domain message type, SDK option or SDK event.
- [x] Text-only requests keep their exact prior bytes with caching both on and off.

## Comments
