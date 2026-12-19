# 01: Image part and SDK re-export

**What to build:** A host can construct an Image part and mix it with text in a part list using only `slimcode-sdk`. The wire message model gains a second Part variant holding a base64 data URL string, stored verbatim with no mime or base64 validation and no new encoding dependency; a convenience constructor takes a data URL string. Parts keep their serde tag and stay in call order, so an old logged message still parses and a mixed list round-trips through the Session log. The SDK re-exports Part alongside Message / Role / AgentMessage. `text_content()` keeps returning only text, so images stay invisible to compaction sizing, title inference and context-marker scans.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] A user message can hold text parts and image parts in call order, and reading the parts back preserves that order.
- [x] An Image part serializes with the same kind of type tag as a text part, carrying its data URL.
- [x] A logged message written before this change still deserializes unchanged.
- [x] `text_content()` of a message with an image part returns only its text parts.
- [x] A host depending only on `slimcode-sdk` can name and construct both Part variants without adding a direct dependency on the model crate.
- [x] The convenience constructor accepts any string-like data URL and stores it verbatim; empty or malformed URLs are not rejected here.
- [x] No new encoding or mime dependency is introduced.

## Comments
