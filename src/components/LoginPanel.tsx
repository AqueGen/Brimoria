import { useEffect, useRef, useState } from "react";
import { errorMessage, t } from "../i18n";
import { call, listen } from "../state/tauri";
import type { Service } from "../state/types";
import { orderError, type Placement } from "../state/accountOrder";

interface Done {
  ok: boolean;
  key?: string;
  error?: string;
}

export function LoginPanel({
  service = "codex",
  masked = false,
  placement,
  enrollmentOnly = false,
  onClose,
  onAdded,
  onError,
}: {
  service?: Service;
  masked?: boolean;
  placement?: Placement;
  enrollmentOnly?: boolean;
  onClose: () => void;
  onAdded: (key: string) => void;
  onError: (message: string) => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const [phase, setPhase] = useState("waiting_for_browser");
  const [link, setLink] = useState<{ url: string; returns: boolean }>();
  const [fallbackOpen, setFallbackOpen] = useState(false);
  const [needsCode, setNeedsCode] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>();
  const codeInput = useRef<HTMLInputElement>(null);
  const [cancelling, setCancelling] = useState(false);
  const started = useRef(false);

  useEffect(() => {
    let live = true;
    const offs: (() => void)[] = [];
    const track = (p: Promise<() => void>) =>
      p.then((off) => {
        if (live) offs.push(off);
        else off();
      });
    Promise.all([
      track(listen<{service: Service; phase: string}>("login-progress", e => {if (e.service === service) setPhase(e.phase);})),
      ...(service === "claude" ? [track(listen<{ kind: "browser" | "opened"; url: string } | { kind: "code" } | { kind: "rejected" }>("claude-login-prompt", prompt => {
        if (prompt.kind === "opened") setLink({ url: prompt.url, returns: true });
        else if (prompt.kind === "browser") setLink(current => current ?? { url: prompt.url, returns: false });
        else if (prompt.kind === "code") setNeedsCode(true);
        else setFeedback({ text: t("login.claudeCodeRejected"), error: true });
      }))] : []),
      track(
        listen<{ line: string }>("login-output", (e) => {
          if (service === "codex") setLink({ url: e.line, returns: true });
        }),
      ),
      track(
        listen<Done>("login-done", (d) => {
          if (d.ok) onAdded(d.key ?? "account");
          else setError(d.error === "login.claudeTimeout" || d.error === "login.expired" ? t(d.error)
            : d.error ? (d.error.startsWith("order.") ? orderError(d.error) : errorMessage(d.error)) : t("login.failed"));
        }),
      ),
    ])
      .then(() => {
        if (!live || started.current) return;
        started.current = true;
        const enrollment = { ...(placement && { placement }), ...(enrollmentOnly && { enrollmentOnly }) };
        return service === "codex" ? (placement || enrollmentOnly ? call("start_codex_login", enrollment) : call("start_codex_login"))
          : call("start_account_login", {service, alias:null, ...enrollment});
      })
      .catch((e) => {
        if (!live) return;
        onClose();
        onError(String(e));
      });
    return () => {
      live = false;
      offs.forEach((off) => off());
    };
  }, [onAdded, onClose, onError, service, placement, enrollmentOnly]);

  const status = phase === "verifying" ? t("login.verifying")
    : link || needsCode ? t("login.browser") : t("login.waitingForLink");

  const openBrowser = async () => {
    setFeedback(undefined);
    try { await (service === "claude" ? call("open_claude_login_url") : call("open_codex_login_url", { url: link?.url })); }
    catch { setFeedback({ text: t("login.openFailed"), error: true }); }
  };
  const copyLink = async () => {
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link.url);
      setFeedback({ text: t("login.linkCopied") });
    } catch { setFeedback({ text: t("login.linkCopyFailed"), error: true }); }
  };
  const submitCode = async () => {
    const input = codeInput.current;
    if (!input || submitting) return;
    const code = input.value.trim();
    input.value = "";
    setSubmitting(true);
    setFeedback(undefined);
    try {
      await call("submit_claude_login_code", { code });
      setFeedback(current => current?.error ? current : { text: t("login.claudeCodeSent") });
    } catch (e) {
      setFeedback({ text: t(e === "login.invalidClaudeCode" ? "login.invalidClaudeCode" : "login.claudeInputUnavailable"), error: true });
      input.focus();
    } finally { setSubmitting(false); }
  };

  const cancel = async () => {
    setCancelling(true);
    try {await call("cancel_account_login"); onClose();}
    catch (e) {onError(String(e));}
    finally {setCancelling(false);}
  };

  return (
    <div className="login-panel">
      <h3>{t(service === "claude" ? "login.claudeTitle" : "login.title")}</h3>
      {!error && <p className="quiet status" role="status">{status}</p>}
      {(link || needsCode) && !error && phase !== "verifying" && <details className="claude-login-fallback" open={fallbackOpen}>
        <summary onClick={event => { event.preventDefault(); setFallbackOpen(open => !open); }}>{t(link?.returns ? "login.noTab" : "login.claudeFallback")}</summary>
        <div className="claude-login-fallback-body">
        {link && <>
          <code className="claude-login-url mono" title={link.url}>{link.url}</code>
          <div className="panel-actions">
            <button className="btn" onClick={() => void openBrowser()}>{t("login.openBrowser")}</button>
            <button className="btn" onClick={() => void copyLink()}>{t("login.copyLink")}</button>
          </div>
        </>}
        {needsCode && !link?.returns && <form className="claude-login-code" onSubmit={event => { event.preventDefault(); void submitCode(); }}>
          <label>{t("login.pasteClaudeCode")}
            <input ref={codeInput} type="password" autoComplete="off" maxLength={2048} required readOnly={submitting} />
          </label>
          <button className="btn" disabled={submitting}>{t("login.submitClaudeCode")}</button>
        </form>}
        </div>
      </details>}
      {feedback && <p className={feedback.error ? "err" : "quiet"} role={feedback.error ? "alert" : "status"}>{feedback.text}</p>}
      {error && <p className="err" role="alert">{masked && service !== "claude" ? t("login.failed") : error}</p>}
      <div className="panel-actions">
        {error ? (
          <button className="btn" onClick={onClose}>
            {t("login.close")}
          </button>
        ) : (
          <button className="btn" disabled={cancelling} onClick={() => void cancel()}>
            {t("login.cancel")}
          </button>
        )}
      </div>
    </div>
  );
}
