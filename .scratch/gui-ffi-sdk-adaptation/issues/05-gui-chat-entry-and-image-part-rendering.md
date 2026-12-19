# 05: GUI chat entry and Image part transcript rendering

**What to build:** The GUI host controller gains a parts-taking chat entry mirroring the SDK `chat` (the existing text prompt path stays and delegates, with skill preprocessing applied to the text part only and image-only messages skipping preprocessing). The Tauri command layer gains `chat(parts, channel)`, and the frontend `Part` type gains the image variant. The transcript renders a user message's **Image part** thumbnails only for `data:image/` URLs and a placeholder otherwise, identically for live events and resumed history; Markdown remote images keep their existing non-loading behavior.

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] The host controller accepts a list of Parts and runs it through the SDK chat entry, preserving the existing single-flight, worker state machine, cancellation, event stream and error wire event behavior.
- [x] The existing text prompt path is kept and delegates to the parts path after skill preprocessing; `/skill:name` preprocessing applies only to the text part, and an image-only message skips preprocessing.
- [x] The Tauri layer exposes a `chat(parts, channel)` command; the frontend sends through it; no new GUI wire event variants are required and the host wire mapping remains exhaustive.
- [x] The frontend `Part` type supports the image part (`data_url`); the transcript reducer and blocks preserve image parts from live `message` events and resumed snapshots.
- [x] User message blocks render image parts as thumbnails only when `data_url` starts with `data:image/`; other schemes render a placeholder; live streaming and resume replay render the same way.
- [x] Assistant Markdown remote images still render as alt-text placeholders and never load.
- [x] Controller tests, transcript reducer tests and DOM rendering tests cover the above; a devshot confirms the rendered thumbnail/placeholder; GUI gates pass.
