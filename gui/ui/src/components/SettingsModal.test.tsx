// @vitest-environment jsdom
// DOM contract for the session-settings controls in the settings modal:
// every new field is editable, and absent/default values serialize as null so
// the SDK keeps its defaults (ADR-0037 D4, spec Testing Decisions).

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { SettingsModal } from "./SettingsModal";
import type { GuiSettings } from "../types";

afterEach(cleanup);

const empty: GuiSettings = {
  model: null,
  base_url: null,
  cache: true,
  api_key: null,
  system_prompt: null,
  system_prompt_exact: null,
  thinking: null,
  temperature: null,
  run_config: null,
};

describe("SettingsModal session settings", () => {
  it("edits and saves every new session field", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    const onClose = vi.fn();
    render(<SettingsModal settings={empty} onSave={onSave} onClose={onClose} />);

    fireEvent.change(screen.getByLabelText("System prompt"), {
      target: { value: "You are a helpful assistant.\nBe concise." },
    });
    fireEvent.change(screen.getByLabelText("Exact system prompt"), {
      target: { value: "true" },
    });
    fireEvent.change(screen.getByLabelText("Thinking"), {
      target: { value: "false" },
    });
    fireEvent.change(screen.getByLabelText("Temperature"), {
      target: { value: "0.7" },
    });
    fireEvent.change(screen.getByLabelText("Parallel tools"), {
      target: { value: "false" },
    });
    fireEvent.change(screen.getByLabelText("Max iterations"), {
      target: { value: "12" },
    });
    fireEvent.change(screen.getByLabelText("Timeout (ms)"), {
      target: { value: "2500" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave).toHaveBeenCalledWith({
      model: null,
      base_url: null,
      api_key: null,
      cache: true,
      system_prompt: "You are a helpful assistant.\nBe concise.",
      system_prompt_exact: true,
      thinking: false,
      temperature: 0.7,
      run_config: {
        parallel_tools: false,
        max_iterations: 12,
        timeout_ms: 2500,
      },
    });
    expect(onClose).toHaveBeenCalled();
  });

  it("saves an explicit off exact system prompt as false", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    render(<SettingsModal settings={empty} onSave={onSave} onClose={() => {}} />);

    fireEvent.change(screen.getByLabelText("Exact system prompt"), {
      target: { value: "false" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave.mock.calls[0][0]).toMatchObject({ system_prompt_exact: false });
  });

  it("saves blank optional fields as null and the default thinking as null", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    render(<SettingsModal settings={empty} onSave={onSave} onClose={() => {}} />);

    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave.mock.calls[0][0]).toMatchObject({
      system_prompt: null,
      system_prompt_exact: null,
      thinking: null,
      temperature: null,
      run_config: null,
    });
  });

  it("hydrates the controls from loaded settings", () => {
    const settings: GuiSettings = {
      ...empty,
      system_prompt: "HOST SYSTEM",
      system_prompt_exact: true,
      thinking: true,
      temperature: 0.3,
      run_config: {
        parallel_tools: true,
        max_iterations: 5,
        timeout_ms: 900,
      },
    };
    render(<SettingsModal settings={settings} onSave={vi.fn()} onClose={() => {}} />);

    expect((screen.getByLabelText("System prompt") as HTMLTextAreaElement).value).toBe(
      "HOST SYSTEM",
    );
    expect((screen.getByLabelText("Exact system prompt") as HTMLSelectElement).value).toBe("true");
    expect((screen.getByLabelText("Thinking") as HTMLSelectElement).value).toBe("true");
    expect((screen.getByLabelText("Temperature") as HTMLInputElement).value).toBe("0.3");
    expect((screen.getByLabelText("Parallel tools") as HTMLSelectElement).value).toBe("true");
    expect((screen.getByLabelText("Max iterations") as HTMLInputElement).value).toBe("5");
    expect((screen.getByLabelText("Timeout (ms)") as HTMLInputElement).value).toBe("900");
  });

  it("hydrates an explicit off exact system prompt as false", () => {
    render(
      <SettingsModal
        settings={{ ...empty, system_prompt_exact: false }}
        onSave={vi.fn()}
        onClose={() => {}}
      />,
    );

    expect((screen.getByLabelText("Exact system prompt") as HTMLSelectElement).value).toBe("false");
  });
});
