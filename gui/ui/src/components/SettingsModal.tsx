import { useEffect, useState } from "react";
import type { GuiSettings } from "../types";

// The settings modal: edit the provider fields plus the full session settings
// (system prompt / exact / thinking / temperature / run_config). Saving writes
// `gui.toml` (never `config.toml`); the API key renders as a password input.
// Absent values stay absent so the SDK keeps its defaults.

export function SettingsModal({
  settings,
  onSave,
  onClose,
}: {
  settings: GuiSettings | null;
  onSave: (settings: GuiSettings) => Promise<void>;
  onClose: () => void;
}) {
  const [model, setModel] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [cache, setCache] = useState(true);
  const [systemPrompt, setSystemPrompt] = useState("");
  const [exact, setExact] = useState("default");
  const [thinking, setThinking] = useState("default");
  const [temperature, setTemperature] = useState("");
  const [parallelTools, setParallelTools] = useState("default");
  const [maxIterations, setMaxIterations] = useState("");
  const [timeoutMs, setTimeoutMs] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (settings) {
      setModel(settings.model ?? "");
      setBaseUrl(settings.base_url ?? "");
      setApiKey(settings.api_key ?? "");
      setCache(settings.cache ?? true);
      setSystemPrompt(settings.system_prompt ?? "");
      setExact(choiceFor(settings.system_prompt_exact));
      setThinking(choiceFor(settings.thinking));
      setTemperature(inputForNumber(settings.temperature));
      setParallelTools(choiceFor(settings.run_config?.parallel_tools));
      setMaxIterations(inputForNumber(settings.run_config?.max_iterations));
      setTimeoutMs(inputForNumber(settings.run_config?.timeout_ms));
    }
  }, [settings]);

  if (!settings) return null;

  async function save(): Promise<void> {
    setSaving(true);
    setError(null);
    try {
      const runParallelTools = boolFromChoice(parallelTools);
      const runMaxIterations = numberFromInput(maxIterations);
      const runTimeoutMs = numberFromInput(timeoutMs);
      const runConfig =
        runParallelTools === null && runMaxIterations === null && runTimeoutMs === null
          ? null
          : {
              parallel_tools: runParallelTools,
              max_iterations: runMaxIterations,
              timeout_ms: runTimeoutMs,
            };
      await onSave({
        model: model.trim() || null,
        base_url: baseUrl.trim() || null,
        api_key: apiKey.trim() || null,
        cache,
        system_prompt: systemPrompt.trim() || null,
        system_prompt_exact: boolFromChoice(exact),
        thinking: boolFromChoice(thinking),
        temperature: numberFromInput(temperature),
        run_config: runConfig,
      });
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/30 p-4">
      <div className="w-full max-w-md rounded-xl border border-slate-200 bg-white p-5 shadow-xl">
        <div className="mb-4 flex items-center justify-between">
          <h2 className="text-base font-semibold text-slate-800">Settings</h2>
          <button
            type="button"
            onClick={onClose}
            className="rounded p-1 text-slate-400 hover:bg-slate-100 hover:text-slate-600"
            aria-label="Close"
          >
            <svg className="size-4" viewBox="0 0 20 20" fill="currentColor">
              <path d="M6.28 5.22a.75.75 0 0 0-1.06 1.06L8.94 10l-3.72 3.72a.75.75 0 1 0 1.06 1.06L10 11.06l3.72 3.72a.75.75 0 1 0 1.06-1.06L11.06 10l3.72-3.72a.75.75 0 0 0-1.06-1.06L10 8.94 6.28 5.22Z" />
            </svg>
          </button>
        </div>

        <div className="space-y-3">
          <Field label="Model">
            <input
              value={model}
              onChange={(e) => setModel(e.target.value)}
              placeholder="e.g. qwen-max"
              className="input"
            />
          </Field>
          <Field label="Base URL">
            <input
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="https://…/v1"
              className="input"
            />
          </Field>
          <Field label="API key">
            <input
              type="password"
              value={apiKey}
              onChange={(e) => setApiKey(e.target.value)}
              placeholder="sk-…"
              autoComplete="off"
              className="input"
            />
          </Field>
          <Field label="Explicit caching">
            <label className="flex items-center gap-2 text-sm text-slate-700">
              <input
                type="checkbox"
                checked={cache}
                onChange={(e) => setCache(e.target.checked)}
                className="size-4 rounded border-slate-300 text-indigo-600 focus:ring-indigo-500"
              />
              Enable context caching
            </label>
          </Field>

          <Field label="System prompt">
            <textarea
              value={systemPrompt}
              onChange={(e) => setSystemPrompt(e.target.value)}
              placeholder="Leave empty to use the SDK default"
              rows={3}
              className="input resize-y"
            />
          </Field>
          <Field label="Exact system prompt">
            <TriStateSelect value={exact} onChange={setExact} />
          </Field>
          <Field label="Thinking">
            <TriStateSelect value={thinking} onChange={setThinking} />
          </Field>
          <Field label="Temperature">
            <input
              type="number"
              step="any"
              value={temperature}
              onChange={(e) => setTemperature(e.target.value)}
              placeholder="Default"
              className="input"
            />
          </Field>
          <Field label="Parallel tools">
            <TriStateSelect value={parallelTools} onChange={setParallelTools} />
          </Field>
          <Field label="Max iterations">
            <input
              type="number"
              min="0"
              step="1"
              value={maxIterations}
              onChange={(e) => setMaxIterations(e.target.value)}
              placeholder="Uncapped"
              className="input"
            />
          </Field>
          <Field label="Timeout (ms)">
            <input
              type="number"
              min="0"
              step="1"
              value={timeoutMs}
              onChange={(e) => setTimeoutMs(e.target.value)}
              placeholder="No timeout"
              className="input"
            />
          </Field>
        </div>

        <p className="mt-3 text-xs text-slate-400">
          These settings are saved to <code>gui.toml</code> and apply to the
          next prompt. They never touch the shared <code>config.toml</code>.
        </p>

        {error ? (
          <p className="mt-2 rounded bg-red-50 px-2 py-1.5 text-xs text-red-700">
            {error}
          </p>
        ) : null}

        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border border-slate-200 px-3 py-1.5 text-sm font-medium text-slate-600 hover:bg-slate-50"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={save}
            disabled={saving}
            className="rounded-md bg-indigo-600 px-3 py-1.5 text-sm font-medium text-white shadow-sm hover:bg-indigo-500 disabled:opacity-50"
          >
            {saving ? "Saving…" : "Save"}
          </button>
        </div>
      </div>
    </div>
  );
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <label className="block">
      <span className="mb-1 block text-xs font-medium text-slate-500">
        {label}
      </span>
      {children}
    </label>
  );
}

/** Default / On / Off: "default" leaves the SDK option absent. */
function TriStateSelect({
  value,
  onChange,
}: {
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <select value={value} onChange={(e) => onChange(e.target.value)} className="input">
      <option value="default">Default</option>
      <option value="true">On</option>
      <option value="false">Off</option>
    </select>
  );
}

function choiceFor(value: boolean | null | undefined): string {
  return value === true ? "true" : value === false ? "false" : "default";
}

function boolFromChoice(choice: string): boolean | null {
  return choice === "true" ? true : choice === "false" ? false : null;
}

function inputForNumber(value: number | null | undefined): string {
  return value === null || value === undefined ? "" : String(value);
}

function numberFromInput(value: string): number | null {
  const trimmed = value.trim();
  return trimmed === "" ? null : Number(trimmed);
}
