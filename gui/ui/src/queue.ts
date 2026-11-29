// The pending-input view (ADR-0033 D3/D5, ticket 05): text the composer queued
// while a turn ran and the host has not delivered yet.
//
// The host publishes the whole list on the queue channel — it owns the list,
// because the SDK exposes no peek API — so these are the pure rules on top of
// it: how the list reads in the composer strip, and how withdrawn text goes
// back into the buffer. Both are reducer-shaped on purpose: no React, no host
// call, testable as pure logic (ADR-0027 D3).

import type { PendingMessages } from "./types";

/** Nothing queued: also the state a fresh or swapped session starts from. */
export const EMPTY_PENDING: PendingMessages = { steering: [], follow_up: [] };

/** One row of the composer's queue strip. */
export type QueuedEntry = {
  kind: "steer" | "follow-up";
  text: string;
};

/**
 * The list in delivery order: steering first, because both queues are drained
 * at one stop boundary and steering goes first (ADR-0033 D4).
 */
export function queuedEntries(pending: PendingMessages): QueuedEntry[] {
  return [
    ...pending.steering.map((text) => ({ kind: "steer" as const, text })),
    ...pending.follow_up.map((text) => ({ kind: "follow-up" as const, text })),
  ];
}

/**
 * Put withdrawn text back **above** whatever is typed now, keeping both intact:
 * a stop or a withdrawal must never overwrite the draft the person is writing,
 * and must never lose the queued text they asked for back.
 */
export function restoreDraft(
  withdrawn: PendingMessages,
  current: string,
): string {
  const restored = queuedEntries(withdrawn)
    .map((entry) => entry.text)
    .join("\n\n");
  if (!restored) return current;
  return current.trim() ? `${restored}\n\n${current}` : restored;
}
