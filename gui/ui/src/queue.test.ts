import { describe, expect, it } from "vitest";

import { EMPTY_PENDING, queuedEntries, restoreDraft } from "./queue";

describe("queued entries", () => {
  it("lists steering before follow-ups, each with its kind", () => {
    expect(
      queuedEntries({
        steering: ["fix the typo", "and the heading"],
        follow_up: ["then the changelog"],
      }),
    ).toEqual([
      { kind: "steer", text: "fix the typo" },
      { kind: "steer", text: "and the heading" },
      { kind: "follow-up", text: "then the changelog" },
    ]);
  });

  it("has nothing to show when nothing is queued", () => {
    expect(queuedEntries(EMPTY_PENDING)).toEqual([]);
  });
});

describe("restoring withdrawn text into the composer", () => {
  it("puts the withdrawn entries, in delivery order, above the draft", () => {
    // Both queues are withdrawn in one go: steering first at the boundary
    // (ADR-0033 D4), so that is the order the person recognises.
    expect(
      restoreDraft(
        { steering: ["stop editing that file"], follow_up: ["and run the tests"] },
        "draft in progress",
      ),
    ).toBe("stop editing that file\n\nand run the tests\n\ndraft in progress");
  });

  it("leaves the draft alone when nothing was withdrawn", () => {
    expect(restoreDraft(EMPTY_PENDING, "draft in progress")).toBe(
      "draft in progress",
    );
  });

  it("fills an empty composer with the withdrawn text", () => {
    expect(restoreDraft({ steering: [], follow_up: ["keep me"] }, "  ")).toBe(
      "keep me",
    );
  });
});
