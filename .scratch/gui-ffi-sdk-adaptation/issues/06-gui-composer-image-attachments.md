# 06: GUI composer image attachments

**What to build:** A GUI user can attach images in the composer by clipboard paste, file picker and drag-and-drop, see removable previews before sending, and send them as image **Part** values through the chat entry. Only `image/*` sources are accepted, blobs are encoded to `data:` URLs on the frontend with no artificial count or size cap, and the message parts are ordered text-first then images in attachment order. Image-only messages send only image parts.

**Blocked by:** 05: GUI chat entry and Image part transcript rendering

**Status:** resolved

- [x] Clipboard paste, file picker and drag-and-drop each add an image attachment with a visible preview; each preview can be removed before sending.
- [x] Non-`image/*` sources are ignored/filtered; accepted files are read as `data:` URLs; there is no artificial attachment count or size limit.
- [x] Sending assembles parts with the text part first (after the existing skill preprocessing) and image parts afterward in attachment order; an image-only send produces only image parts; text-only behavior is unchanged.
- [x] Sending clears the attachment previews and calls the host chat command; host rejections surface through the existing error path; single-flight and running-state behavior are preserved.
- [x] Frontend tests cover paste, file picker, drag-and-drop, preview removal, non-image filtering, part ordering and image-only send; a devshot confirms the composer attachment UI; GUI gates pass.
