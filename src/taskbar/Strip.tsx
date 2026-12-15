import { useEffect, useRef, useState } from "react";
import { call } from "../state/tauri";
import { t } from "../i18n";
import { hhmm } from "../components/format";

type Provider = { name: string; pct: number | null; severity: "ok" | "warn" | "crit" | "idle"; resetsAt: number | null };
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
    void poll();
    const id = setInterval(() => void poll(), 2000);
    const raf = requestAnimationFrame(() => {
      painted.current = true;
      void poll();
    });
    return () => {
      live = false;
      clearInterval(id);
      cancelAnimationFrame(raf);
    };
  }, []);

  useEffect(() => {
    const theme = view?.theme ?? "dark";
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
  }, [view?.theme]);

  const cells = (view?.providers ?? []).map((p) => {
    const due = p.resetsAt != null && p.resetsAt <= now;
    const pct = due ? 0 : p.pct;
    const level = due ? "ok" : p.severity;
    return (
      <div className="p" key={p.name}>
        <span className={`${level}-t`}>{`${p.name} ${pct == null ? "—" : `${Math.round(pct)}%`}`}</span>
        <span className="r">{!due && p.resetsAt != null ? resetText(p.resetsAt, now) : "\u00a0"}</span>
      </div>
    );
  });

  return (
    <div className="strip" onClick={() => void call("taskbar_click").catch(() => {})}>
      {cells.length ? cells : <div className="p"><span>Brimoria —</span></div>}
    </div>
  );
}
