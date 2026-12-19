// @vitest-environment jsdom
// DOM assertions for user image parts in the transcript (ADR-0037 D5): only
// `data:image/` URLs become thumbnails; any other scheme is a visible
// placeholder that can never trigger a remote request from the webview.
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import {
  blocksFromHistory,
  newBlockSeq,
  reduceTranscript,
  type Block,
} from "../transcript";
import type { AgentMessage, GuiWireEvent } from "../types";
import { Transcript } from "./Transcript";

afterEach(cleanup);

const dataUrl = "data:image/png;base64,AAA";
const remoteUrl = "https://example.com/tracker.png";

function userBlock(text: string, images: string[]): Block {
  return { id: "b1", kind: "user", text, chip: null, images };
}

const message: AgentMessage = {
  kind: "llm",
  role: "user",
  parts: [
    { type: "text", text: "look" },
    { type: "image", data_url: dataUrl },
    { type: "image", data_url: remoteUrl },
  ],
};
const liveEvent: GuiWireEvent = {
  kind: "message",
  message,
  usage: null,
};

describe("user image parts in the transcript DOM", () => {
  it("renders a data:image/ part as a thumbnail", () => {
    const { container } = render(
      <Transcript blocks={[userBlock("look", [dataUrl])]} running={false} />,
    );
    const img = container.querySelector("img");
    expect(img).not.toBeNull();
    expect(img?.getAttribute("src")).toBe(dataUrl);
    expect(img?.getAttribute("alt")).toBeTruthy();
  });

  it("renders a visible placeholder for a non-data scheme and never emits the URL", () => {
    const { container } = render(
      <Transcript blocks={[userBlock("", [remoteUrl])]} running={false} />,
    );
    expect(container.querySelector("img")).toBeNull();
    expect(container.textContent).toContain("image");
    expect(container.textContent).not.toContain(remoteUrl);
  });

  it("renders live and resumed history identically for mixed parts", () => {
    newBlockSeq();
    const resumedBlocks = blocksFromHistory([message]);
    const resumed = render(
      <Transcript blocks={resumedBlocks} running={false} />,
    ).container.innerHTML;
    cleanup();

    newBlockSeq();
    const live = render(
      <Transcript blocks={reduceTranscript([], [liveEvent])} running={false} />,
    ).container.innerHTML;

    expect(live).toBe(resumed);
    expect(live).toContain(dataUrl);
    expect(live).not.toContain(remoteUrl);
  });
});
