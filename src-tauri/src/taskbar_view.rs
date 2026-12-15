use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::commands::AppState;
use crate::domain::{Service, Severity, effective_used, severity};
use crate::poller::{AccountView, Snapshot};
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
    pub severity: &'static str,
    pub windows: Vec<TaskbarWindow>,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskbarWindow {
    pub pct: u8,
    pub severity: &'static str,
    pub resets_at: Option<i64>,
}

fn severity_name(pct: f64) -> &'static str {
    match severity(pct, false) {
        Severity::Ok => "ok",
        Severity::Warn => "warn",
        Severity::Crit => "crit",
    }
}

fn window(account: &AccountView, now: i64, kind: &str) -> Option<TaskbarWindow> {
    let w = account.windows.iter().find(|w| w.kind == kind)?;
    let rounded = effective_used(w, now).round().clamp(0.0, 100.0);
    Some(TaskbarWindow { pct: rounded as u8, severity: severity_name(rounded), resets_at: w.resets_at.filter(|&at| at > now) })
}

fn provider(snap: &Snapshot, now: i64, service: Service, name: &'static str) -> Option<TaskbarProvider> {
    let account = snap.accounts.iter().find(|a| a.active && a.service == service)?;
    Some(match account_status(account, now) {
        AccountStatus::Alert => TaskbarProvider { name, severity: "crit", windows: vec![] },
        AccountStatus::Idle => TaskbarProvider { name, severity: "idle", windows: vec![] },
        AccountStatus::Value { pct, .. } => TaskbarProvider {
            name,
            severity: severity_name(pct.round()),
            windows: ["5h", "weekly"].into_iter().filter_map(|kind| window(account, now, kind)).collect(),
        },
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

    fn p(name: &'static str, severity: &'static str, windows: Vec<TaskbarWindow>) -> TaskbarProvider {
        TaskbarProvider { name, severity, windows }
    }

    fn w(pct: u8, severity: &'static str, resets_at: Option<i64>) -> TaskbarWindow {
        TaskbarWindow { pct, severity, resets_at }
    }

    fn weekly(a: &mut AccountView, used: f64, resets_at: Option<i64>) {
        a.windows.push(LimitWindow { kind: "weekly".into(), used_percent: used, resets_at });
    }

    #[test]
    fn both_providers_with_both_windows() {
        let mut claude = account(Service::Claude, true, 4.0, Some(1500));
        weekly(&mut claude, 23.0, Some(90_000));
        let s = snap(vec![account(Service::Codex, true, 40.0, Some(2000)), claude]);
        assert_eq!(
            view_of(&s, 1000, false).providers,
            [
                p("Claude", "ok", vec![w(4, "ok", Some(1500)), w(23, "ok", Some(90_000))]),
                p("Codex", "ok", vec![w(40, "ok", Some(2000))]),
            ]
        );
    }

    #[test]
    fn provider_severity_is_the_fullest_window() {
        let mut a = account(Service::Claude, true, 10.0, None);
        weekly(&mut a, 72.0, None);
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", "warn", vec![w(10, "ok", None), w(72, "warn", None)])]);
    }

    #[test]
    fn other_window_kinds_are_skipped() {
        let mut a = account(Service::Codex, true, 10.0, None);
        a.windows.push(LimitWindow { kind: "opus".into(), used_percent: 99.0, resets_at: None });
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Codex", "ok", vec![w(10, "ok", None)])]);
    }

    #[test]
    fn blocked_is_crit_without_windows() {
        let mut a = account(Service::Claude, true, 10.0, Some(5));
        a.blocked = true;
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", "crit", vec![])]);
    }

    #[test]
    fn error_is_crit_without_windows() {
        let mut a = account(Service::Codex, true, 10.0, Some(5));
        a.error = Some("needs login".into());
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Codex", "crit", vec![])]);
    }

    #[test]
    fn idle_without_windows() {
        let mut a = account(Service::Claude, true, 10.0, None);
        a.windows.clear();
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", "idle", vec![])]);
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
            [p("Claude", "crit", vec![w(90, "crit", None)]), p("Codex", "warn", vec![w(70, "warn", None)])]
        );
    }

    #[test]
    fn passed_reset_drops_to_zero_without_reset_time() {
        let mut a = account(Service::Claude, true, 85.0, Some(1500));
        weekly(&mut a, 80.0, Some(9000));
        let s = snap(vec![a]);
        assert_eq!(view_of(&s, 1000, false).providers, [p("Claude", "warn", vec![w(85, "warn", Some(1500)), w(80, "warn", Some(9000))])]);
        assert_eq!(view_of(&s, 1500, false).providers, [p("Claude", "warn", vec![w(0, "ok", None), w(80, "warn", Some(9000))])]);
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
