use crate::domain::LimitWindow;
use crate::poller::AccountView;

pub const MIN_WAIT_S: u64 = 60;

/// Claude rows carry a verified identity; an unverified Claude row gives no baseline. Codex rows are keyed by their email.
fn owner(account: &AccountView) -> Option<String> {
    if account.service != crate::domain::Service::Claude {
        return Some(account.email.clone());
    }
    account.provider.as_ref()?.identity.as_ref()
        .map(|identity| format!("{}/{}", identity.account_uuid, identity.organization_uuid))
}

#[derive(Default)]
pub struct Pace {
    last: Option<(String, String, i64, Vec<LimitWindow>)>,
    wait: Option<u64>,
}

impl Pace {
    pub fn observe(&mut self, active: Option<&AccountView>, threshold: impl Fn(&str) -> Option<f64>) {
        let Some((account, owner)) = active.filter(|a| a.updated_at > 0).and_then(|a| Some((a, owner(a)?))) else {
            self.last = None;
            self.wait = None;
            return;
        };
        match &self.last {
            Some((key, known, at, _)) if *key == account.key && *known == owner && account.updated_at <= *at => return,
            Some((key, known, at, windows)) if *key == account.key && *known == owner => {
                let elapsed = (account.updated_at - at) as f64;
                self.wait = account.windows.iter().filter_map(|window| {
                    let limit = threshold(&window.kind)?;
                    let before = windows.iter().find(|w| w.kind == window.kind && w.resets_at == window.resets_at)?;
                    let rate = (window.used_percent - before.used_percent) / elapsed;
                    (rate > 0.0).then(|| ((limit - window.used_percent).max(0.0) / rate / 3.0) as u64)
                }).min();
            }
            _ => self.wait = None,
        }
        self.last = Some((account.key.clone(), owner, account.updated_at, account.windows.clone()));
    }

    /// The adaptive step, when usage is growing, never shorter than `floor`.
    pub fn step(&self, floor: u64) -> Option<u64> {
        self.wait.map(|wait| wait.max(floor))
    }

    /// Seconds until the next check, counted from the last reading so an early wake does not push it back.
    pub fn wait(&self, cadence: u64, floor: u64, now: i64) -> u64 {
        let step = self.step(floor.min(cadence)).map_or(cadence, |step| step.min(cadence));
        let due = self.last.as_ref().map_or(now, |(_, _, at, _)| at + step as i64);
        if due > now { (due - now) as u64 } else { step }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Service;

    fn active(updated_at: i64, five: f64, weekly: f64) -> AccountView {
        AccountView {
            service: Service::Codex, key: "a".into(), email: "a@x.test".into(), plan: String::new(),
            active: true, saved: true, disabled: false,
            windows: vec![
                LimitWindow { kind: "5h".into(), used_percent: five, resets_at: Some(100_000) },
                LimitWindow { kind: "weekly".into(), used_percent: weekly, resets_at: Some(900_000) },
            ],
            credits: vec![], blocked: false, headroom: 0.0, free_at: None, error: None, updated_at, provider: None,
        }
    }

    fn paced(samples: &[(i64, f64)]) -> u64 {
        let mut pace = Pace::default();
        for &(at, used) in samples {
            pace.observe(Some(&active(at, used, 10.0)), |_| Some(90.0));
        }
        pace.wait(300, MIN_WAIT_S, samples.last().map_or(0, |s| s.0))
    }

    #[test]
    fn idle_or_unknown_usage_keeps_the_configured_interval() {
        assert_eq!(paced(&[]), 300);
        assert_eq!(paced(&[(1_000, 40.0)]), 300);
        assert_eq!(paced(&[(1_000, 40.0), (1_300, 40.0)]), 300);
    }

    #[test]
    fn slow_usage_far_from_the_threshold_keeps_the_configured_interval() {
        assert_eq!(paced(&[(1_000, 10.0), (1_300, 11.0)]), 300, "1% per 5 min, 79% left");
    }

    #[test]
    fn fast_usage_checks_sooner_on_any_plan() {
        assert_eq!(paced(&[(1_000, 40.0), (1_300, 60.0)]), 150, "4%/min, 30% left: a third of 7.5 min");
        assert_eq!(paced(&[(1_000, 10.0), (1_060, 50.0)]), 60, "40%/min on a small plan: floor of one minute");
        assert_eq!(paced(&[(1_000, 80.0), (1_300, 95.0)]), 60, "past the threshold");
    }

    #[test]
    fn a_reset_or_another_account_starts_over() {
        let mut pace = Pace::default();
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| Some(90.0));
        let mut after_reset = active(1_300, 60.0, 10.0);
        after_reset.windows[0].resets_at = Some(200_000);
        after_reset.windows[1].used_percent = 10.0;
        pace.observe(Some(&after_reset), |_| Some(90.0));
        assert_eq!(pace.wait(300, MIN_WAIT_S, 1_300), 300);
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| Some(90.0));
        let mut other = active(1_300, 80.0, 10.0);
        other.key = "b".into();
        pace.observe(Some(&other), |_| Some(90.0));
        assert_eq!(pace.wait(300, MIN_WAIT_S, 1_300), 300);
    }

    #[test]
    fn the_same_sample_seen_again_keeps_the_last_pace() {
        let mut pace = Pace::default();
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| Some(90.0));
        pace.observe(Some(&active(1_300, 60.0, 10.0)), |_| Some(90.0));
        pace.observe(Some(&active(1_300, 60.0, 10.0)), |_| Some(90.0));
        assert_eq!(pace.wait(300, MIN_WAIT_S, 1_300), 150);
        assert_eq!(pace.wait(120, MIN_WAIT_S, 1_300), 120, "the setting stays the upper bound");
    }

    #[test]
    fn an_early_wake_keeps_the_deadline_of_the_last_reading() {
        let mut pace = Pace::default();
        pace.observe(Some(&active(1_000, 10.0, 10.0)), |_| Some(90.0));
        pace.observe(Some(&active(1_060, 50.0, 10.0)), |_| Some(90.0));
        assert_eq!(pace.wait(300, MIN_WAIT_S, 1_115), 5, "a manual wake 55 s after the reading still checks at 60 s");
        assert_eq!(pace.wait(300, MIN_WAIT_S, 1_200), 60, "past due without a new reading waits a full step");
        assert_eq!(pace.wait(300, 120, 1_060), 120, "Claude keeps its request budget floor");
        let mut flat = Pace::default();
        flat.observe(Some(&active(1_000, 40.0, 10.0)), |_| Some(90.0));
        assert_eq!(flat.wait(150, 120, 1_100), 50, "flat usage also counts from the last reading");
    }

    #[test]
    fn a_different_owner_behind_the_same_key_starts_over() {
        let mut pace = Pace::default();
        pace.observe(Some(&active(1_000, 10.0, 10.0)), |_| Some(90.0));
        let mut other = active(1_300, 80.0, 10.0);
        other.email = "b@x.test".into();
        pace.observe(Some(&other), |_| Some(90.0));
        assert_eq!(pace.step(MIN_WAIT_S), None);
    }

    #[test]
    fn claude_rows_are_keyed_by_verified_owner_and_organization() {
        let claude = |at: i64, used: f64, org: Option<&str>| {
            let mut view = active(at, used, 10.0);
            view.service = Service::Claude;
            view.key = "claude:live".into();
            view.provider = Some(crate::poller::ProviderMetadata {
                identity: org.map(|org| crate::claude::credentials::ClaudeIdentity {
                    account_uuid: "u".into(), organization_uuid: org.into(), email: Some("a@x.test".into()), subscription: None,
                }),
                id: None, alias: None, usage: None, health: crate::claude::http::Health::Fresh, request: None, refresh: None,
                quota_state: crate::automation::observation::QuotaState::Unknown, verified: true, available_credit_count: None,
                quota_observed: true, credits_associated: false, fresh_for: 0,
            });
            view
        };
        let mut pace = Pace::default();
        pace.observe(Some(&claude(1_000, 10.0, Some("org-a"))), |_| Some(90.0));
        pace.observe(Some(&claude(1_300, 60.0, Some("org-b"))), |_| Some(90.0));
        assert_eq!(pace.step(MIN_WAIT_S), None, "another organization with the same email starts over");
        pace.observe(Some(&claude(1_600, 70.0, Some("org-b"))), |_| Some(90.0));
        assert_eq!(pace.step(MIN_WAIT_S), Some(200), "10% per 5 min, 20% left: a third of 10 min");
        pace.observe(Some(&claude(1_900, 80.0, None)), |_| Some(90.0));
        assert_eq!(pace.step(MIN_WAIT_S), None, "an unverified owner gives no baseline");
    }

    #[test]
    fn a_window_that_does_not_bind_is_ignored_and_a_model_threshold_is_used() {
        let mut pace = Pace::default();
        let threshold = |kind: &str| match kind { "weekly" => Some(45.0), _ => None };
        pace.observe(Some(&active(1_000, 10.0, 10.0)), threshold);
        pace.observe(Some(&active(1_300, 80.0, 30.0)), threshold);
        assert_eq!(pace.step(MIN_WAIT_S), Some(75), "only the bound weekly window: 15% left at 4%/min");
    }
}
