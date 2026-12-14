use crate::domain::LimitWindow;
use crate::poller::AccountView;

pub const MIN_WAIT_S: u64 = 60;

#[derive(Default)]
pub struct Pace {
    last: Option<(String, i64, Vec<LimitWindow>)>,
    wait: Option<u64>,
}

impl Pace {
    pub fn observe(&mut self, active: Option<&AccountView>, threshold: impl Fn(&str) -> f64) {
        let Some(account) = active.filter(|a| a.updated_at > 0) else {
            self.last = None;
            self.wait = None;
            return;
        };
        match &self.last {
            Some((key, at, _)) if *key == account.key && account.updated_at <= *at => return,
            Some((key, at, windows)) if *key == account.key => {
                let elapsed = (account.updated_at - at) as f64;
                self.wait = account.windows.iter().filter_map(|window| {
                    let before = windows.iter().find(|w| w.kind == window.kind && w.resets_at == window.resets_at)?;
                    let rate = (window.used_percent - before.used_percent) / elapsed;
                    (rate > 0.0).then(|| ((threshold(&window.kind) - window.used_percent).max(0.0) / rate / 3.0) as u64)
                }).min();
            }
            _ => self.wait = None,
        }
        self.last = Some((account.key.clone(), account.updated_at, account.windows.clone()));
    }

    pub fn wait(&self, cadence: u64) -> u64 {
        self.wait.map_or(cadence, |wait| wait.clamp(MIN_WAIT_S.min(cadence), cadence))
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
            pace.observe(Some(&active(at, used, 10.0)), |_| 90.0);
        }
        pace.wait(300)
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
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| 90.0);
        let mut after_reset = active(1_300, 60.0, 10.0);
        after_reset.windows[0].resets_at = Some(200_000);
        after_reset.windows[1].used_percent = 10.0;
        pace.observe(Some(&after_reset), |_| 90.0);
        assert_eq!(pace.wait(300), 300);
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| 90.0);
        let mut other = active(1_300, 80.0, 10.0);
        other.key = "b".into();
        pace.observe(Some(&other), |_| 90.0);
        assert_eq!(pace.wait(300), 300);
    }

    #[test]
    fn the_same_sample_seen_again_keeps_the_last_pace() {
        let mut pace = Pace::default();
        pace.observe(Some(&active(1_000, 40.0, 10.0)), |_| 90.0);
        pace.observe(Some(&active(1_300, 60.0, 10.0)), |_| 90.0);
        pace.observe(Some(&active(1_300, 60.0, 10.0)), |_| 90.0);
        assert_eq!(pace.wait(300), 150);
        assert_eq!(pace.wait(120), 120, "the setting stays the upper bound");
    }
}
