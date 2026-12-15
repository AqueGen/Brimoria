import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { setLang } from "../i18n";
import { hhmm } from "../components/format";

const call = vi.fn();
vi.mock("../state/tauri", () => ({ call: (...a: unknown[]) => call(...a) }));

import { Strip } from "./Strip";

const NOW = 1_800_000_000;
const P = (name: string, pct: number | null, severity: string, resetsAt: number | null) => ({ name, pct, severity, resetsAt });
let view: unknown;

async function mount() {
  render(<Strip />);
  await act(async () => { await vi.advanceTimersByTimeAsync(50); });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW * 1000);
  view = null;
  call.mockImplementation((cmd: string) => Promise.resolve(cmd === "taskbar_view" ? view : undefined));
});
afterEach(() => {
  vi.useRealTimers();
  call.mockReset();
  document.documentElement.removeAttribute("data-theme");
});

test("both providers with severity classes and reset times", async () => {
  view = { theme: "dark", providers: [P("Claude", 72, "warn", NOW + 3600), P("Codex", 40, "ok", NOW + 2 * 86400 + 5 * 3600 + 60)] };
  await mount();
  expect(screen.getByText("Claude 72%").className).toBe("warn-t");
  expect(screen.getByText("Codex 40%").className).toBe("ok-t");
  expect(screen.getByText(`↻${hhmm(NOW + 3600)}`)).toBeTruthy();
  expect(screen.getByText("↻2d 5h")).toBeTruthy();
});

test("localised units", async () => {
  setLang("uk");
  view = { theme: "dark", providers: [P("Codex", 40, "ok", NOW + 2 * 86400 + 5 * 3600 + 60)] };
  await mount();
  expect(screen.getByText("↻2д 5г")).toBeTruthy();
});

test("one provider, none, unknown", async () => {
  view = { theme: "dark", providers: [P("Codex", null, "idle", null)] };
  await mount();
  expect(screen.getByText("Codex —").className).toBe("idle-t");
  expect(screen.queryByText("Claude", { exact: false })).toBeNull();
});

test("no providers shows Brimoria", async () => {
  view = { theme: "dark", providers: [] };
  await mount();
  expect(screen.getByText("Brimoria —")).toBeTruthy();
});

test("each poll shows the view as given and recomputes the reset text", async () => {
  setLang("en");
  view = { theme: "dark", providers: [P("Claude", 85, "warn", NOW + 86400 + 1)] };
  await mount();
  expect(screen.getByText("↻1d")).toBeTruthy();
  view = { theme: "dark", providers: [P("Claude", 80, "warn", NOW + 86400 + 1)] };
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(screen.getByText("Claude 80%").className).toBe("warn-t");
  expect(screen.getByText(`↻${hhmm(NOW + 86400 + 1)}`)).toBeTruthy();
});

test("light theme and click", async () => {
  view = { theme: "light", providers: [P("Claude", 10, "ok", null)] };
  await mount();
  expect(document.documentElement.dataset.theme).toBe("light");
  fireEvent.click(screen.getByText("Claude 10%"));
  expect(call).toHaveBeenCalledWith("taskbar_click");
});

test("rendered is true once, only after a view has been painted", async () => {
  await mount();
  expect(document.body.textContent).toBe("");
  view = { theme: "dark", providers: [P("Claude", 10, "ok", null)] };
  await act(async () => { await vi.advanceTimersByTimeAsync(2100); });
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  const flags = call.mock.calls.filter((c) => c[0] === "taskbar_view").map((c) => (c[1] as { rendered: boolean }).rendered);
  expect(flags.filter(Boolean)).toHaveLength(1);
  expect(flags[flags.length - 1]).toBe(false);
});
