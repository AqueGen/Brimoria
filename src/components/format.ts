import { lang, t } from "../i18n";
import type { AccountView } from "../state/types";

export const locale = () => (lang === "en" ? "en-GB" : lang);

export function hhmm(sec: number) {
  const d = new Date(sec * 1000);
  return d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
}

export function dayMonth(sec: number) {
  const d = new Date(sec * 1000);
  const opts: Intl.DateTimeFormatOptions = { day: "numeric", month: "short" };
  if (lang !== "en") return d.toLocaleDateString(lang, opts);
  const p = new Intl.DateTimeFormat("en-US", opts).formatToParts(d);
  const get = (type: string) => p.find((x) => x.type === type)?.value;
  return `${get("day")} ${get("month")}`;
}

export function resetTime(at: number, now: number, shortWindow: boolean) {
  if (at <= now) return t("ui.resetDue");
  if (!shortWindow) {
    const weekday = at - now <= 7 * 86400
      ? new Intl.DateTimeFormat(locale(), { weekday: "short" }).format(at * 1000)
      : dayMonth(at);
    return t("ui.resetAt", { date: `${weekday} ${hhmm(at)}` });
  }
  const total = Math.ceil((at - now) / 60);
  const hours = Math.floor(total / 60);
  const minutes = total % 60;
  const duration = [
    hours ? t("ui.hoursShort", { n: hours }) : "",
    minutes ? t("ui.minutesShort", { n: minutes }) : "",
  ].filter(Boolean).join(" ").replace(/ /g, " ");
  return t("ui.resetIn", { duration });
}

export function ago(at: number, now: number) {
  const elapsed = Math.max(0, now - at);
  const relative = new Intl.RelativeTimeFormat(lang, { numeric: "auto" });
  if (elapsed < 60) return relative.format(-elapsed, "second");
  if (elapsed < 3600) return relative.format(-Math.floor(elapsed / 60), "minute");
  if (elapsed < 86400) return relative.format(-Math.floor(elapsed / 3600), "hour");
  return dayMonth(at);
}

export function span(seconds: number) {
  if (seconds < 60) return t("ui.secondsShort", { n: Math.max(0, Math.round(seconds)) });
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return t("ui.minutesShort", { n: minutes });
  const hours = Math.floor(minutes / 60), rest = minutes % 60;
  return [t("ui.hoursShort", { n: hours }), rest ? t("ui.minutesShort", { n: rest }) : ""].filter(Boolean).join(" ");
}

export function age(at: number, now: number) {
  const elapsed = Math.max(0, now - at);
  if (elapsed < 3600) return span(elapsed);
  if (elapsed < 86400) return t("ui.hoursShort", { n: Math.floor(elapsed / 3600) });
  return dayMonth(at);
}

export function usageWindowLabel(kind: string) {
  const model = kind.startsWith("weekly:") ? kind.slice("weekly:".length) : "";
  if (model) return t("usage.weeklyModel", { model: model === "unknown" ? t("details.unknown") : model });
  if (kind.startsWith("5h:")) return `${t("table.h5")} – ${kind.slice(3)}`;
  return kind;
}

export function backAt(a: AccountView): number | null {
  const quota = a.provider?.quotaState;
  if (!a.blocked || quota && quota !== "exhausted") return null;
  const over = a.windows
    .filter((w) => w.usedPercent >= (quota === "exhausted" ? 100 : 90) && w.resetsAt != null)
    .map((w) => w.resetsAt as number);
  if (over.length) return Math.min(...over);
  return quota ? null : a.windows.find((w) => w.kind === "weekly")?.resetsAt ?? null;
}
