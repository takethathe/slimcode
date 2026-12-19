// @vitest-environment jsdom
// Component DOM tests for the composer's image attachments (ticket 06,
// ADR-0037 D5). The seam is the rendered composer: images enter through
// clipboard paste, the file picker and drag-and-drop; each becomes a removable
// preview. No private helper is tested — only what a user can see and do.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useCallback, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { InputBox } from "./InputBox";
import { EMPTY_PENDING } from "../queue";

vi.mock("../api", () => ({
  api: { complete: vi.fn().mockResolvedValue([]) },
}));

type Attachment = { id: string; dataUrl: string; name: string };

function imageFile(name: string, type = "image/png", body = "image-bytes"): File {
  return new File([body], name, { type });
}

// A controlled host for the composer: App owns attachment state in production,
// and the harness mirrors that so previews reflect what the callback added.
function Harness() {
  const [text, setText] = useState("");
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const add = useCallback((item: Omit<Attachment, "id">) => {
    setAttachments((prev) => [
      ...prev,
      { id: `att-${prev.length}`, dataUrl: item.dataUrl, name: item.name },
    ]);
  }, []);
  const remove = useCallback((id: string) => {
    setAttachments((prev) => prev.filter((a) => a.id !== id));
  }, []);
  return (
    <InputBox
      running={false}
      text={text}
      onChange={setText}
      onSend={() => {}}
      onFollowUp={() => {}}
      onStop={() => {}}
      pending={EMPTY_PENDING}
      onWithdraw={() => {}}
      disabled={false}
      onNewSession={() => {}}
      onCompact={() => {}}
      onUsage={() => {}}
      onExit={() => {}}
      onHelp={() => {}}
      attachments={attachments}
      onAddAttachment={add}
      onRemoveAttachment={remove}
    />
  );
}

function mount(): HTMLElement {
  return render(<Harness />).container;
}

function pasteInto(files: File[]): void {
  const items = files.map((file) => ({
    kind: "file",
    type: file.type,
    getAsFile: () => file,
  }));
  fireEvent.paste(screen.getByRole("textbox"), { clipboardData: { items } });
}

function dropOnto(box: HTMLElement, files: File[]): void {
  fireEvent.drop(box.firstElementChild as HTMLElement, {
    dataTransfer: { files },
  });
}

function pickFiles(box: HTMLElement, files: File[]): void {
  const input = box.querySelector('input[type="file"]') as HTMLInputElement;
  fireEvent.change(input, { target: { files } });
}

function previews(): HTMLImageElement[] {
  return screen.queryAllByRole("img") as HTMLImageElement[];
}

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    cb(0);
    return 0;
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("Composer image attachments", () => {
  it("adds a removable preview for an image pasted from the clipboard", async () => {
    mount();
    pasteInto([imageFile("clipboard.png")]);

    await waitFor(() => expect(previews()).toHaveLength(1));
    expect(previews()[0].getAttribute("src")).toMatch(/^data:image\//);
    expect(previews()[0].alt).toBe("clipboard.png");
  });

  it("adds a preview from the file picker", async () => {
    const box = mount();
    pickFiles(box, [imageFile("picked.jpg", "image/jpeg")]);

    await waitFor(() => expect(previews()).toHaveLength(1));
    expect(previews()[0].alt).toBe("picked.jpg");
  });

  it("adds a preview from a drag-and-drop", async () => {
    const box = mount();
    dropOnto(box, [imageFile("dropped.gif", "image/gif")]);

    await waitFor(() => expect(previews()).toHaveLength(1));
    expect(previews()[0].alt).toBe("dropped.gif");
  });

  it("keeps every attachment and removes only the one asked for", async () => {
    mount();
    pasteInto([imageFile("first.png"), imageFile("second.png")]);
    await waitFor(() => expect(previews()).toHaveLength(2));

    fireEvent.click(screen.getByRole("button", { name: "Remove first.png" }));

    await waitFor(() => expect(previews()).toHaveLength(1));
    expect(previews()[0].alt).toBe("second.png");
  });

  it("ignores non-image files from every input channel", async () => {
    const box = mount();
    pasteInto([imageFile("notes.txt", "text/plain")]);
    pickFiles(box, [imageFile("archive.zip", "application/zip")]);
    dropOnto(box, [imageFile("data.json", "application/json")]);

    await waitFor(() => expect(previews()).toHaveLength(0));
    expect(screen.queryByRole("button", { name: /Remove/ })).toBeNull();
  });
});
