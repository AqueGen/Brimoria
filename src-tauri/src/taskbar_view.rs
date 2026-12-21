use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::commands::AppState;
use crate::domain::{Service, Severity, effective_used, severity};
use crate::poller::{AccountView, Snapshot};
use crate::tray::{AccountStatus, account_status, fullest};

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
    pub stale: bool,
    pub windows: Vec<TaskbarWindow>,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskbarWindow {
    pub pct: Option<u8>,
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
    let Some(w) = account.windows.iter().find(|w| w.kind == kind) else {
        return (kind == "5h" && unopened_5h(account)).then_some(TaskbarWindow { pct: None, severity: "idle", resets_at: None });
    };
    let rounded = effective_used(w, now).round().clamp(0.0, 100.0);
    Some(TaskbarWindow { pct: Some(rounded as u8), severity: severity_name(rounded), resets_at: w.resets_at.filter(|&at| at > now) })
}

fn unopened_5h(account: &AccountView) -> bool {
    account.service == Service::Claude
        && account.provider.as_ref().is_some_and(|p| p.health == crate::claude::http::Health::Fresh
            && p.usage.as_ref().is_some_and(|usage| !usage.windows.iter().any(|w| w.kind == "5h" && w.used_percent.is_some())))
}

fn last_known(account: &AccountView) -> bool {
    !account.blocked
        && account.provider.as_ref().is_some_and(|p| p.health == crate::claude::http::Health::Stale
            && p.request.as_ref().is_none_or(|r| r.outcome.is_none_or(crate::claude::poller::transient)))
        && account.error.as_deref().is_none_or(|error| error == "Claude usage unavailable")
}

fn provider(snap: &Snapshot, now: i64, service: Service, name: &'static str) -> Option<TaskbarProvider> {
    let account = snap.accounts.iter().find(|a| a.active && a.service == service)?;
    let stale = last_known(account);
    let status = if stale {
        fullest(account, now).map_or(AccountStatus::Idle, |(_, pct, resets_at)| AccountStatus::Value { pct, resets_at })
    } else {
        account_status(account, now)
    };
    Some(match status {
        AccountStatus::Alert => TaskbarProvider { name, severity: "crit", stale: false, windows: vec![] },
        AccountStatus::Idle => TaskbarProvider { name, severity: "idle", stale: false, windows: unopened_5h(account).then(|| window(account, now, "5h")).flatten().into_iter().collect() },
        AccountStatus::Value { pct, .. } => TaskbarProvider {
            name,
            severity: severity_name(pct.round()),
            stale,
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
        TaskbarProvider { name, severity, stale: false, windows }
    }

    fn w(pct: u8, severity: &'static str, resets_at: Option<i64>) -> TaskbarWindow {
        TaskbarWindow { pct: Some(pct), severity, resets_at }
    }

    fn claude_metadata(health: crate::claude::http::Health, usage: Option<crate::claude::usage::Usage>) -> crate::poller::ProviderMetadata {
        crate::poller::ProviderMetadata {
            identity: None, id: None, alias: None, usage, health, request: None, refresh: None,
            quota_state: crate::automation::observation::QuotaState::Unknown, verified: true, available_credit_count: None,
            quota_observed: false, credits_associated: false, fresh_for: 0,
        }
    }

    fn unopened_5h() -> crate::claude::usage::Usage {
        crate::claude::usage::Usage { usage_allowed: None, windows: vec![
            crate::claude::usage::UsageWindow { kind: "5h".into(), used_percent: None, resets_at: None, active: Some(true) },
            crate::claude::usage::UsageWindow { kind: "weekly".into(), used_percent: Some(1.0), resets_at: Some(90_000), active: Some(true) },
        ] }
    }

    #[test]
    fn last_known_values_show_as_stale_instead_of_an_alert() {
        let mut a = account(Service::Claude, true, 40.0, Some(1500));
        weekly(&mut a, 23.0, Some(90_000));
        a.error = Some("Claude usage unavailable".into());
        a.provider = Some(claude_metadata(crate::claude::http::Health::Stale, None));
        let mut expected = p("Claude", "ok", vec![w(40, "ok", Some(1500)), w(23, "ok", Some(90_000))]);
        expected.stale = true;
        assert_eq!(view_of(&snap(vec![a.clone()]), 1000, false).providers, [expected]);
        a.error = Some("needs login".into());
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", "crit", vec![])]);
    }

    #[test]
    fn last_known_values_never_hide_an_access_failure_or_a_lone_unopened_5h() {
        let mut a = account(Service::Claude, true, 40.0, Some(1500));
        a.error = Some("Claude usage unavailable".into());
        let mut metadata = claude_metadata(crate::claude::http::Health::Stale, None);
        metadata.request = Some(crate::claude::http::RequestMetadata {
            operation: crate::claude::http::Operation::Usage, source: crate::claude::http::Source::OAuthUsage, timestamp: 1000,
            outcome: Some(crate::claude::http::Failure::OrganizationPolicy), status: Some(403), last_success: None, retry_at: None,
        });
        a.provider = Some(metadata);
        assert_eq!(view_of(&snap(vec![a]), 1000, false).providers, [p("Claude", "crit", vec![])]);
        let mut lone = account(Service::Claude, true, 0.0, None);
        lone.windows.clear();
        lone.provider = Some(claude_metadata(crate::claude::http::Health::Fresh, Some(crate::claude::usage::Usage { usage_allowed: None, windows: vec![
            crate::claude::usage::UsageWindow { kind: "5h".into(), used_percent: None, resets_at: None, active: None },
        ] })));
        assert_eq!(view_of(&snap(vec![lone]), 1000, false).providers, [p("Claude", "idle", vec![TaskbarWindow { pct: None, severity: "idle", resets_at: None }])]);
    }

    #[test]
    fn last_known_window_past_its_reset_shows_zero() {
        let mut a = account(Service::Claude, true, 85.0, Some(1500));
        a.error = Some("Claude usage unavailable".into());
        a.provider = Some(claude_metadata(crate::claude::http::Health::Stale, None));
        let mut expected = p("Claude", "ok", vec![w(0, "ok", None)]);
        expected.stale = true;
        assert_eq!(view_of(&snap(vec![a]), 2000, false).providers, [expected]);
    }

    #[test]
    fn a_5h_window_without_a_value_shows_as_not_open() {
        let mut a = account(Service::Claude, true, 0.0, None);
        a.windows = vec![LimitWindow { kind: "weekly".into(), used_percent: 1.0, resets_at: Some(90_000) }];
        a.provider = Some(claude_metadata(crate::claude::http::Health::Fresh, Some(unopened_5h())));
        assert_eq!(
            view_of(&snap(vec![a]), 1000, false).providers,
            [p("Claude", "ok", vec![TaskbarWindow { pct: None, severity: "idle", resets_at: None }, w(1, "ok", Some(90_000))])]
        );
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
