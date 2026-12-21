import { useEffect, useRef, useState } from "react";
import { call } from "../state/tauri";
import { t } from "../i18n";
import { hhmm } from "../components/format";

type Severity = "ok" | "warn" | "crit" | "idle";
type Window = { pct: number | null; severity: Severity; resetsAt: number | null };
type Provider = { name: string; severity: Severity; stale?: boolean; windows: Window[] };
type View = { providers: Provider[]; theme: "light" | "dark" };

function resetText(at: number, now: number) {
  const left = at - now;
  if (left < 86400) return `↻${hhmm(at)}`;
  const days = Math.floor(left / 86400), hours = Math.floor((left % 86400) / 3600);
  return `↻${[t("taskbar.days", { n: days }), hours ? t("taskbar.hours", { n: hours }) : ""].filter(Boolean).join(" ")}`;
}

export function Strip() {
  const [view, setView] = useState<View | null>(null);
  const [now, setNow] = useState(() => Date.now() / 1000);
  const painted = useRef(false);
  const sent = useRef(false);
  const pollRef = useRef<() => Promise<void>>(async () => {});

  useEffect(() => {
    let live = true;
    const poll = async () => {
      const rendered = painted.current && !sent.current;
      try {
        const v = await call<View | null>("taskbar_view", { rendered });
        if (!live) return;
        if (v) {
          if (rendered) sent.current = true;
          setView(v);
        }
      } catch {}
      if (live) setNow(Date.now() / 1000);
    };
    pollRef.current = poll;
    void poll();
    const id = setInterval(() => void poll(), 2000);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, []);

  const hasView = view !== null;
  useEffect(() => {
    if (!hasView || painted.current) return;
    const raf = requestAnimationFrame(() => {
      painted.current = true;
      void pollRef.current();
    });
    return () => cancelAnimationFrame(raf);
  }, [hasView]);

  useEffect(() => {
    const theme = view?.theme ?? "dark";
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
  }, [view?.theme]);

  const cells = (view?.providers ?? []).map((p) => {
    const resets = p.windows.length
      ? p.windows.map((w) => (w.pct == null ? "—" : w.resetsAt != null ? resetText(w.resetsAt, now) : "—")).join(" · ")
      : "\u00a0";
    return (
      <div className="p" key={p.name} title={p.windows.some(w => w.pct == null) ? t("taskbar.noWindow") : undefined}>
        {p.windows.length ? (
          <span>
            {`${p.name} `}
            {p.windows.map((w, i) => (
              <span key={i}>
                {i > 0 && " · "}
                {w.pct == null ? <span className="idle-t">—</span> : <span className={p.stale ? "idle-t" : `${w.severity}-t`}>{`${p.stale ? "~" : ""}${w.pct}%`}</span>}
              </span>
            ))}
          </span>
        ) : (
          <span className={`${p.severity}-t`}>{`${p.name} —`}</span>
        )}
        <span className="r">{resets}</span>
      </div>
    );
  });

  if (!view) return null;
  return (
    <div className="taskbar-strip" onClick={() => void call("taskbar_click").catch(() => {})}>
      {cells.length ? cells : <div className="p"><span>Brimoria —</span></div>}
    </div>
  );
}
