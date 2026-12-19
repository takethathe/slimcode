# 03: Provider image content blocks

**What to build:** The provider receives a multimodal user message it can actually use. The wire mapper builds content blocks by walking the message's parts in order: a text part becomes a text block, an image part becomes an `image_url` block carrying its data URL. Only user messages emit image blocks; an Image part on a system, assistant or tool message is dropped at this boundary, since the provider requires tool content to be a string. The domain model stays free of validation. A message with any image part is always emitted as array-form content in both cache modes, because a string cannot carry an image. A text-only message keeps its exact wire form in both cache modes, so cached prefixes and existing goldens do not change. Assistant tool-call messages and tool-result messages keep their existing empty-content and string-content rules.

**Blocked by:** 01 (Image part and SDK re-export)

**Status:** resolved

- [x] A mixed user message reaches the provider as an ordered array of a text block and an `image_url` block.
- [x] A pure-image user message reaches the provider as an array holding only an `image_url` block with the data URL.
- [x] An image part on a non-user role is absent from the provider request, while the message's other content is unchanged.
- [x] An image-bearing message is array-form content with caching both on and off.
- [x] Every text-only request is byte-identical to before this change, with caching both on and off.
- [x] Tool-result and assistant tool-call messages keep their existing wire content shape.

## Comments
