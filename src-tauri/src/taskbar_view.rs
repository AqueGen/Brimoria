use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::commands::AppState;
use crate::domain::{Service, Severity, severity};
use crate::poller::Snapshot;
use crate::tray::{AccountStatus, account_status};

#[derive(Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskbarView {
    pub providers: Vec<TaskbarProvider>,
    pub theme: &'static str,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskbarProvider {
    pub name: &'static str,
    pub pct: Option<u8>,
    pub severity: &'static str,
    pub resets_at: Option<i64>,
}

fn provider(snap: &Snapshot, now: i64, service: Service, name: &'static str) -> Option<TaskbarProvider> {
    let account = snap.accounts.iter().find(|a| a.active && a.service == service)?;
    Some(match account_status(account, now) {
        AccountStatus::Alert => TaskbarProvider { name, pct: None, severity: "crit", resets_at: None },
        AccountStatus::Idle => TaskbarProvider { name, pct: None, severity: "idle", resets_at: None },
        AccountStatus::Value { pct, resets_at } => {
            let rounded = pct.round().clamp(0.0, 100.0);
            let severity = match severity(rounded, false) {
                Severity::Ok => "ok",
                Severity::Warn => "warn",
                Severity::Crit => "crit",
            };
            TaskbarProvider { name, pct: Some(rounded as u8), severity, resets_at: resets_at.filter(|&at| at > now) }
        }
    })
}

pub fn view_of(snap: &Snapshot, now: i64, light: bool) -> TaskbarView {
    TaskbarView {
        providers: [(Service::Claude, "Claude"), (Service::Codex, "Codex")]
            .into_iter()
            .filter_map(|(service, name)| provider(snap, now, service, name))
            .collect(),
        theme: if light { "light" } else { "dark" },
    }
}

#[tauri::command]
pub fn taskbar_view(app: AppHandle, rendered: bool) -> Option<TaskbarView> {
    let state = app.try_state::<AppState>()?;
    if rendered {
        crate::taskbar_strip::mark_rendered();
    }
    Some(view_of(&state.snapshot(), crate::poller::unix_now(), crate::taskbar_strip::light_taskbar()))
}

#[tauri::command]
pub fn taskbar_click(app: AppHandle) {
    crate::tray::toggle_popup_at(&app, crate::taskbar_strip::strip_rect());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::LimitWindow;
    use crate::poller::AccountView;

    fn account(service: Service, active: bool, used: f64, resets_at: Option<i64>) -> AccountView {
        AccountView {
            service,
            key: "k".into(),
            email: "secret@example.com".into(),
            plan: "team".into(),
            active,
            saved: true,
            disabled: false,
            windows: vec![LimitWindow { kind: "5h".into(), used_percent: used, resets_at }],
            credits: vec![],
            blocked: false,
            headroom: 0.0,
            free_at: None,
            error: None,
            updated_at: 0,
            provider: None,
        }
    }

    fn snap(accounts: Vec<AccountView>) -> Snapshot {
        Snapshot { accounts, taken_at: 1000, observations: vec![] }
    }

    fn p(name: &'static str, pct: Option<u8>, severity: &'static str, resets_at: Option<i64>) -> TaskbarProvider {
        TaskbarProvider { name, pct, severity, resets_at }
    }

    #[test]
    fn both_providers() {
        let s = snap(vec![
            account(Service::Codex, true, 40.0, Some(2000)),
            account(Service::Claude, true, 72.0, Some(1500)),
        ]);
        assert_eq!(
            view_of(&s, 1000, false).providers,
            [p("Claude", Some(72), "warn", Some(1500)), p("Codex", Some(40), "ok", Some(2000))]
        );
    }

    #[test]
    fn blocked_is_crit_without_pct() {
        let mut a = account(Service::Claude, true, 10.0, Some(5));
        a.blocked = true;
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", None, "crit", None)]);
    }

    #[test]
    fn error_is_crit_without_pct() {
        let mut a = account(Service::Codex, true, 10.0, Some(5));
        a.error = Some("needs login".into());
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Codex", None, "crit", None)]);
    }

    #[test]
    fn idle_without_pct() {
        let mut a = account(Service::Claude, true, 10.0, None);
        a.windows.clear();
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", None, "idle", None)]);
    }

    #[test]
    fn inactive_accounts_ignored() {
        assert!(view_of(&snap(vec![account(Service::Claude, false, 50.0, None)]), 1000, false).providers.is_empty());
    }

    #[test]
    fn rounded_pct_decides_severity() {
        let s = snap(vec![account(Service::Claude, true, 89.6, None), account(Service::Codex, true, 69.5, None)]);
        assert_eq!(
            view_of(&s, 1000, true).providers,
            [p("Claude", Some(90), "crit", None), p("Codex", Some(70), "warn", None)]
        );
    }

    #[test]
    fn passed_reset_uses_current_time() {
        let mut a = account(Service::Claude, true, 85.0, Some(1500));
        a.windows.push(LimitWindow { kind: "weekly".into(), used_percent: 80.0, resets_at: Some(9000) });
        let s = snap(vec![a]);
        assert_eq!(view_of(&s, 1000, false).providers, [p("Claude", Some(85), "warn", Some(1500))]);
        assert_eq!(view_of(&s, 1600, false).providers, [p("Claude", Some(80), "warn", Some(9000))]);
    }

    #[test]
    fn expired_reset_is_dropped() {
        let s = snap(vec![account(Service::Claude, true, 85.0, Some(1500))]);
        assert_eq!(view_of(&s, 1500, false).providers, [p("Claude", Some(0), "ok", None)]);
    }

    #[test]
    fn view_has_no_identity() {
        let mut broken = account(Service::Codex, true, 10.0, None);
        broken.error = Some("token key secret@example.com".into());
        let json = serde_json::to_string(&view_of(&snap(vec![account(Service::Claude, true, 50.0, None), broken]), 1000, true)).unwrap();
        for forbidden in ["@", "example", "error", "key", "token"] {
            assert!(!json.contains(forbidden), "{forbidden} in {json}");
        }
    }
}
