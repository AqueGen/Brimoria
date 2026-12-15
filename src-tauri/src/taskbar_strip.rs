#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
pub(crate) fn taskbar_supported() -> bool {
    windows_version::OsVersion::current().build >= 22000
}

#[cfg(not(windows))]
pub(crate) fn taskbar_supported() -> bool {
    false
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub struct PlaceInput {
    pub taskbar: Rect,
    pub monitor: Rect,
    pub centered: bool,
    pub autohide: bool,
    pub fullscreen: bool,
    pub widgets_enabled: bool,
    pub widgets: Option<Rect>,
    pub start: Option<Rect>,
    pub strip: (i32, i32),
    pub gap: i32,
    pub reserve: i32,
}

pub fn place(i: &PlaceInput) -> Option<Rect> {
    let (t, m) = (i.taskbar, i.monitor);
    let on_bottom = t.left <= m.left && t.right >= m.right && t.bottom == m.bottom && t.top > m.top;
    if !i.centered || i.autohide || i.fullscreen || !on_bottom {
        return None;
    }
    let left = if i.widgets_enabled { i.widgets?.right } else { t.left } + i.gap;
    let (width, height) = i.strip;
    let room = i.start?.left - i.gap - left;
    (room >= width + i.reserve).then_some(Rect { left, top: t.top, right: left + width, bottom: t.top + height })
}

// WebView2 refuses windows whose args differ within one data folder, so this must match tauri.conf.json.
pub const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion";

const STRIP_WIDTH: i32 = 280;

fn sizes(dpi: i32, taskbar_height: i32) -> ((i32, i32), i32, i32) {
    let scale = |logical: i32| (logical * dpi + 48) / 96;
    ((scale(STRIP_WIDTH), taskbar_height), scale(8), scale(48))
}

fn autohide(work: Rect, taskbar: Rect) -> bool {
    work.bottom != taskbar.top
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fix {
    Show(Rect),
    Hide,
}

fn reconcile(want: Option<Rect>, visible: bool, actual: Option<Rect>) -> Option<Fix> {
    match want {
        Some(rect) if !visible || actual != Some(rect) => Some(Fix::Show(rect)),
        None if visible => Some(Fix::Hide),
        _ => None,
    }
}

pub fn covers_monitor(window: Rect, monitor: Rect) -> bool {
    window.left <= monitor.left && window.top <= monitor.top && window.right >= monitor.right && window.bottom >= monitor.bottom
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Lookup {
    widgets: Option<Rect>,
    start: Option<Rect>,
}

#[derive(Default)]
struct Worker {
    generation: u64,
    taskbar: Option<isize>,
    rect: Option<Rect>,
    widgets: Option<Rect>,
    start: Option<Rect>,
    in_flight: bool,
    due: bool,
    ticks: u64,
    misses: (u8, u8),
}

const KEPT_MISSES: u8 = 2;

fn refresh(fresh: Option<Rect>, old: Option<Rect>, misses: &mut u8) -> Option<Rect> {
    if fresh.is_some() {
        *misses = 0;
        return fresh;
    }
    *misses = misses.saturating_add(1);
    old.filter(|_| *misses <= KEPT_MISSES)
}

impl Worker {
    fn restart(&mut self) {
        *self = Worker { generation: self.generation + 1, in_flight: self.in_flight, ..Worker::default() };
    }

    fn on_taskbar(&mut self, hwnd: isize, rect: Rect) {
        if self.taskbar != Some(hwnd) || self.rect != Some(rect) {
            self.taskbar = Some(hwnd);
            self.rect = Some(rect);
            self.widgets = None;
            self.start = None;
            self.due = true;
        }
    }

    fn lookup(&mut self) -> Option<(u64, isize, Rect)> {
        self.ticks += 1;
        if self.in_flight || !(self.due || self.ticks.is_multiple_of(5)) {
            return None;
        }
        let request = (self.generation, self.taskbar?, self.rect?);
        self.in_flight = true;
        self.due = false;
        Some(request)
    }

    fn accept(&mut self, generation: u64, hwnd: isize, rect: Rect, result: Lookup) -> bool {
        self.in_flight = false;
        if generation != self.generation || self.taskbar != Some(hwnd) || self.rect != Some(rect) {
            return false;
        }
        self.widgets = refresh(result.widgets, self.widgets, &mut self.misses.0);
        self.start = refresh(result.start, self.start, &mut self.misses.1);
        true
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Off,
    Creating,
    On,
    Destroying,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Create,
    Destroy,
}

struct Lifecycle {
    phase: Phase,
    want: bool,
}

impl Lifecycle {
    fn request(&mut self, want: bool) -> Option<Action> {
        self.want = want;
        self.next()
    }

    fn done(&mut self) -> Option<Action> {
        self.phase = match self.phase {
            Phase::Creating => Phase::On,
            Phase::Destroying => Phase::Off,
            other => other,
        };
        self.next()
    }

    fn failed(&mut self) {
        self.phase = Phase::Off;
    }

    fn closed(&mut self) -> bool {
        if self.phase != Phase::On {
            return false;
        }
        self.phase = Phase::Off;
        self.want
    }

    fn next(&mut self) -> Option<Action> {
        let (phase, action) = match (self.phase, self.want) {
            (Phase::Off, true) => (Phase::Creating, Action::Create),
            (Phase::On, false) => (Phase::Destroying, Action::Destroy),
            _ => return None,
        };
        self.phase = phase;
        Some(action)
    }
}

#[cfg(windows)]
pub(crate) use native::{apply, light_taskbar, mark_rendered, strip_rect};

#[cfg(windows)]
mod native {
    use std::mem::size_of;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
    use std::sync::{OnceLock, mpsc};
    use std::time::{Duration, Instant};

    use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation8, IUIAutomation2, IUIAutomationElement, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    };
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Shell::{QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GW_HWNDPREV, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
        DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetMessageW, GetWindowRect, GetWindowThreadProcessId, MSG, WINEVENT_OUTOFCONTEXT, HWND_TOPMOST, IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY, SW_HIDE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::{PCWSTR, w};

    use super::{
        Action, Fix, Lifecycle, Lookup, Phase, PlaceInput, Rect, Worker, autohide, covers_monitor, place, reconcile, sizes,
        taskbar_supported,
    };
    use crate::general_settings::Preferences;

    const TICK: Duration = Duration::from_secs(1);
    const RETRY: Duration = Duration::from_secs(5);
    const ADVANCED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
    const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

    static LIFECYCLE: OnceLock<tokio::sync::mpsc::UnboundedSender<Event>> = OnceLock::new();
    static RENDERED: AtomicBool = AtomicBool::new(false);
    static STRIP: AtomicIsize = AtomicIsize::new(0);

    enum Msg {
        Start(isize),
        Stop(tokio::sync::oneshot::Sender<()>),
        Found(u64, isize, Rect, Lookup),
        Gone(isize),
        Kick,
    }

    enum Event {
        Want(bool),
        Closed(isize),
    }

    type Request = (u64, isize, Rect);

    pub(crate) fn apply(app: &AppHandle, prefs: &Preferences) {
        let reset = app.try_state::<crate::local_reset::ResetState>();
        if reset.is_none_or(crate::local_reset::get_local_reset_state) {
            return;
        }
        let want = prefs.show_taskbar_strip && taskbar_supported();
        if !want && LIFECYCLE.get().is_none() {
            return;
        }
        let lifecycle = LIFECYCLE.get_or_init(|| {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            tauri::async_runtime::spawn(lifecycle(app.clone(), rx));
            tx
        });
        let _ = lifecycle.send(Event::Want(want));
    }

    pub(crate) fn light_taskbar() -> bool {
        dword(PERSONALIZE, w!("SystemUsesLightTheme")) == Some(1)
    }

    pub(crate) fn strip_rect() -> Option<tauri::PhysicalRect<i32, u32>> {
        let strip = STRIP.load(SeqCst) as HWND;
        // SAFETY: plain Win32 query; a null or stale handle only makes it fail.
        let rect = window_rect(strip).filter(|_| unsafe { IsWindowVisible(strip) } != 0)?;
        Some(tauri::PhysicalRect {
            position: tauri::PhysicalPosition::new(rect.left, rect.top),
            size: tauri::PhysicalSize::new((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32),
        })
    }

    pub(crate) fn mark_rendered() {
        RENDERED.store(true, SeqCst);
    }

    async fn lifecycle(app: AppHandle, mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>) {
        let mut state = Lifecycle { phase: Phase::Off, want: false };
        let mut window: Option<(WebviewWindow, isize)> = None;
        let mut worker: Option<mpsc::Sender<Msg>> = None;
        let mut retry = false;
        loop {
            let first = if retry {
                match tokio::time::timeout(RETRY, rx.recv()).await {
                    Ok(Some(event)) => event,
                    Ok(None) => return,
                    Err(_) => Event::Want(state.want),
                }
            } else {
                match rx.recv().await {
                    Some(event) => event,
                    None => return,
                }
            };
            let mut want = None;
            let mut event = Some(first);
            while let Some(current) = event.take().or_else(|| rx.try_recv().ok()) {
                match current {
                    Event::Want(next) => want = Some(next),
                    Event::Closed(hwnd) if window.as_ref().is_some_and(|(_, own)| *own == hwnd) => {
                        window = None;
                        retry |= state.closed();
                        RENDERED.store(false, SeqCst);
                    }
                    Event::Closed(_) => {}
                }
            }
            let Some(want) = want else { continue };
            retry = false;
            let mut action = state.request(want);
            while let Some(step) = action {
                let ok = match step {
                    Action::Create => {
                        window = create(&app, worker.get_or_insert_with(spawn_worker));
                        window.is_some()
                    }
                    Action::Destroy => {
                        destroy(&app, window.take().map(|(window, _)| window), worker.as_ref()).await;
                        true
                    }
                };
                if ok {
                    action = state.done();
                } else {
                    state.failed();
                    retry = true;
                    action = None;
                }
            }
        }
    }

    fn create(app: &AppHandle, worker: &mpsc::Sender<Msg>) -> Option<(WebviewWindow, isize)> {
        let window = WebviewWindowBuilder::new(app, "taskbar", WebviewUrl::App("taskbar.html".into()))
            .visible(false)
            .focused(false)
            .focusable(false)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .resizable(false)
            .additional_browser_args(super::BROWSER_ARGS)
            .build()
            .inspect_err(|e| eprintln!("brimoria: could not create the taskbar strip: {e}"))
            .ok()?;
        let Ok(hwnd) = window.hwnd() else {
            let _ = window.destroy();
            return None;
        };
        let hwnd = hwnd.0 as HWND;
        // SAFETY: hwnd belongs to the window built above, which is alive.
        unsafe {
            let style = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style)
        };
        let (hwnd, gone) = (hwnd as isize, worker.clone());
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                let _ = gone.send(Msg::Gone(hwnd));
                if let Some(lifecycle) = LIFECYCLE.get() {
                    let _ = lifecycle.send(Event::Closed(hwnd));
                }
            }
        });
        let _ = worker.send(Msg::Start(hwnd));
        Some((window, hwnd))
    }

    async fn destroy(app: &AppHandle, window: Option<WebviewWindow>, worker: Option<&mpsc::Sender<Msg>>) {
        if let Some(worker) = worker {
            let (ack, stopped) = tokio::sync::oneshot::channel();
            if worker.send(Msg::Stop(ack)).is_ok() {
                let _ = stopped.await;
            }
        }
        if let Some(window) = window {
            let _ = window.destroy();
        }
        for _ in 0..100 {
            if app.get_webview_window("taskbar").is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        RENDERED.store(false, SeqCst);
    }

    fn spawn_worker() -> mpsc::Sender<Msg> {
        let (tx, rx) = mpsc::channel();
        let (lookups, requests) = mpsc::channel();
        let found = tx.clone();
        let _ = KICK.set(tx.clone());
        std::thread::spawn(move || automation(requests, found));
        std::thread::spawn(foreground_hook);
        std::thread::spawn(move || run(rx, lookups));
        tx
    }

    fn run(rx: mpsc::Receiver<Msg>, lookups: mpsc::Sender<Request>) {
        let mut worker = Worker::default();
        let mut strip: Option<HWND> = None;
        let mut next = Instant::now();
        let mut pending: Option<Msg> = None;
        loop {
            let msg = if let Some(msg) = pending.take() {
                Some(msg)
            } else if strip.is_some() {
                match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(msg) => Some(msg),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => return,
                }
            };
            match msg {
                Some(Msg::Start(hwnd)) => {
                    worker.restart();
                    strip = Some(hwnd as HWND);
                    STRIP.store(hwnd, SeqCst);
                    next = Instant::now();
                }
                Some(Msg::Stop(ack)) => {
                    if let Some(hwnd) = strip.take() {
                        hide(hwnd);
                    }
                    STRIP.store(0, SeqCst);
                    worker.restart();
                    let _ = ack.send(());
                }
                Some(Msg::Gone(hwnd)) => {
                    if strip == Some(hwnd as HWND) {
                        strip = None;
                        worker.restart();
                        STRIP.store(0, SeqCst);
                    }
                }
                Some(Msg::Kick) => next = Instant::now(),
                Some(Msg::Found(generation, hwnd, rect, result)) => {
                    if worker.accept(generation, hwnd, rect, result) {
                        next = Instant::now();
                    }
                }
                None => {
                    if let Ok(msg) = rx.try_recv() {
                        pending = Some(msg);
                        continue;
                    }
                    if let Some(hwnd) = strip {
                        tick(&mut worker, hwnd, &lookups);
                    }
                    next = Instant::now() + TICK;
                }
            }
        }
    }

    static KICK: OnceLock<mpsc::Sender<Msg>> = OnceLock::new();


    unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
        if let Some(kick) = KICK.get() {
            let _ = kick.send(Msg::Kick);
        }
    }

    fn foreground_hook() {
        // SAFETY: the hook and its message loop live on this thread for the life of the process.
        unsafe {
            let flags = WINEVENT_OUTOFCONTEXT;
            if SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(on_foreground), 0, 0, flags).is_null() {
                eprintln!("brimoria: taskbar strip could not watch the foreground window");
                return;
            }
            let mut msg = std::mem::zeroed::<MSG>();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
    }

    fn tick(worker: &mut Worker, strip: HWND, lookups: &mpsc::Sender<Request>) {
        if !alive(strip) {
            return;
        }
        let want = observe(worker, lookups).filter(|_| RENDERED.load(SeqCst));
        // SAFETY: plain Win32 query; it never waits on the strip's thread.
        let visible = unsafe { IsWindowVisible(strip) } != 0;
        let actual = window_rect(strip).filter(|_| visible);
        match reconcile(want.map(|(_, rect)| rect), visible, actual) {
            Some(Fix::Show(rect)) if alive(strip) => {
                let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS;
                // SAFETY: the strip is alive until this thread acks Stop; the async flag never waits on its thread.
                unsafe { SetWindowPos(strip, HWND_TOPMOST, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top, flags) };
            }
            Some(Fix::Hide) => hide(strip),
            None if want.is_some_and(|(tray, _)| tray_above(strip, tray)) && alive(strip) => {
                let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS;
                // SAFETY: the strip is alive until this thread acks Stop; the async flag never waits on its thread.
                unsafe { SetWindowPos(strip, HWND_TOPMOST, 0, 0, 0, 0, flags) };
            }
            _ => {}
        }
    }

    fn hide(strip: HWND) {
        if alive(strip) {
            // SAFETY: the strip is alive until this thread acks Stop; ShowWindowAsync never waits on its thread.
            unsafe { ShowWindowAsync(strip, SW_HIDE) };
        }
    }

    fn alive(strip: HWND) -> bool {
        let mut pid = 0;
        // SAFETY: plain Win32 queries on a handle value; a recycled handle of another process fails the pid check.
        unsafe { IsWindow(strip) != 0 && GetWindowThreadProcessId(strip, &mut pid) != 0 && pid == GetCurrentProcessId() }
    }

    fn observe(worker: &mut Worker, lookups: &mpsc::Sender<Request>) -> Option<(HWND, Rect)> {
        // SAFETY: plain Win32 queries; out-structs are sized and owned here.
        unsafe {
            let tray = FindWindowW(w!("Shell_TrayWnd"), null_mut());
            let taskbar = window_rect(tray)?;
            worker.on_taskbar(tray as isize, taskbar);
            if let Some(request) = worker.lookup() {
                let _ = lookups.send(request);
            }
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromWindow(tray, MONITOR_DEFAULTTOPRIMARY), &mut info) == 0
                || info.dwFlags & MONITORINFOF_PRIMARY == 0
            {
                return None;
            }
            let monitor = rect_of(info.rcMonitor);
            let dpi = GetDpiForWindow(tray) as i32;
            if dpi == 0 {
                return None;
            }
            let (strip, gap, reserve) = sizes(dpi, taskbar.bottom - taskbar.top);
            let rect = place(&PlaceInput {
                taskbar,
                monitor,
                centered: dword(ADVANCED, w!("TaskbarAl")).unwrap_or(1) == 1,
                autohide: autohide(rect_of(info.rcWork), taskbar),
                fullscreen: fullscreen(monitor),
                widgets_enabled: dword(ADVANCED, w!("TaskbarDa")).unwrap_or(1) == 1,
                widgets: worker.widgets,
                start: worker.start,
                strip,
                gap,
                reserve,
            })?;
            Some((tray, rect))
        }
    }

    fn fullscreen(monitor: Rect) -> bool {
        // SAFETY: plain Win32 queries into buffers owned here.
        unsafe {
            let mut state = 0;
            if SHQueryUserNotificationState(&mut state) >= 0
                && matches!(state, QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
            {
                return true;
            }
            let foreground = GetForegroundWindow();
            let mut class = [0u16; 32];
            let len = GetClassNameW(foreground, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
            let shell = matches!(
                String::from_utf16_lossy(&class[..len]).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "XamlExplorerHostIslandWindow"
            );
            !shell && window_rect(foreground).is_some_and(|rect| covers_monitor(rect, monitor))
        }
    }

    fn tray_above(strip: HWND, tray: HWND) -> bool {
        let mut hwnd = strip;
        for _ in 0..1024 {
            // SAFETY: plain Win32 z-order query.
            hwnd = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
            if hwnd.is_null() {
                return false;
            }
            if hwnd == tray {
                return true;
            }
        }
        false
    }

    fn window_rect(hwnd: HWND) -> Option<Rect> {
        let mut rect = RECT::default();
        // SAFETY: rect is a valid out pointer; a null or stale handle only makes the call fail.
        (!hwnd.is_null() && unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then(|| rect_of(rect))
    }

    fn rect_of(rect: RECT) -> Rect {
        Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }

    fn dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
        let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
        // SAFETY: value and size describe a DWORD buffer owned here.
        let status = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, null_mut(), (&raw mut value).cast(), &mut size)
        };
        (status == ERROR_SUCCESS).then_some(value)
    }

    fn automation(requests: mpsc::Receiver<Request>, found: mpsc::Sender<Msg>) {
        // SAFETY: initialises COM once for this thread, which owns every UIA object below.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if init.is_err() {
            eprintln!("brimoria: taskbar strip could not initialise COM: {init:?}");
        }
        let mut client: Option<IUIAutomation2> = None;
        let mut logged = false;
        for (generation, hwnd, rect) in requests {
            if client.is_none() {
                client = connect().inspect_err(|e| if !std::mem::replace(&mut logged, true) {
                    eprintln!("brimoria: taskbar strip could not start UI Automation: {e}");
                }).ok();
            }
            let result = client.as_ref().map(|client| find(client, hwnd)).unwrap_or_default();
            if found.send(Msg::Found(generation, hwnd, rect, result)).is_err() {
                return;
            }
        }
    }

    fn connect() -> windows::core::Result<IUIAutomation2> {
        // SAFETY: COM is initialised on this thread.
        unsafe {
            let client: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            client.SetConnectionTimeout(2000)?;
            client.SetTransactionTimeout(2000)?;
            Ok(client)
        }
    }

    fn find(client: &IUIAutomation2, tray: isize) -> Lookup {
        let element = |root: &IUIAutomationElement, id: &str| -> Option<Rect> {
            // SAFETY: COM calls on objects created on this thread.
            let rect = unsafe {
                let condition = client.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id)).ok()?;
                root.FindFirst(TreeScope_Descendants, &condition).ok()?.CurrentBoundingRectangle().ok()?
            };
            (rect.right > rect.left && rect.bottom > rect.top)
                .then_some(Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom })
        };
        // SAFETY: COM call on an object created on this thread; a stale handle only makes it fail.
        let Ok(root) = (unsafe { client.ElementFromHandle(windows::Win32::Foundation::HWND(tray as *mut _)) }) else {
            return Lookup::default();
        };
        Lookup { widgets: element(&root, "WidgetsButton"), start: element(&root, "StartButton") }
    }
}

#[cfg(not(windows))]
pub(crate) fn apply(_app: &tauri::AppHandle, _prefs: &crate::general_settings::Preferences) {}

#[cfg(not(windows))]
pub(crate) fn light_taskbar() -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) fn strip_rect() -> Option<tauri::PhysicalRect<i32, u32>> {
    None
}

#[cfg(not(windows))]
pub(crate) fn mark_rendered() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    fn owner() -> PlaceInput {
        PlaceInput {
            taskbar: r(0, 2088, 3840, 2160),
            monitor: r(0, 0, 3840, 2160),
            centered: true,
            autohide: false,
            fullscreen: false,
            widgets_enabled: true,
            widgets: Some(r(9, 2088, 237, 2160)),
            start: Some(r(1256, 2088, 1328, 2160)),
            strip: (300, 72),
            gap: 8,
            reserve: 72,
        }
    }

    #[test]
    fn owner_layout() {
        assert_eq!(place(&owner()), Some(r(245, 2088, 545, 2160)));
    }

    #[test]
    fn no_room_with_reserve_hides() {
        assert_eq!(place(&PlaceInput { start: Some(r(600, 2088, 672, 2160)), ..owner() }), None);
    }

    #[test]
    fn widgets_on_but_missing_hides() {
        assert_eq!(place(&PlaceInput { widgets: None, ..owner() }), None);
    }

    #[test]
    fn widgets_off_uses_taskbar_left() {
        let rect = place(&PlaceInput { widgets_enabled: false, widgets: None, ..owner() }).unwrap();
        assert_eq!(rect.left, 8);
    }

    #[test]
    fn not_centered_hides() {
        assert_eq!(place(&PlaceInput { centered: false, ..owner() }), None);
    }

    #[test]
    fn autohide_hides() {
        assert_eq!(place(&PlaceInput { autohide: true, ..owner() }), None);
    }

    #[test]
    fn fullscreen_hides() {
        assert_eq!(place(&PlaceInput { fullscreen: true, ..owner() }), None);
    }

    #[test]
    fn taskbar_not_bottom_of_primary_hides() {
        assert_eq!(place(&PlaceInput { taskbar: r(0, 0, 3840, 72), ..owner() }), None);
        assert_eq!(place(&PlaceInput { taskbar: r(3840, 2088, 7680, 2160), ..owner() }), None);
    }

    #[test]
    fn start_missing_hides() {
        assert_eq!(place(&PlaceInput { start: None, ..owner() }), None);
    }

    #[test]
    fn covers_monitor_needs_whole_rect() {
        let monitor = r(0, 0, 3840, 2160);
        assert!(covers_monitor(monitor, monitor));
        assert!(covers_monitor(r(-8, -8, 3848, 2168), monitor));
        assert!(!covers_monitor(r(0, 0, 3840, 2159), monitor));
    }

    #[test]
    fn autohide_from_work_area() {
        let monitor = r(0, 0, 3840, 2160);
        let taskbar = r(0, 2088, 3840, 2160);
        assert!(!autohide(r(0, 0, 3840, 2088), taskbar));
        assert!(autohide(monitor, taskbar));
        assert!(autohide(r(0, 0, 3840, 2040), taskbar));
        assert!(autohide(r(0, 0, 3840, 2040), r(0, 2158, 3840, 2230)));
    }

    #[test]
    fn reconcile_follows_native_state() {
        let rect = r(245, 2088, 545, 2160);
        assert_eq!(reconcile(Some(rect), true, Some(rect)), None);
        assert_eq!(reconcile(Some(rect), false, None), Some(Fix::Show(rect)));
        assert_eq!(reconcile(Some(rect), true, Some(r(0, 0, 300, 72))), Some(Fix::Show(rect)));
        assert_eq!(reconcile(None, true, Some(rect)), Some(Fix::Hide));
        assert_eq!(reconcile(None, false, None), None);
    }

    fn found() -> Lookup {
        Lookup { widgets: Some(r(9, 2088, 237, 2160)), start: Some(r(1256, 2088, 1328, 2160)) }
    }

    fn looking(worker: &mut Worker, hwnd: isize, rect: Rect) -> (u64, isize, Rect) {
        worker.on_taskbar(hwnd, rect);
        worker.lookup().expect("lookup due after taskbar change")
    }

    #[test]
    fn late_lookup_after_disable_is_dropped() {
        let mut worker = Worker::default();
        let (generation, hwnd, rect) = looking(&mut worker, 1, r(0, 2088, 3840, 2160));
        worker.restart();
        worker.on_taskbar(hwnd, rect);
        assert!(!worker.accept(generation, hwnd, rect, found()));
        assert_eq!(worker.start, None);
    }

    #[test]
    fn lookup_for_old_taskbar_is_dropped() {
        let mut worker = Worker::default();
        let old = r(0, 2088, 3840, 2160);
        let (generation, _, _) = looking(&mut worker, 1, old);
        worker.on_taskbar(2, old);
        assert!(!worker.accept(generation, 1, old, found()));
        worker.on_taskbar(2, r(0, 2100, 3840, 2160));
        assert!(!worker.accept(generation, 2, old, found()));
        assert_eq!(worker.start, None);
        let (generation, hwnd, rect) = looking(&mut worker, 2, r(0, 2100, 3840, 2160));
        assert!(worker.accept(generation, hwnd, rect, found()));
        assert_eq!(worker.start, found().start);
    }

    #[test]
    fn hwnd_change_clears_rects() {
        let mut worker = Worker::default();
        let rect = r(0, 2088, 3840, 2160);
        let (generation, hwnd, _) = looking(&mut worker, 1, rect);
        assert!(worker.accept(generation, hwnd, rect, found()));
        worker.on_taskbar(1, rect);
        assert_eq!(worker.widgets, found().widgets);
        worker.on_taskbar(2, rect);
        assert_eq!((worker.widgets, worker.start), (None, None));
        assert!(worker.lookup().is_some());
    }

    #[test]
    fn every_window_uses_the_same_browser_args() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        for window in config["app"]["windows"].as_array().unwrap() {
            assert_eq!(window["additionalBrowserArgs"], BROWSER_ARGS, "{}", window["label"]);
        }
    }

    #[test]
    fn failed_refresh_keeps_last_rects() {
        let mut worker = Worker::default();
        let rect = r(0, 2088, 3840, 2160);
        let (generation, hwnd, _) = looking(&mut worker, 1, rect);
        assert!(worker.accept(generation, hwnd, rect, found()));
        let missed = Lookup { widgets: None, start: None };
        for _ in 0..KEPT_MISSES {
            assert!(worker.accept(generation, hwnd, rect, missed));
            assert_eq!((worker.widgets, worker.start), (found().widgets, found().start));
        }
        assert!(worker.accept(generation, hwnd, rect, missed));
        assert_eq!((worker.widgets, worker.start), (None, None));
        assert!(worker.accept(generation, hwnd, rect, found()));
        for _ in 0..5 {
            assert!(worker.accept(generation, hwnd, rect, Lookup { widgets: None, start: found().start }));
        }
        assert!(worker.accept(generation, hwnd, rect, Lookup { widgets: None, start: None }));
        assert_eq!(worker.start, found().start);
        let moved = Lookup { widgets: found().widgets, start: Some(r(1100, 2088, 1172, 2160)) };
        assert!(worker.accept(generation, hwnd, rect, moved));
        assert_eq!(worker.start, moved.start);
    }

    #[test]
    fn one_lookup_in_flight() {
        let mut worker = Worker::default();
        let rect = r(0, 2088, 3840, 2160);
        let (generation, hwnd, _) = looking(&mut worker, 1, rect);
        worker.on_taskbar(2, rect);
        assert_eq!(worker.lookup(), None);
        assert!(!worker.accept(generation, hwnd, rect, found()));
        assert!(worker.lookup().is_some());
    }

    #[test]
    fn rapid_toggle_keeps_one_window() {
        let mut lifecycle = Lifecycle { phase: Phase::Off, want: false };
        let actions: Vec<_> = [true, false, true, false, true].into_iter().filter_map(|on| lifecycle.request(on)).collect();
        assert_eq!(actions, [Action::Create]);
        assert_eq!(lifecycle.phase, Phase::Creating);
        assert_eq!(lifecycle.done(), None);
        assert_eq!(lifecycle.phase, Phase::On);
        assert_eq!(lifecycle.request(false), Some(Action::Destroy));
        assert_eq!(lifecycle.request(true), None);
        assert_eq!(lifecycle.done(), Some(Action::Create));
        assert_eq!(lifecycle.phase, Phase::Creating);
    }

    #[test]
    fn on_before_destroyed_creates_once_after() {
        let mut lifecycle = Lifecycle { phase: Phase::On, want: true };
        assert_eq!(lifecycle.request(false), Some(Action::Destroy));
        assert_eq!(lifecycle.request(true), None);
        assert_eq!(lifecycle.request(true), None);
        assert_eq!(lifecycle.done(), Some(Action::Create));
        assert_eq!(lifecycle.done(), None);
        assert_eq!(lifecycle.request(true), None);
        assert_eq!(lifecycle.phase, Phase::On);
    }

    #[test]
    fn failed_create_goes_off_and_retries() {
        let mut lifecycle = Lifecycle { phase: Phase::Off, want: false };
        assert_eq!(lifecycle.request(true), Some(Action::Create));
        lifecycle.failed();
        assert_eq!(lifecycle.phase, Phase::Off);
        assert_eq!(lifecycle.request(true), Some(Action::Create));
        assert_eq!(lifecycle.done(), None);
        assert_eq!(lifecycle.phase, Phase::On);
    }

    #[test]
    fn unexpected_close_with_setting_on_recreates_once() {
        let mut lifecycle = Lifecycle { phase: Phase::Off, want: false };
        assert_eq!(lifecycle.request(true), Some(Action::Create));
        assert_eq!(lifecycle.done(), None);
        assert!(lifecycle.closed());
        assert_eq!(lifecycle.phase, Phase::Off);
        let retried = lifecycle.want;
        assert_eq!(lifecycle.request(retried), Some(Action::Create));
        assert_eq!(lifecycle.request(true), None);
        assert!(!lifecycle.closed());
        assert_eq!(lifecycle.phase, Phase::Creating);
    }

    #[test]
    fn sizes_scale_at_150_percent() {
        let (strip, gap, reserve) = sizes(144, 72);
        assert_eq!((strip, gap, reserve), ((420, 72), 12, 72));
        assert_eq!(sizes(96, 48), ((280, 48), 8, 48));
        assert_eq!(place(&PlaceInput { strip, gap, reserve, ..owner() }), Some(r(249, 2088, 669, 2160)));
    }
}
