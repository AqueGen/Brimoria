use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_positioner::{Position, WindowExt};

use crate::commands::AppState;
use crate::domain::{Severity, effective_used, severity};
use crate::i18n::{self, Lang, error_text, tr};
use crate::poller::{AccountView, Snapshot};

const TRAY_ID: &str = "main";
const SIZE: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Ok,
    Warn,
    Crit,
    Idle,
}

pub(crate) fn fullest(a: &AccountView, now: i64) -> Option<(&'static str, f64, Option<i64>)> {
    a.windows
        .iter()
        .filter_map(|w| {
            let kind = match w.kind.as_str() {
                "5h" => "5h",
                "weekly" => "weekly",
                _ => return None,
            };
            Some((kind, effective_used(w, now), w.resets_at))
        })
        .max_by(|x, y| x.1.total_cmp(&y.1))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum AccountStatus {
    Alert,
    Idle,
    Value { pct: f64, resets_at: Option<i64> },
}

fn is_stale(a: &AccountView) -> bool {
    a.provider.as_ref().is_some_and(|p| p.health != crate::claude::http::Health::Fresh)
}

pub(crate) fn account_status(a: &AccountView, now: i64) -> AccountStatus {
    if a.error.is_some() || a.blocked {
        return AccountStatus::Alert;
    }
    if is_stale(a) {
        return AccountStatus::Idle;
    }
    match fullest(a, now) {
        Some((_, pct, resets_at)) => AccountStatus::Value { pct, resets_at },
        None => AccountStatus::Idle,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayFace {
    Mark(TrayState),
    Digits(u8, TrayState),
}

fn status_key(s: &AccountStatus) -> (u8, f64) {
    match *s {
        AccountStatus::Alert => (4, 0.0),
        AccountStatus::Idle => (0, 0.0),
        AccountStatus::Value { pct, .. } => (
            match severity(pct.round(), false) {
                Severity::Ok => 1,
                Severity::Warn => 2,
                Severity::Crit => 3,
            },
            pct,
        ),
    }
}

pub(crate) fn tray_face(snap: &Snapshot) -> TrayFace {
    let deciding = snap
        .accounts
        .iter()
        .filter(|a| a.active)
        .map(|a| account_status(a, snap.taken_at))
        .max_by(|a, b| status_key(a).partial_cmp(&status_key(b)).unwrap_or(std::cmp::Ordering::Equal));
    match deciding {
        None | Some(AccountStatus::Idle) => TrayFace::Mark(TrayState::Idle),
        Some(AccountStatus::Alert) => TrayFace::Mark(TrayState::Crit),
        Some(AccountStatus::Value { pct, .. }) => {
            let state = match severity(pct.round(), false) {
                Severity::Ok => TrayState::Ok,
                Severity::Warn => TrayState::Warn,
                Severity::Crit => TrayState::Crit,
            };
            let rounded = pct.round();
            if rounded >= 100.0 {
                TrayFace::Mark(TrayState::Crit)
            } else {
                TrayFace::Digits(rounded.max(0.0) as u8, state)
            }
        }
    }
}

pub fn tray_state(snap: &Snapshot) -> TrayState {
    match tray_face(snap) {
        TrayFace::Mark(s) | TrayFace::Digits(_, s) => s,
    }
}

const TOOLTIP_MAX: usize = 127;

pub fn tray_tooltip(snap: &Snapshot, lang: Lang) -> String {
    tooltip_in(snap, lang, &chrono::Local)
}

fn tooltip_in<Tz: chrono::TimeZone>(snap: &Snapshot, lang: Lang, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let mut text = tooltip_text(snap, lang, tz, true);
    if text.encode_utf16().count() > TOOLTIP_MAX {
        text = tooltip_text(snap, lang, tz, false);
    }
    if text.encode_utf16().count() <= TOOLTIP_MAX {
        return text;
    }
    let mut cut = String::new();
    let mut units = 0;
    for c in text.chars() {
        units += c.len_utf16();
        if units > TOOLTIP_MAX - 3 {
            break;
        }
        cut.push(c);
    }
    format!("{cut}...")
}

fn reset_part<Tz: chrono::TimeZone>(lang: Lang, at: Option<i64>, now: i64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = at.filter(|t| *t > now) else { return String::new() };
    let Some(date) = chrono::DateTime::from_timestamp(at, 0) else { return String::new() };
    let date = date.with_timezone(tz);
    let time = date.format("%H:%M");
    if at - now <= 24 * 3600 {
        format!(" ↻{time}")
    } else {
        format!(" ↻{} {time}", i18n::weekday(lang, chrono::Datelike::weekday(&date)))
    }
}

fn tooltip_text<Tz: chrono::TimeZone>(snap: &Snapshot, lang: Lang, tz: &Tz, with_email: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let load = |a: &AccountView| {
        if let Some(error) = &a.error {
            return error_text(lang, error);
        }
        let unknown = || tr(lang, "unknown").to_owned();
        if is_stale(a) {
            return unknown();
        }
        let part = |kind: &str, label: &str| match a.windows.iter().find(|w| w.kind == kind) {
            Some(w) => format!(
                "{label} {}%{}",
                effective_used(w, snap.taken_at).round(),
                reset_part(lang, w.resets_at, snap.taken_at, tz)
            ),
            None => format!("{label} {}", unknown()),
        };
        format!("{} · {}", part("5h", "5h"), part("weekly", tr(lang, "week")))
    };
    if snap.accounts.iter().any(|a| a.active && a.service == crate::domain::Service::Claude) {
        let parts: Vec<String> = [crate::domain::Service::Codex, crate::domain::Service::Claude].iter().filter_map(|s| {
            let a = snap.accounts.iter().find(|a| a.active && a.service == *s)?;
            let name = if *s == crate::domain::Service::Claude {"Claude"} else {"Codex"};
            Some(format!("{name} {}", load(a)))
        }).collect();
        return format!("Brimoria - {}", parts.join("; "));
    }
    let Some(a) = snap.accounts.iter().find(|a| a.active && a.service == crate::domain::Service::Codex) else {
        return tr(lang, "no_active").into();
    };
    if with_email {
        format!("Brimoria - Codex {} {}", a.email, load(a))
    } else {
        format!("Brimoria - Codex {}", load(a))
    }
}

fn colour(s: TrayState, light: bool) -> [u8; 3] {
    match (s, light) {
        (TrayState::Ok, false) => [0x22, 0xc5, 0x5e],
        (TrayState::Warn, false) => [0xf5, 0x9e, 0x0b],
        (TrayState::Crit, false) => [0xef, 0x44, 0x44],
        (TrayState::Idle, false) => [0x94, 0xa3, 0xb8],
        (TrayState::Ok, true) => [0x18, 0x73, 0x3b],
        (TrayState::Warn, true) => [0x88, 0x52, 0x04],
        (TrayState::Crit, true) => [0xaa, 0x25, 0x1f],
        (TrayState::Idle, true) => [0x64, 0x74, 0x8b],
    }
}

const MARK: [(u32, u32, u32, u32); 7] = [
    (2, 2, 30, 6),
    (2, 10, 6, 30),
    (10, 10, 14, 30),
    (2, 26, 14, 30),
    (18, 10, 22, 30),
    (26, 10, 30, 30),
    (18, 26, 30, 30),
];

fn in_mark(x: u32, y: u32) -> bool {
    MARK.iter().any(|&(x0, y0, x1, y1)| x >= x0 && x < x1 && y >= y0 && y < y1)
}

const CELL: u32 = 4;
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

fn in_digits(n: u8, x: u32, y: u32) -> bool {
    let glyphs: Vec<u8> = if n >= 10 { vec![n / 10, n % 10] } else { vec![n] };
    let width = (glyphs.len() as u32 * 4 - 1) * CELL;
    let (x0, y0) = ((SIZE - width) / 2, (SIZE - 5 * CELL) / 2);
    if x < x0 || y < y0 || x >= x0 + width || y >= y0 + 5 * CELL {
        return false;
    }
    let (cx, cy) = ((x - x0) / CELL, (y - y0) / CELL);
    let (glyph, col) = (cx / 4, cx % 4);
    col < 3 && DIGITS[glyphs[glyph as usize] as usize][cy as usize] >> (2 - col) & 1 == 1
}

fn pixels_for(face: TrayFace, light: bool) -> Vec<u8> {
    let state = match face {
        TrayFace::Mark(s) | TrayFace::Digits(_, s) => s,
    };
    let [r, g, b] = colour(state, light);
    let mut px = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let on = match face {
                TrayFace::Mark(_) => in_mark(x, y),
                TrayFace::Digits(n, _) => in_digits(n, x, y),
            };
            px.extend_from_slice(&[r, g, b, if on { 255 } else { 0 }]);
        }
    }
    px
}

fn icon_for(face: TrayFace, light: bool) -> Image<'static> {
    Image::new_owned(pixels_for(face, light), SIZE, SIZE)
}

pub fn update(app: &AppHandle, snap: &Snapshot) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(Some(icon_for(tray_face(snap), crate::taskbar_strip::light_taskbar())));
        let (lang, mask) = presentation(app);
        let _ = tray.set_tooltip(Some(presented_tooltip(snap, lang, mask)));
    }
}

fn presentation(app: &AppHandle) -> (Lang, bool) {
    app.try_state::<crate::general_settings::GeneralSettings>()
        .map(|settings| {
            let preferences = settings.view().effective;
            (preferences.lang(), preferences.mask_identities)
        })
        .unwrap_or_else(|| (i18n::current(), false))
}

fn presented_tooltip(snap: &Snapshot, lang: Lang, mask: bool) -> String {
    if !mask {
        return tray_tooltip(snap, lang);
    }
    let mut shielded = snap.clone();
    for row in &mut shielded.accounts {
        row.email = i18n::masked_account(lang, row.provider.as_ref().and_then(|p| p.id.as_deref()));
        if row.error.is_some() {
            row.error = Some(tr(lang, "unknown").into());
        }
    }
    tray_tooltip(&shielded, lang)
}

struct TrayMenu([MenuItem<tauri::Wry>; 3]);

pub(crate) fn apply_presentation(app: &AppHandle, snap: &Snapshot) {
    let (lang, _) = presentation(app);
    if let Some(menu) = app.try_state::<TrayMenu>() {
        for (item, label) in menu.0.iter().zip(["open", "refresh", "quit"]) {
            let _ = item.set_text(tr(lang, label));
        }
    }
    update(app, snap);
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

static POPUP_HIDDEN_AT: AtomicI64 = AtomicI64::new(0);

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn hide_popup(w: &WebviewWindow) {
    POPUP_HIDDEN_AT.store(now_ms(), Ordering::Relaxed);
    let _ = w.hide();
}

pub(crate) fn show_popup(app: &AppHandle) {
    show_popup_at(app, None);
}

fn place_above(anchor: tauri::PhysicalRect<i32, u32>, size: tauri::PhysicalSize<u32>, work: &tauri::PhysicalRect<i32, u32>) -> (i32, i32) {
    let max_x = work.position.x + work.size.width.saturating_sub(size.width) as i32;
    let max_y = work.position.y + work.size.height.saturating_sub(size.height) as i32;
    let x = anchor.position.x.clamp(work.position.x, max_x.max(work.position.x));
    let y = (anchor.position.y - size.height as i32).clamp(work.position.y, max_y.max(work.position.y));
    (x, y)
}

fn show_popup_at(app: &AppHandle, anchor: Option<tauri::PhysicalRect<i32, u32>>) {
    let Some(popup) = app.get_webview_window("popup") else { return };
    if !popup.is_visible().unwrap_or(false) {
        let anchored = anchor.and_then(|rect| {
            let monitor = app.monitor_from_point(rect.position.x as f64, rect.position.y as f64).ok().flatten()?;
            let size = popup.outer_size().ok()?;
            Some(place_above(rect, size, monitor.work_area()))
        });
        if let Some((x, y)) = anchored {
            let _ = popup.set_position(tauri::PhysicalPosition::new(x, y));
        } else if popup.move_window_constrained(Position::TrayCenter).is_err() {
            let monitor = app.cursor_position().ok()
                .and_then(|point| app.monitor_from_point(point.x, point.y).ok().flatten())
                .or_else(|| app.primary_monitor().ok().flatten());
            if let (Some(monitor), Ok(size)) = (monitor, popup.outer_size()) {
                let work = monitor.work_area();
                let x = work.position.x + work.size.width.saturating_sub(size.width).saturating_sub(12) as i32;
                let y = work.position.y + work.size.height.saturating_sub(size.height).saturating_sub(12) as i32;
                let _ = popup.set_position(tauri::PhysicalPosition::new(x, y));
            }
        }
        let _ = popup.show();
    }
    let _ = popup.set_focus();
}

fn toggle_popup(app: &AppHandle) {
    toggle_popup_at(app, None);
}

pub(crate) fn toggle_popup_at(app: &AppHandle, anchor: Option<tauri::PhysicalRect<i32, u32>>) {
    let Some(w) = app.get_webview_window("popup") else { return };
    if w.is_visible().unwrap_or(false) {
        hide_popup(&w);
    } else if now_ms() - POPUP_HIDDEN_AT.load(Ordering::Relaxed) > 250 {
        show_popup_at(app, anchor);
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let (lang, _) = presentation(app);
    let open = MenuItem::with_id(app, "open", tr(lang, "open"), true, None::<&str>)?;
    let refresh = MenuItem::with_id(app, "refresh", tr(lang, "refresh"), app.try_state::<AppState>().is_some(), None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr(lang, "quit"), true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &refresh, &quit])?;
    let builder = TrayIconBuilder::with_id(TRAY_ID);
    // tray-icon aligns the automatic menu's bottom to the cursor, which sits on the taskbar, so the last item can end up under it; show_menu aligns to the icon's top edge.
    #[cfg(windows)]
    let builder = builder.show_menu_on_right_click(false);
    builder
        .icon(icon_for(TrayFace::Mark(TrayState::Idle), crate::taskbar_strip::light_taskbar()))
        .tooltip(tr(lang, "no_active"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "refresh" => {
                if let Some(state) = app.try_state::<AppState>() {
                    state.refresh_manual();
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
            match event {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => toggle_popup(tray.app_handle()),
                #[cfg(windows)]
                TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Up, .. } => {
                    let _ = tray.show_menu();
                }
                _ => {}
            }
        })
        .build(app)?;
    app.manage(TrayMenu([open, refresh, quit]));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_halves_cleanly_to_16_px() {
        for y in (0..SIZE).step_by(2) {
            for x in (0..SIZE).step_by(2) {
                let v = in_mark(x, y);
                assert!([(x + 1, y), (x, y + 1), (x + 1, y + 1)].iter().all(|&(a, b)| in_mark(a, b) == v), "block {x},{y}");
            }
        }
        assert!(in_mark(16, 3) && !in_mark(16, 8) && !in_mark(8, 20) && in_mark(8, 28) && !in_mark(16, 28));
    }
    use crate::domain::LimitWindow;
    use crate::domain::Service;

    fn acct(active: bool, five: f64, weekly: f64, blocked: bool, error: Option<&str>) -> AccountView {
        AccountView {
            service: Service::Codex,
            key: "k".into(),
            email: "a@x.com".into(),
            plan: "team".into(),
            active,
            saved: true,
            disabled: false,
            windows: vec![
                LimitWindow { kind: "5h".into(), used_percent: five, resets_at: None },
                LimitWindow { kind: "weekly".into(), used_percent: weekly, resets_at: None },
            ],
            credits: vec![],
            blocked,
            headroom: 0.0,
            free_at: None,
            error: error.map(String::from),
            updated_at: 0,
            provider: None,
        }
    }

    fn claude(five: f64, weekly: f64) -> AccountView {
        AccountView { service: Service::Claude, ..acct(true, five, weekly, false, None) }
    }

    fn snap(accounts: Vec<AccountView>) -> Snapshot {
        Snapshot { accounts, taken_at: 1000, observations: vec![] }
    }

    fn plus3() -> chrono::FixedOffset {
        chrono::FixedOffset::east_opt(3 * 3600).unwrap()
    }

    fn with_resets(mut a: AccountView, five: Option<i64>, weekly: Option<i64>) -> AccountView {
        a.windows[0].resets_at = five;
        a.windows[1].resets_at = weekly;
        a
    }

    #[test]
    fn tray_colour_is_worst_active_severity() {
        assert_eq!(tray_state(&snap(vec![])), TrayState::Idle);
        assert_eq!(tray_state(&snap(vec![acct(false, 100.0, 100.0, true, None)])), TrayState::Idle);
        assert_eq!(tray_state(&snap(vec![acct(true, 50.0, 10.0, false, None)])), TrayState::Ok);
        assert_eq!(tray_state(&snap(vec![acct(true, 75.0, 10.0, false, None)])), TrayState::Warn);
        assert_eq!(tray_state(&snap(vec![acct(true, 10.0, 10.0, true, None)])), TrayState::Crit);
        assert_eq!(tray_state(&snap(vec![acct(true, 10.0, 10.0, false, Some("needs login"))])), TrayState::Crit);
        assert_eq!(
            tray_state(&snap(vec![acct(true, 50.0, 10.0, false, None), acct(false, 100.0, 100.0, true, None)])),
            TrayState::Ok
        );
    }

    #[test]
    fn error_beats_value() {
        let mut broken = claude(10.0, 10.0);
        broken.error = Some("needs login".into());
        for order in [vec![broken.clone(), acct(true, 40.0, 5.0, false, None)], vec![acct(true, 40.0, 5.0, false, None), broken.clone()]] {
            assert_eq!(tray_face(&snap(order)), TrayFace::Mark(TrayState::Crit));
        }
    }

    #[test]
    fn blocked_low_pct_is_mark() {
        assert_eq!(tray_face(&snap(vec![acct(true, 10.0, 5.0, true, None)])), TrayFace::Mark(TrayState::Crit));
    }

    #[test]
    fn warn_tie_breaks_by_pct() {
        let (c, x) = (claude(71.0, 5.0), acct(true, 89.0, 5.0, false, None));
        assert_eq!(tray_face(&snap(vec![c.clone(), x.clone()])), TrayFace::Digits(89, TrayState::Warn));
        assert_eq!(tray_face(&snap(vec![x, c])), TrayFace::Digits(89, TrayState::Warn));
    }

    #[test]
    fn rounding_to_100_is_mark() {
        assert_eq!(tray_face(&snap(vec![acct(true, 99.5, 1.0, false, None)])), TrayFace::Mark(TrayState::Crit));
        assert_eq!(tray_face(&snap(vec![acct(true, 99.4, 1.0, false, None)])), TrayFace::Digits(99, TrayState::Crit));
    }

    #[test]
    fn idle_is_grey_mark() {
        assert_eq!(tray_face(&snap(vec![])), TrayFace::Mark(TrayState::Idle));
        assert_eq!(tray_face(&snap(vec![acct(false, 50.0, 5.0, false, None)])), TrayFace::Mark(TrayState::Idle));
        let mut none = acct(true, 50.0, 5.0, false, None);
        none.windows.clear();
        assert_eq!(account_status(&none, 1000), AccountStatus::Idle);
        assert_eq!(tray_face(&snap(vec![none])), TrayFace::Mark(TrayState::Idle));
        let mut stale = claude(50.0, 5.0);
        stale.provider = Some(crate::poller::ProviderMetadata {
            identity: None, id: None, alias: None, usage: None, health: crate::claude::http::Health::Stale, request: None, refresh: None,
            quota_state: crate::automation::observation::QuotaState::Unknown, verified: true, available_credit_count: None,
            quota_observed: true, credits_associated: false, fresh_for: 0,
        });
        assert_eq!(tray_face(&snap(vec![stale])), TrayFace::Mark(TrayState::Idle));
    }

    #[test]
    fn light_system_theme_uses_light_variants() {
        assert_eq!(colour(TrayState::Ok, true), [0x18, 0x73, 0x3b]);
        assert_eq!(colour(TrayState::Warn, true), [0x88, 0x52, 0x04]);
        assert_eq!(colour(TrayState::Crit, true), [0xaa, 0x25, 0x1f]);
        assert_eq!(colour(TrayState::Idle, true), [0x64, 0x74, 0x8b]);
        assert_eq!(colour(TrayState::Warn, false), [0xf5, 0x9e, 0x0b]);
    }

    #[test]
    fn digits_render() {
        let face = TrayFace::Digits(42, TrayState::Warn);
        let px = pixels_for(face, false);
        assert_eq!(icon_for(face, false).rgba().len(), 32 * 32 * 4);
        let (mut left, mut right) = (false, false);
        for (i, p) in px.chunks(4).enumerate() {
            if p[3] != 0 {
                assert_eq!(p, [0xf5, 0x9e, 0x0b, 255]);
                if i % 32 < 16 { left = true } else { right = true }
            }
        }
        assert!(left && right);
        for n in 0..=99u8 {
            for y in (0..SIZE).step_by(2) {
                for x in (0..SIZE).step_by(2) {
                    let v = in_digits(n, x, y);
                    assert!([(x + 1, y), (x, y + 1), (x + 1, y + 1)].iter().all(|&(a, b)| in_digits(n, a, b) == v), "digit {n} block {x},{y}");
                }
            }
        }
    }

    #[test]
    fn tooltip_with_resets() {
        let a = with_resets(acct(true, 41.6, 8.0, false, None), Some(1000 + 7200), Some(1000 + 3 * 86400));
        let t = tooltip_in(&snap(vec![a]), Lang::En, &plus3());
        assert!(t.contains("42%") && t.contains("↻05:16") && t.contains("↻Sun 03:16"), "{t}");
        let passed = with_resets(acct(true, 41.6, 8.0, false, None), Some(500), None);
        assert!(!tooltip_in(&snap(vec![passed]), Lang::En, &plus3()).contains('↻'));
    }

    #[test]
    fn masked_tooltip_with_resets() {
        let a = with_resets(acct(true, 41.6, 8.0, false, None), Some(i64::MAX / 4), None);
        let t = presented_tooltip(&snap(vec![a]), Lang::En, true);
        assert!(!t.contains("a@x.com") && t.contains("42%") && t.contains("8%"), "{t}");
    }

    #[test]
    fn long_codex_email_dropped_first() {
        let mut a = with_resets(acct(true, 41.6, 8.0, false, None), Some(1000 + 7200), Some(1000 + 3 * 86400));
        a.email = "e".repeat(120);
        let t = tooltip_in(&snap(vec![a]), Lang::En, &plus3());
        assert!(t.contains("42%") && t.contains("8%") && !t.contains("eee"), "{t}");
        assert!(t.encode_utf16().count() <= 127);
    }

    #[test]
    fn both_services_fit() {
        let c = with_resets(claude(100.0, 100.0), Some(1000 + 7200), Some(1000 + 6 * 86400));
        let x = with_resets(acct(true, 100.0, 100.0, false, None), Some(1000 + 7200), Some(1000 + 6 * 86400));
        let t = tooltip_in(&snap(vec![x, c]), Lang::Ru, &plus3());
        assert!(t.contains("Claude") && t.contains("Codex") && t.matches("100%").count() == 4, "{t}");
        assert!(t.encode_utf16().count() <= 127, "{t}");
    }

    #[test]
    fn tooltip_names_the_active_account_and_its_windows() {
        assert_eq!(tray_tooltip(&snap(vec![]), Lang::En), "Brimoria - Codex: no active account");
        assert_eq!(
            tray_tooltip(&snap(vec![acct(true, 41.6, 8.0, false, None)]), Lang::En),
            "Brimoria - Codex a@x.com 5h 42% · wk 8%"
        );
        assert_eq!(
            tray_tooltip(&snap(vec![acct(true, 41.6, 8.0, false, Some("needs login"))]), Lang::En),
            "Brimoria - Codex a@x.com needs login"
        );
        assert_eq!(
            tray_tooltip(&snap(vec![acct(true, 41.6, 8.0, false, Some("needs login"))]), Lang::Uk),
            "Brimoria - Codex a@x.com потрібен вхід"
        );
        assert_eq!(
            tray_tooltip(&snap(vec![acct(true, 41.6, 8.0, false, Some("codex not found"))]), Lang::Ru),
            "Brimoria - Codex a@x.com CLI не найден"
        );
        assert_eq!(tray_tooltip(&snap(vec![]), Lang::Uk), "Brimoria - Codex: немає активного акаунта");
        assert_eq!(tray_tooltip(&snap(vec![]), Lang::Ru), "Brimoria - Codex: нет активного аккаунта");
    }

    #[test]
    fn rounded_value_decides_colour() {
        assert_eq!(tray_face(&snap(vec![acct(true, 69.6, 1.0, false, None)])), TrayFace::Digits(70, TrayState::Warn));
        assert_eq!(tray_face(&snap(vec![acct(true, 89.5, 1.0, false, None)])), TrayFace::Digits(90, TrayState::Crit));
    }

    #[test]
    fn masked_tooltip_omits_identity_and_raw_error() {
        let row = acct(true, 40.0, 10.0, false, Some("identity-sentinel"));
        let tooltip = presented_tooltip(&snap(vec![row]), Lang::Uk, true);
        assert!(tooltip.contains("Акаунт"));
        assert!(!tooltip.contains("a@x.com"));
        assert!(!tooltip.contains("identity-sentinel"));
    }

    #[test]
    fn long_tooltip_is_cut_on_a_char_boundary() {
        let long = "ошибка ".repeat(40);
        let t = tray_tooltip(&snap(vec![acct(true, 1.0, 1.0, false, Some(&long))]), Lang::En);
        assert_eq!(t.chars().count(), 127);
        assert!(t.ends_with("..."));
    }

    #[test]
    fn tooltip_counts_utf16_units_and_keeps_surrogate_pairs() {
        let long = "😀".repeat(100);
        let t = tray_tooltip(&snap(vec![acct(true, 1.0, 1.0, false, Some(&long))]), Lang::En);
        assert!(t.encode_utf16().count() <= 127);
        assert!(t.ends_with("😀..."));
    }

    #[test]
    fn tooltip_and_severity_include_both_services_and_unknown_is_not_zero() {
        let codex = acct(true, 10.0, 20.0, false, None);
        let mut claude = acct(true, 95.0, 25.0, true, None);
        claude.service = crate::domain::Service::Claude;
        let both = snap(vec![codex, claude.clone()]);
        let tooltip = tray_tooltip(&both, Lang::En);
        assert!(tooltip.contains("Codex") && tooltip.contains("Claude"));
        assert_eq!(tray_state(&both), TrayState::Crit);
        claude.windows.clear(); claude.blocked = false;
        assert!(tray_tooltip(&snap(vec![claude.clone()]), Lang::En).contains("unknown"));
        assert_eq!(tray_state(&snap(vec![claude])), TrayState::Idle);
        let mut codex = acct(true, 10.0, 20.0, false, None);
        codex.windows.remove(0);
        assert!(tray_tooltip(&snap(vec![codex.clone()]), Lang::En).ends_with("5h unknown · wk 20%"));
        codex.windows.clear();
        codex.blocked = true;
        assert_eq!(tray_state(&snap(vec![codex])), TrayState::Crit);
    }
}
