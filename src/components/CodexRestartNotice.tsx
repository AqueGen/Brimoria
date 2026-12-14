import { useEffect, useRef, useState } from "react";
import { t } from "../i18n";
import { listen } from "../state/tauri";
import { Icon } from "./Icon";

const SEEN = "codexRestartNoticeSeen";
export const restartNoticeSeen = () => { try { return localStorage.getItem(SEEN) === "1"; } catch { return false; } };
export const markRestartNoticeSeen = () => { try { localStorage.setItem(SEEN, "1"); } catch { /* storage off: show again next time */ } };
export function onRestartNoticeSeen(hide: () => void) {
  const seen = (e: StorageEvent) => { if (e.key === SEEN && e.newValue === "1") hide(); };
  window.addEventListener("storage", seen);
  return () => window.removeEventListener("storage", seen);
}

export function CodexRestartNotice({ visible, dismiss }: { visible?: boolean; dismiss?: () => void } = {}) {
  if (visible !== undefined) return visible && <RestartCallout dismiss={dismiss!} />;
  return <ListeningNotice />;
}

function ListeningNotice() {
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    let active = true;
    const subscription = listen("codex-restart-required", () => {
      if (active && !restartNoticeSeen()) setVisible(true);
    }).catch(() => undefined);
    const offSeen = onRestartNoticeSeen(() => setVisible(false));
    return () => {
      active = false;
      offSeen();
      void subscription.then(unlisten => unlisten?.());
    };
  }, []);

  return visible && <RestartCallout compact dismiss={() => { markRestartNoticeSeen(); setVisible(false); }} />;
}

function RestartCallout({ compact = false, dismiss }: { compact?: boolean; dismiss: () => void }) {
  const notice = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!compact) notice.current?.scrollIntoView?.({ block: "nearest" });
  }, [compact]);
  return <div ref={notice} className="notice restart-notice">
    <div className="restart-copy"><Icon name="alert" /><div><strong>{t("ui.restartTitle")}</strong><span role="status">{t(compact ? "ui.popupRestart" : "switch.codexRestart")}</span></div></div>
    <button type="button" className="btn small" onClick={dismiss}>{t("ui.gotIt")}</button>
  </div>;
}
