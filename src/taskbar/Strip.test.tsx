import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { setLang } from "../i18n";
import { hhmm } from "../components/format";

const call = vi.fn();
vi.mock("../state/tauri", () => ({ call: (...a: unknown[]) => call(...a) }));

import { Strip } from "./Strip";

const NOW = 1_800_000_000;
const W = (pct: number, severity: string, resetsAt: number | null) => ({ pct, severity, resetsAt });
const P = (name: string, severity: string, ...windows: ReturnType<typeof W>[]) => ({ name, severity, windows });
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

test("both providers show 5h and weekly with their own colours and resets", async () => {
  setLang("en");
  view = {
    theme: "dark",
    providers: [
      P("Claude", "warn", W(4, "ok", NOW + 3600), W(72, "warn", NOW + 2 * 86400 + 5 * 3600 + 60)),
      P("Codex", "crit", W(100, "crit", NOW + 600), W(37, "ok", null)),
    ],
  };
  await mount();
  const [claude, codex] = Array.from(document.querySelectorAll(".taskbar-strip .p"));
  expect(claude.firstElementChild!.textContent).toBe("Claude 4% · 72%");
  expect(screen.getByText("4%").className).toBe("ok-t");
  expect(screen.getByText("72%").className).toBe("warn-t");
  expect(screen.getByText(`↻${hhmm(NOW + 3600)} · ↻2d 5h`)).toBeTruthy();
  expect(codex.firstElementChild!.textContent).toBe("Codex 100% · 37%");
  expect(screen.getByText("100%").className).toBe("crit-t");
  expect(screen.getByText(`↻${hhmm(NOW + 600)} · —`)).toBeTruthy();
});

test("one window only", async () => {
  view = { theme: "dark", providers: [P("Codex", "ok", W(9, "ok", null))] };
  await mount();
  expect(document.querySelector(".taskbar-strip .p")!.firstElementChild!.textContent).toBe("Codex 9%");
  expect(document.querySelector(".taskbar-strip .r")!.textContent).toBe("—");
});

test("localised units", async () => {
  setLang("uk");
  view = { theme: "dark", providers: [P("Codex", "ok", W(40, "ok", NOW + 2 * 86400 + 5 * 3600 + 60))] };
  await mount();
  expect(screen.getByText("↻2д 5г")).toBeTruthy();
});

test("error is red, unknown is grey, other provider absent", async () => {
  view = { theme: "dark", providers: [P("Claude", "crit"), P("Codex", "idle")] };
  await mount();
  expect(screen.getByText("Claude —").className).toBe("crit-t");
  expect(screen.getByText("Codex —").className).toBe("idle-t");
});

test("one provider", async () => {
  view = { theme: "dark", providers: [P("Codex", "idle")] };
  await mount();
  expect(screen.queryByText("Claude", { exact: false })).toBeNull();
});

test("no providers shows Brimoria", async () => {
  view = { theme: "dark", providers: [] };
  await mount();
  expect(screen.getByText("Brimoria —")).toBeTruthy();
});

test("each poll shows the view as given and recomputes the reset text", async () => {
  setLang("en");
  view = { theme: "dark", providers: [P("Claude", "warn", W(85, "warn", NOW + 86400 + 1))] };
  await mount();
  expect(screen.getByText("↻1d")).toBeTruthy();
  view = { theme: "dark", providers: [P("Claude", "warn", W(80, "warn", NOW + 86400 + 1))] };
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  expect(screen.getByText("80%").className).toBe("warn-t");
  expect(screen.getByText(`↻${hhmm(NOW + 86400 + 1)}`)).toBeTruthy();
});

test("light theme and click", async () => {
  view = { theme: "light", providers: [P("Claude", "ok", W(10, "ok", null))] };
  await mount();
  expect(document.documentElement.dataset.theme).toBe("light");
  fireEvent.click(screen.getByText("10%"));
  expect(call).toHaveBeenCalledWith("taskbar_click");
});

test("rendered is true once, only after a view has been painted", async () => {
  await mount();
  expect(document.body.textContent).toBe("");
  view = { theme: "dark", providers: [P("Claude", "ok", W(10, "ok", null))] };
  await act(async () => { await vi.advanceTimersByTimeAsync(2100); });
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  const flags = call.mock.calls.filter((c) => c[0] === "taskbar_view").map((c) => (c[1] as { rendered: boolean }).rendered);
  expect(flags.filter(Boolean)).toHaveLength(1);
  expect(flags[flags.length - 1]).toBe(false);
});

test("last known values are marked and a 5h window without a value reads as not open", async () => {
  setLang("en");
  view = { theme: "dark", providers: [{ ...P("Claude", "ok", W(40, "ok", NOW + 3600), W(20, "ok", null)), stale: true }, P("Codex", "ok", { pct: null, severity: "idle", resetsAt: null } as never, W(1, "ok", null))] };
  await mount();
  const [claude, codex] = Array.from(document.querySelectorAll(".taskbar-strip .p"));
  expect(claude.firstElementChild!.textContent).toBe("Claude ~40% · ~20%");
  expect(screen.getByText("~40%").className).toBe("idle-t stale");
  expect(document.querySelector(".taskbar-strip .r")!.className).toBe("r stale");
  expect(codex.firstElementChild!.textContent).toBe("Codex — · 1%");
  expect(codex.querySelector(".r")!.textContent).toBe("5h: not open · —");
});
