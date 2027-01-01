//! The Windows platform layer: global hotkeys on a message-only window
//! (`hotkeys`), the foreground rule that ends a session (`foreground`), the
//! monitors and a panel's placement (`dpi`), the display broadcasts that end
//! one (`displays`), and, on Windows only, the overlay panel's overrides
//! (`panel`, `subclass`), joined here into the grid overlay's host, with the
//! native announcement (`announce`). By default the host keeps each monitor's
//! panel between summons and reuses it only while the monitor details match.

mod announce;
pub(crate) mod appearance;
mod displays;
mod dpi;
mod hotkeys;
#[cfg(target_os = "windows")]
mod keyboard_layout;
pub(crate) mod languages;
#[cfg(target_os = "windows")]
mod login_item;
#[cfg(target_os = "windows")]
pub(super) use login_item::WinLoginItemWorker as LoginItemWorker;
#[cfg(target_os = "windows")]
mod panel;
mod register;
#[cfg(target_os = "windows")]
mod subclass;
#[cfg(target_os = "windows")]
mod win32;
#[cfg(target_os = "windows")]
pub(crate) mod window;
#[cfg(target_os = "windows")]
pub(crate) use host::{finish_open, handle, start, track_menu};

#[cfg(target_os = "windows")]
mod event_window {
    use crate::platform::NativeEvent;
    use async_channel::Sender;
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        rc::Rc,
    };
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::DestroyWindow};

    struct Route {
        sender: Sender<NativeEvent>,
        quit_msg: u32,
        reopen_msg: u32,
        menu: Cell<MenuState>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MenuState {
        Idle,
        Tracking,
        QuitPending,
    }

    thread_local! {
        // Keep Rust addresses out of window data. Messages can arrive during
        // creation and destruction too, when the window has no receiver.
        static ROUTES: RefCell<HashMap<usize, Rc<Route>>> = RefCell::default();
    }

    /// A hotkey or display watch window owned by this thread.
    pub(super) struct EventWindow {
        hwnd: HWND,
    }
    impl EventWindow {
        pub(super) fn new(hwnd: HWND, sender: Sender<NativeEvent>, quit_msg: u32) -> Self {
            Self::with_messages(hwnd, sender, quit_msg, 0)
        }
        pub(super) fn with_messages(
            hwnd: HWND,
            sender: Sender<NativeEvent>,
            quit_msg: u32,
            reopen_msg: u32,
        ) -> Self {
            let route = Rc::new(Route {
                sender,
                quit_msg,
                reopen_msg,
                menu: Cell::new(MenuState::Idle),
            });
            ROUTES.with_borrow_mut(|routes| routes.insert(hwnd.0 as usize, route));
            Self { hwnd }
        }
        pub(super) fn handle(&self) -> HWND {
            self.hwnd
        }
        pub(super) fn request_reopen(hwnd: HWND, msg: u32) -> bool {
            let Some(route) = Self::route(hwnd).filter(|r| msg != 0 && r.reopen_msg == msg) else {
                return false;
            };
            let _ = route.sender.try_send(NativeEvent::Reopen);
            true
        }
        pub(super) fn request_quit(hwnd: HWND, msg: u32, end_menu: impl FnOnce()) -> bool {
            let Some(route) = Self::route(hwnd).filter(|r| msg != 0 && r.quit_msg == msg) else {
                return false;
            };
            let _ = route.sender.try_send(NativeEvent::QuitRequested);
            // The only receiver is inside the menu loop. Wake it and prevent
            // an earlier buffered click from opening another menu before quit.
            if route.menu.replace(MenuState::QuitPending) == MenuState::Tracking {
                end_menu();
            }
            true
        }
        pub(super) fn track_menu(watch: Option<HWND>, show: impl FnOnce()) {
            let Some(route) = watch.and_then(Self::route) else {
                // A failed display watch does not disable the tray.
                return show();
            };
            if route.menu.get() != MenuState::Idle {
                return;
            }
            route.menu.set(MenuState::Tracking);
            show();
            if route.menu.get() == MenuState::Tracking {
                route.menu.set(MenuState::Idle);
            }
        }
        // A native callback can reenter while tracking. Never hold the
        // thread-local map borrow across a call into Windows.
        fn route(hwnd: HWND) -> Option<Rc<Route>> {
            ROUTES
                .try_with(|routes| routes.try_borrow().ok()?.get(&(hwnd.0 as usize)).cloned())
                .ok()?
        }
        pub(super) fn send(hwnd: HWND, event: NativeEvent) {
            if let Some(route) = Self::route(hwnd) {
                let _ = route.sender.try_send(event);
            }
        }
    }
    impl Drop for EventWindow {
        fn drop(&mut self) {
            let _ = ROUTES.try_with(|routes| routes.borrow_mut().remove(&(self.hwnd.0 as usize)));
            // SAFETY: created on this thread and owned until this single destruction.
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

#[cfg(target_os = "windows")]
mod host {
    use super::displays::DisplayWatch;
    use super::event_window::EventWindow;
    use super::hotkeys::{HotkeyHost, Win32Registrar, WinHotkeys};
    use super::keyboard_layout;
    use super::place;
    use super::win32::{self, SysWin32};
    use super::{appearance, dpi, panel, subclass};
    use crate::flags::Flags;
    use crate::log::{self, Sink, Stdout};
    use crate::overlay::view::{Notifier, PanelView};
    use crate::overlay::{
        self, OpenBatch, OpenResult, PanelHost, PanelOpen, PanelSlot, SharedSession, fade_fields,
        placement_scale, summon_fields,
    };
    use crate::platform::{DisplayInfo, NativeEvent, Rect, Shell, finish_update, tray::AppTray};
    use crate::store::Store;
    use crate::ui::theme::Theme;
    use gpui::{
        AnyWindowHandle, App, AppContext, BackgroundExecutor, BorrowAppContext, Bounds,
        DisplayId as GpuiDisplayId, Entity, Global, WindowBackgroundAppearance, WindowBounds,
        WindowKind, WindowOptions, point, px, size,
    };
    use orthant_core::engine::{AppEngine, AppState, EngineHost, Launch};
    use orthant_core::identity::{AppIdentity, PlatformKind};
    use orthant_core::recovery::{Reread, StoreProblem};
    use orthant_core::screens::WindowView;
    use orthant_core::session::{DisplayId, SessionId};
    use orthant_core::target::{CaptureRefusal, Captured, WindowControl};
    use orthant_core::tray::TrayEntry;
    use orthant_core::win::capture::{self, WinTarget};
    use orthant_core::win::foreground::{self, ForegroundMove};
    use orthant_core::win::place::{PlacementClock, PlacementTiming, px_rect_for};
    use orthant_core::win::resident::{self, Pool};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use std::{cell::OnceCell, rc::Rc};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    use windows::Win32::UI::WindowsAndMessaging::{
        EVENT_SYSTEM_FOREGROUND, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
        OBJID_WINDOW, SW_SHOWNOACTIVATE, ShowWindow, WINEVENT_OUTOFCONTEXT,
    };

    /// One open panel.
    pub struct WinPanel {
        handle: AnyWindowHandle,
        /// The display it covers, for the native announcement.
        display: DisplayId,
        /// In resident mode the monitor it was placed for, under which
        /// it is parked as its session ends. None per summon.
        resident: Option<resident::Key>,
    }

    /// The overlay, for the life of the app.
    pub(super) struct WinOverlay {
        pub(super) engine: WinEngine,
        pub(super) win_app_dir: &'static str,
        shell: Shell,
        pending_menu: Option<AppTray>,
        labels: HashMap<u64, String>,
        _appearance: appearance::Watch,
        events: async_channel::Sender<NativeEvent>,
        flags: Flags,
        watch: Option<ForegroundWatch>,
        /// The live session's panels observe it.
        notifier: Option<Entity<Notifier>>,
        /// In resident mode the panels hidden between sessions.
        pool: Pool<WinPanel>,
        /// The display broadcasts, for the life of the app (Orthant's main
        /// window's `WM_DISPLAYCHANGE` and `SPI_SETWORKAREA`).
        displays: Option<DisplayWatch>,
        /// Owns the window the hotkeys are registered on; dropped last.
        _host: HotkeyHost,
    }

    impl Global for WinOverlay {}

    pub(crate) fn start(
        cx: &mut App,
        flags: &Flags,
        identity: AppIdentity,
        store: Store,
        state: AppState,
        launch: Launch,
        events: async_channel::Sender<NativeEvent>,
    ) -> bool {
        match dpi::monitors() {
            Ok(list) => log::line(
                "displays:",
                &[
                    ("monitors", list.len().to_string()),
                    ("gpui", cx.displays().len().to_string()),
                ],
            ),
            Err(error) => log::line("displays: refused", &[("reason", error)]),
        }
        let host = match HotkeyHost::new(events.clone()) {
            Ok(host) => host,
            Err(error) => {
                log::line("hotkey: host failed", &[("error", error)]);
                return false;
            }
        };
        let keys = WinHotkeys::new(host.registrar(), Stdout);
        // WM_INPUTLANGCHANGE goes to the focused window, which can be
        // GPUI's Settings window instead of the hidden display watch.
        let layout_events = events.clone();
        cx.on_keyboard_layout_change(move |_| {
            let _ = layout_events.try_send(NativeEvent::KeyboardLayoutChanged);
        })
        .detach();
        let displays = match DisplayWatch::for_identity(events.clone(), &identity) {
            Ok(watch) => Some(watch),
            Err(error) => {
                log::line("displays: watch failed", &[("error", error)]);
                None
            }
        };
        // A placed panel's own scale change ends the session too (subclass).
        subclass::set_events(Some(events.clone()));
        let engine = AppEngine::new(
            identity,
            PlatformKind::Windows,
            state,
            keys,
            flags.seed_rect_offset,
            overlay::a11y::announce_path(),
        )
        .with_launch(launch);
        let shell = Shell::new(
            identity,
            store,
            engine.strings(),
            flags.dev_page,
            cx,
            &events,
        );
        cx.set_global(WinOverlay {
            win_app_dir: identity.win_app_dir,
            engine,
            shell,
            pending_menu: None,
            labels: HashMap::new(),
            _appearance: appearance::Watch::install(events.clone()),
            events,
            flags: flags.clone(),
            watch: None,
            notifier: None,
            pool: Pool::default(),
            displays,
            _host: host,
        });
        with_host(cx, |engine, host| {
            appearance::apply(host.cx);
            engine.set_text_scale(f64::from(Theme::get(host.cx).text_scale));
            let summary = engine.start(host, &mut Stdout);
            host.shell.ready(summary);
        });
        true
    }

    type WinEngine = AppEngine<WinHotkeys<Win32Registrar, Stdout>, PanelSlot<WinPanel>, WinTarget>;

    fn with_host(cx: &mut App, f: impl FnOnce(&mut WinEngine, &mut WinAppHost)) -> OpenBatch {
        let mut opens = OpenBatch::default();
        let (events, quit) = cx.update_global::<WinOverlay, _>(|overlay, cx| {
            let mut host = WinAppHost {
                cx,
                shell: &mut overlay.shell,
                pending_menu: &mut overlay.pending_menu,
                labels: &mut overlay.labels,
                opens: &mut opens,
                flags: &overlay.flags,
                events: &overlay.events,
                watch: &mut overlay.watch,
                notifier: &mut overlay.notifier,
                pool: &mut overlay.pool,
            };
            f(&mut overlay.engine, &mut host);
            Theme::set_language(host.cx, overlay.engine.strings().lang);
            overlay
                .engine
                .set_text_scale(f64::from(Theme::get(host.cx).text_scale));
            (
                overlay.engine.take_overlay_events(),
                overlay.shell.quit_reason,
            )
        });
        finish_update::<WinOverlay>(cx, events, quit);
        opens
    }

    pub(crate) fn handle(event: NativeEvent, cx: &mut App) -> OpenBatch {
        with_host(cx, |engine, host| {
            if crate::platform::handle_appearance(event, host.cx, engine, appearance::apply) {
                return;
            }
            engine.on_event(event, host, Instant::now, &mut Stdout)
        })
    }

    pub(crate) fn finish_open(id: SessionId, result: OpenResult, cx: &mut App) -> OpenBatch {
        with_host(cx, |engine, host| {
            engine.finish_open(id, result, host, Instant::now, &mut Stdout)
        })
    }

    /// TrackPopupMenu can dispatch native callbacks. Let them queue events
    /// without holding a GPUI borrow, then restore the tray before dispatch.
    pub(crate) fn track_menu(cx: &mut gpui::AsyncApp) {
        let (menu, watch) = cx.update_global::<WinOverlay, _>(|overlay, _| {
            (
                overlay.pending_menu.take(),
                overlay.displays.as_ref().map(DisplayWatch::hwnd),
            )
        });
        if let Some(tray) = menu {
            EventWindow::track_menu(watch, || tray.show_menu());
            cx.update_global::<WinOverlay, _>(|overlay, _| overlay.shell.tray = Some(tray));
        }
    }

    struct WinAppHost<'a> {
        shell: &'a mut Shell,
        pending_menu: &'a mut Option<AppTray>,
        labels: &'a mut HashMap<u64, String>,
        cx: &'a mut App,
        opens: &'a mut OpenBatch,
        flags: &'a Flags,
        events: &'a async_channel::Sender<NativeEvent>,
        watch: &'a mut Option<ForegroundWatch>,
        notifier: &'a mut Option<Entity<Notifier>>,
        pool: &'a mut Pool<WinPanel>,
    }

    impl EngineHost for WinAppHost<'_> {
        fn show_window(&mut self, view: &WindowView) {
            if !self.shell.launching_dev_page {
                crate::platform::show_screen(self.cx, view, appearance::apply);
            }
        }
        fn update_window(&mut self, view: &WindowView) {
            crate::window::update(
                self.cx,
                crate::window::Content::Screen(Box::new(view.clone())),
            );
        }
        fn hide_window(&mut self) {
            crate::window::hide(self.cx);
        }
        fn say(&mut self, text: &str) {
            crate::window::say(self.cx, text.into());
        }
        fn read_login_status(&mut self) {
            let _ = self.shell.replies.try_send(self.shell.login.status());
        }
        fn set_login_item(&mut self, on: bool) {
            let _ = self
                .shell
                .replies
                .try_send(self.shell.login.set_enabled(on));
        }
        fn open_login_settings(&mut self) {
            drop(self.shell.login.open_settings());
        }
        fn store_language(&mut self, tag: Option<&str>) -> bool {
            self.shell.choice.write(tag)
        }
        fn schedule_save(&mut self) {
            crate::platform::schedule_save(&mut self.shell.save_timer, self.events, self.cx);
        }
        fn active_display(&mut self) -> Option<DisplayInfo> {
            let mut cursor = POINT::default();
            // SAFETY: the output pointer is valid. The point is passed by value.
            let monitor = unsafe {
                GetCursorPos(&mut cursor).ok()?;
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            };
            dpi::display_info(monitor)
        }
        fn is_accessibility_trusted(&mut self) -> bool {
            true
        }
        fn sync_tray(&mut self, entries: &[TrayEntry]) {
            self.shell.sync_tray(entries, self.events);
        }
        fn show_tray_menu(&mut self) {
            *self.pending_menu = self.shell.tray.take();
        }
        fn set_ax_polling(&mut self, _: bool) {}
        fn request_or_open_accessibility(&mut self, _: bool) -> bool {
            false
        }
        fn read_keyboard_labels(&mut self) -> HashMap<u64, String> {
            self.refresh_keyboard_labels();
            self.labels.clone()
        }
        fn persist_state(&mut self, state: &AppState) -> Option<StoreProblem> {
            self.shell.persist_state(state)
        }
        fn reread_state(&mut self) -> Result<Reread, StoreProblem> {
            let legacy = || {
                let dirs = crate::store::OsBaseDirs::current().map_err(|e| e.to_string())?;
                crate::store::legacy::read_windows_defaults(&dirs)
            };
            self.shell.store.read_again(legacy, &mut crate::log::Stdout)
        }
        fn adopt_reread(&mut self) {
            self.shell.adopt_reread();
        }
        fn keep_state(&mut self, state: &AppState) -> Result<(), StoreProblem> {
            self.shell.keep_state(state)
        }
        fn request_quit(&mut self, reason: &'static str) {
            subclass::set_events(None);
            for panel in self.pool.drain() {
                let _ = panel
                    .handle
                    .update(self.cx, |_, window, _| window.remove_window());
            }
            self.shell.request_quit(reason, self.events);
        }
    }

    impl PanelHost for WinAppHost<'_> {
        type Panel = PanelSlot<WinPanel>;
        fn opens_async(&self) -> bool {
            self.opens.session().is_some()
        }
        fn beep(&mut self) {
            win32::beep();
        }

        fn displays(&mut self) -> Vec<DisplayInfo> {
            // None rather than a list that could put a panel on the wrong
            // monitor: the summon then logs outcome=no-displays.
            match dpi::monitors() {
                Ok(list) => list.into_iter().map(|m| m.info).collect(),
                Err(error) => {
                    log::line("displays: refused", &[("reason", error)]);
                    Vec::new()
                }
            }
        }

        fn pointer_display(&mut self) -> Option<DisplayId> {
            // Orthant's active panel: the monitor under the cursor.
            let mut cursor = POINT::default();
            // SAFETY: an out-pointer to a local.
            unsafe { GetCursorPos(&mut cursor) }.ok()?;
            // SAFETY: a plain query.
            let under = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
            dpi::monitors()
                .ok()?
                .into_iter()
                .find(|m| m.handle == under)
                .map(|m| m.info.id)
        }

        fn begin(&mut self, shared: &SharedSession) {
            overlay::seed_delay(shared, self.flags, &mut log::Stdout);
            *self.notifier = Some(self.cx.new(|_| Notifier));
        }

        fn end(&mut self) {
            self.opens.cancel();
            *self.notifier = None;
        }

        fn displays_changed(&mut self, reason: &'static str) {
            if self.flags.resident_panels() {
                let why = if reason == "WM_DPICHANGED" {
                    resident::Rebuild::Dpi
                } else {
                    resident::Rebuild::Monitors
                };
                self.pool.invalidate(why);
            }
        }

        fn changed(&mut self) {
            if let Some(n) = self.notifier.as_ref() {
                n.update(self.cx, |_, cx| cx.notify());
            }
        }

        fn open(
            &mut self,
            open: &PanelOpen,
            sink: &mut dyn Sink,
        ) -> Result<PanelSlot<WinPanel>, String> {
            if self.flags.resident_panels() {
                return self.open_resident(open, sink);
            }
            self.open_new(open, None)
        }

        fn close(&mut self, panel: Self::Panel) {
            let Some(panel) = Rc::into_inner(panel).and_then(|cell| cell.into_inner()) else {
                return;
            };
            if self.flags.resident_panels() {
                return self.park(panel);
            }
            let _ = panel
                .handle
                .update(self.cx, |_, window, _| window.remove_window());
        }

        fn announce(&mut self, panels: &[Self::Panel], display: DisplayId, text: &str) -> String {
            let Some(p) = panels
                .iter()
                .filter_map(|p| p.get())
                .find(|p| p.display == display)
            else {
                return "error:no-panel".into();
            };
            match p
                .handle
                .update(self.cx, |_, window, _| panel::hwnd_of(window))
            {
                Ok(Some(hwnd)) => match super::announce::post(hwnd, text) {
                    Ok(()) => "raised".into(),
                    Err(code) => format!("error:{code}"),
                },
                _ => "error:no-hwnd".into(),
            }
        }

        fn watch_clicks(&mut self, watch: Option<u32>) {
            match watch {
                Some(owner) => {
                    if self.watch.is_none() {
                        *self.watch = ForegroundWatch::install(self.events.clone(), owner);
                    }
                }
                None => *self.watch = None,
            }
        }
    }

    /// Capture and placement over Win32 (`capture`, `place`, `win32`).
    impl WindowControl for WinAppHost<'_> {
        type Target = WinTarget;

        /// The foreground target or the app beneath a tray or agent window.
        fn capture(
            &mut self,
            displays: &[DisplayInfo],
        ) -> Result<Captured<WinTarget>, CaptureRefusal> {
            capture::capture_with_beneath(&SysWin32, displays, win32::monitor_id, &mut Stdout)
        }

        /// One foreground task, detached (a dropped GPUI task is cancelled
        /// silently), whose placement answers once on the event channel, on
        /// every path: its guard answers `no-answer` if the task is dropped.
        fn place(
            &mut self,
            session: SessionId,
            target: WinTarget,
            rect: orthant_core::geometry::WinRect,
        ) {
            let answer = place::Answer::new(session, self.events.clone());
            let clock = TimerClock {
                started: Instant::now(),
                executor: self.cx.background_executor().clone(),
            };
            let want = px_rect_for(rect);
            self.cx
                .spawn(async move |_| {
                    let timing = PlacementTiming::default();
                    place::place_and_answer(
                        &SysWin32,
                        &target,
                        want,
                        &clock,
                        timing,
                        answer,
                        &mut Stdout,
                    )
                    .await;
                })
                .detach();
        }
    }

    /// Placement's clock: its waits are the executor's timers, so a poll never
    /// blocks the thread the panels and the event loop share.
    struct TimerClock {
        started: Instant,
        executor: BackgroundExecutor,
    }

    impl PlacementClock for TimerClock {
        fn elapsed(&self) -> Duration {
            self.started.elapsed()
        }

        fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
            self.executor.timer(duration)
        }
    }

    impl WinAppHost<'_> {
        fn refresh_keyboard_labels(&mut self) {
            *self.labels = keyboard_layout::current_labels();
        }

        /// Open a panel if none was parked for this display or the user opted out of reuse.
        fn open_new(
            &mut self,
            open: &PanelOpen,
            resident: Option<resident::Key>,
        ) -> Result<PanelSlot<WinPanel>, String> {
            let display = &open.display;
            let layout = open
                .shared
                .borrow()
                .panel(display.id)
                .map(|p| p.layout)
                .ok_or("the session has no panel for this display")?;
            let notifier = match self.notifier.as_ref() {
                Some(n) => n.clone(),
                None => self.cx.new(|_| Notifier),
            };
            let monitor = dpi::monitors()?
                .into_iter()
                .find(|m| m.info.id == display.id)
                .ok_or_else(|| format!("display {} is gone", display.id))?;
            let work = monitor.info.visible;
            let scale = monitor.info.scale;
            // The negative control is GPUI's own PopUp, shown and placed by
            // GPUI from these bounds (logical, for this display). The app
            // opens it hidden, so its overrides are in before it is shown.
            let stock = self.flags.no_overrides;
            let b = dpi::logical(work, scale);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(b.x as f32), px(b.y as f32)),
                    size: size(px(b.w as f32), px(b.h as f32)),
                })),
                titlebar: None,
                focus: false,
                show: stock,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                display_id: Some(GpuiDisplayId::new(monitor.handle.0 as usize as u64)),
                window_background: WindowBackgroundAppearance::Transparent,
                // A panel is never active, and the default would cap it near 30 fps.
                inactive_frame_interval: None,
                ..WindowOptions::default()
            };
            let flags = self.flags.clone();
            let events = self.events.clone();
            let request = open.clone();
            Ok(self.opens.open(self.cx, open, options, move |window, cx| {
                let open = &request;
                let result = (|| {
                    let hwnd = panel::hwnd_of(window).ok_or("no HWND behind the panel")?;
                    let mut applied = panel::configure(hwnd, &flags)?;
                    let mut nudged = "n/a".to_string();
                    if !stock {
                        let placed = dpi::place(hwnd, work)?;
                        nudged = placed.nudged.to_string();
                        // SAFETY: this window owns the live HWND on this thread.
                        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                        // GPUI's callbacks cannot borrow the app during setup.
                        // Read back final size and scale, then allow live DPI changes.
                        window.bounds_changed(cx);
                        if !subclass::mark_placed(hwnd) {
                            return Err("could not mark panel placed".into());
                        }
                        applied.extend([
                            panel::PLACE_ON_WORK_AREA,
                            panel::SHOW_NO_ACTIVATE,
                            panel::DISMISS_ON_DPI_CHANGE,
                        ]);
                    }
                    let facts = panel::facts(hwnd);
                    for workaround in &applied {
                        workaround.log(&mut Stdout, open.display.id);
                    }
                    panel_lines(
                        &mut Stdout,
                        open,
                        layout,
                        work,
                        &facts,
                        window.scale_factor(),
                        nudged,
                    );
                    Ok(WinPanel {
                        handle: window.window_handle(),
                        display: open.display.id,
                        resident,
                    })
                })();
                (
                    cx.new(|cx| PanelView::new(open, notifier, events, cx)),
                    result,
                )
            }))
        }

        /// Reuse the parked panel for this monitor or create one. Each `resident:`
        /// line is logged here, after the summon's `overlay active: ...
        /// via=summon` line, so each falls in its summon's group.
        fn open_resident(
            &mut self,
            open: &PanelOpen,
            sink: &mut dyn Sink,
        ) -> Result<PanelSlot<WinPanel>, String> {
            let id = open.display.id;
            let layout = open
                .shared
                .borrow()
                .panel(id)
                .map(|p| p.layout)
                .ok_or("the session has no panel for this display")?;
            let monitors = dpi::monitors()?;
            let key_of =
                |m: &dpi::Monitor| resident::Key::of(m.handle.0 as isize, m.info.visible, m.dpi);
            let now: Vec<resident::Key> = monitors.iter().map(key_of).collect();
            // A monitor, work area or scale changed while the panels were
            // hidden: none of them is shown again.
            self.prepare_resident(&now, sink);
            let monitor = monitors
                .iter()
                .find(|m| m.info.id == id)
                .ok_or_else(|| format!("display {id} is gone"))?;
            let key = key_of(monitor);
            if let Some(panel) = self.pool.take(&key) {
                // An equal monitor snapshot does not establish the HWND's
                // placement after a hidden change. Read the OS state before
                // accepting a no-move/no-size show; recreate on any mismatch
                // or unreadable handle, with no new subclass or fit operation.
                let hwnd = panel
                    .handle
                    .update(self.cx, |_, window, _| panel::hwnd_of(window))
                    .ok()
                    .flatten();
                let mismatch = hwnd.map_or(Some(resident::Rebuild::Monitors), |hwnd| {
                    key.mismatch(dpi::window_rect(hwnd), dpi::window_dpi(hwnd))
                });
                if let Some(why) = mismatch {
                    self.pool.park(key, panel);
                    self.pool.invalidate(why);
                    self.prepare_resident(&now, sink);
                } else {
                    return self
                        .reshow(open, panel, monitor.info.visible, layout, sink)
                        .map(|panel| Rc::new(OnceCell::from(panel)));
                }
            }
            resident::log_created(sink, id);
            self.open_new(open, Some(key))
        }

        /// Consume hidden notices and compare the complete monitor set only
        /// inside an open, so `rebuilt` belongs to this summon.
        fn prepare_resident(&mut self, now: &[resident::Key], sink: &mut dyn Sink) {
            if let Some((why, panels)) = self.pool.prepare(now) {
                resident::log_rebuilt(sink, why);
                for panel in panels {
                    let _ = panel
                        .handle
                        .update(self.cx, |_, window, _| window.remove_window());
                }
            }
        }

        /// A parked panel shown for this session: a fresh view (GPUI's
        /// `replace_root`, which refreshes the window), then `resident-show`;
        /// its cloak is lifted after GPUI presents the view's first frame.
        fn reshow(
            &mut self,
            open: &PanelOpen,
            panel: WinPanel,
            work: Rect,
            layout: orthant_core::session::Layout,
            sink: &mut dyn Sink,
        ) -> Result<WinPanel, String> {
            let display = &open.display;
            let notifier = match self.notifier.as_ref() {
                Some(n) => n.clone(),
                None => self.cx.new(|_| Notifier),
            };
            let events = self.events.clone();
            let mut gpui_scale = 0.0f32;
            let id = display.id;
            let shown = panel
                .handle
                .update(self.cx, |_, window, cx| {
                    let hwnd = panel::hwnd_of(window)?;
                    window.replace_root(cx, |window, cx| {
                        let presented = self.opens.reveal(open, window, cx, move |window| {
                            panel::reveal(window)?;
                            resident::log_reused(&mut Stdout, id);
                            Ok(())
                        });
                        PanelView::new(open, notifier, events, cx).on_first_present(presented)
                    });
                    gpui_scale = window.scale_factor();
                    Some(hwnd)
                })
                .map_err(|error| error.to_string())
                .and_then(|hwnd| hwnd.ok_or_else(|| "no HWND behind the parked panel".to_string()))
                .and_then(|hwnd| panel::show(hwnd).map(|()| hwnd));
            let hwnd = match shown {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    let _ = panel
                        .handle
                        .update(self.cx, |_, window, _| window.remove_window());
                    return Err(error);
                }
            };
            panel::RESIDENT_SHOW.log(sink, display.id);
            panel_lines(
                sink,
                open,
                layout,
                work,
                &panel::facts(hwnd),
                gpui_scale,
                "n/a".into(),
            );
            Ok(WinPanel {
                display: display.id,
                ..panel
            })
        }

        /// In resident mode the panel is hidden (`resident-hide`) and
        /// parked for its monitor, or, when it cannot be cloaked, closed.
        fn park(&mut self, panel: WinPanel) {
            let hwnd = panel
                .handle
                .update(self.cx, |_, window, _| panel::hwnd_of(window))
                .ok()
                .flatten();
            match (panel.resident, hwnd) {
                (Some(key), Some(hwnd)) if panel::hide(hwnd) => {
                    panel::RESIDENT_HIDE.log(&mut Stdout, panel.display);
                    self.pool.park(key, panel);
                }
                _ => {
                    let _ = panel
                        .handle
                        .update(self.cx, |_, window, _| window.remove_window());
                }
            }
        }
    }

    /// The lines a panel logs once it is up, new or shown again: `overlay
    /// summon:`, `probe panel:` and `overlay fade:`.
    fn panel_lines(
        sink: &mut dyn Sink,
        open: &PanelOpen,
        layout: orthant_core::session::Layout,
        work: Rect,
        facts: &panel::Facts,
        gpui_scale: f32,
        nudged: String,
    ) {
        let session = open.session;
        let display = &open.display;
        let frame = facts.frame.unwrap_or_default();
        // Where the card, chip and cells are, in physical pixels, from the
        // window rect Windows reports.
        let k = placement_scale(display);
        let global = |r: orthant_core::geometry::WinRect| Rect {
            x: frame.x + r.x * k,
            y: frame.y + r.y * k,
            w: r.width * k,
            h: r.height * k,
        };
        sink.line(
            "overlay summon:",
            &summon_fields(session, open.active, gpui_scale, k, display.id),
        );
        // The panel facts line keeps the probe panel's name and fields,
        // which `run.facts` reads; `press=` is now the cell area.
        sink.line(
            "probe panel:",
            &[
                ("id", session.to_string()),
                ("display", display.id.to_string()),
                ("frame", frame.describe()),
                ("work", work.describe()),
                ("press", global(layout.cells).describe()),
                ("class", facts.class.clone()),
                ("ex-style", format!("0x{:08X}", facts.ex_style)),
                ("no-activate", facts.no_activate.to_string()),
                ("subclass", facts.subclass.to_string()),
                ("mouse-activate", facts.mouse_activate.to_string()),
                ("dpi", facts.dpi.to_string()),
                ("monitor-dpi", facts.monitor_dpi.to_string()),
                ("gpui-scale", gpui_scale.to_string()),
                ("nudged", nudged),
                ("visible", facts.visible.to_string()),
                ("card", global(layout.card).describe()),
                ("chip", global(layout.chip).describe()),
            ],
        );
        // Orthant has no fade on Windows, and reads no Reduce Motion for
        // one; the line says so, so a reader never has to infer it. A new
        // session's panels are new windows, or by default
        // parked ones given a fresh view, so no earlier selection can be on
        // them (`a_new_session_never_draws_the_last_ones_selection`).
        sink.line(
            "overlay fade:",
            &fade_fields(session, display.id, 0, 0, None, false),
        );
    }

    /// Click-away: Orthant's foreground hook (`windows_overlay_set.cpp:1014`),
    /// out of context, so its callback runs from this thread's message loop.
    /// Live only while a session is up. `owner` is the captured window's
    /// process, whose own windows keep the session up.
    struct ForegroundWatch {
        hook: HWINEVENTHOOK,
    }

    struct WatchState {
        hook: HWINEVENTHOOK,
        owner: u32,
        own_pid: u32,
        own_thread: u32,
        events: async_channel::Sender<NativeEvent>,
        ended: bool,
    }

    thread_local! {
        static WATCH: RefCell<Option<WatchState>> = const { RefCell::new(None) };
    }

    fn owner_of(hwnd: HWND) -> (u32, u32) {
        let mut pid = 0u32;
        // SAFETY: an out-pointer to a local; any HWND, a gone one gives 0.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (pid, thread)
    }

    fn class_of(hwnd: HWND) -> String {
        let mut name = [0u16; 64];
        // SAFETY: a buffer of this function's own.
        let len = unsafe { GetClassNameW(hwnd, &mut name) }.max(0) as usize;
        String::from_utf16_lossy(&name[..len])
    }

    impl ForegroundWatch {
        fn install(
            events: async_channel::Sender<NativeEvent>,
            owner: u32,
        ) -> Option<ForegroundWatch> {
            let own_pid = std::process::id();
            // SAFETY: a plain query.
            let own_thread = unsafe { GetCurrentThreadId() };
            WATCH.with(|w| {
                *w.borrow_mut() = Some(WatchState {
                    hook: HWINEVENTHOOK::default(),
                    owner,
                    own_pid,
                    own_thread,
                    events,
                    ended: false,
                })
            });
            // SAFETY: a static callback; WINEVENT_OUTOFCONTEXT needs no module.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(on_foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if hook.is_invalid() {
                WATCH.with(|w| *w.borrow_mut() = None);
                log::line("overlay click-away: not hooked", &[]);
                return None;
            }
            WATCH.with(|w| {
                if let Some(state) = w.borrow_mut().as_mut() {
                    state.hook = hook;
                }
            });
            log::line(
                "overlay click-away: watching",
                &[("owner", owner.to_string())],
            );
            // A move made before the hook existed, since the capture, is read
            // once now by the same rule (Show's last lines), and ends the
            // session as a click-away.
            // SAFETY: a plain query.
            on_change(hook, unsafe { GetForegroundWindow() });
            Some(ForegroundWatch { hook })
        }
    }

    impl Drop for ForegroundWatch {
        fn drop(&mut self) {
            // SAFETY: the hook `install` set, removed once.
            let _ = unsafe { UnhookWinEvent(self.hook) };
            WATCH.with(|w| *w.borrow_mut() = None);
        }
    }

    /// # Safety
    /// A WinEvent callback invoked on the installing thread with a system-supplied handle.
    unsafe extern "system" fn on_foreground(
        hook: HWINEVENTHOOK,
        _event: u32,
        hwnd: HWND,
        object: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        if object != OBJID_WINDOW.0 || hwnd.is_invalid() {
            return;
        }
        on_change(hook, hwnd);
    }

    fn on_change(hook: HWINEVENTHOOK, hwnd: HWND) {
        if hwnd.is_invalid() {
            return;
        }
        let (pid, thread) = owner_of(hwnd);
        let shell = foreground::is_shell_surface(&class_of(hwnd));
        WATCH.with(|w| {
            // try_borrow_mut: a callback re-entered from inside one is ignored.
            let Ok(mut slot) = w.try_borrow_mut() else {
                return;
            };
            let Some(state) = slot.as_mut() else { return };
            // An event an earlier session's hook queued is not this one's.
            if state.hook != hook || state.ended {
                return;
            }
            let change = foreground::classify(
                pid,
                thread,
                shell,
                state.own_pid,
                state.own_thread,
                state.owner,
            );
            if change == ForegroundMove::Stays {
                return;
            }
            state.ended = true;
            log::line(
                &format!(
                    "overlay foreground moved: {}",
                    foreground::describe(change, pid)
                ),
                &[],
            );
            let _ = state.events.try_send(NativeEvent::ClickAway);
        });
    }
}

mod place {
    use crate::{
        log::{self, Sink},
        platform::NativeEvent,
    };
    use orthant_core::{
        session::SessionId,
        target::{PlaceFailure, PlaceOutcome},
        win::{
            capture::{PxRect, WinTarget},
            place::{PlacementClock, PlacementTiming, Placer, place_window},
        },
    };
    /// The one answer a placement owes its session, as `NativeEvent::Placed`.
    /// [`Answer::send`] consumes it, so it cannot answer twice; dropped without
    /// having answered (its task cancelled, the app quitting), it answers
    /// `Failed no-answer`.
    pub struct Answer {
        session: SessionId,
        /// Taken by the one send, so the guard sends nothing after it.
        events: Option<async_channel::Sender<NativeEvent>>,
    }

    impl Answer {
        pub fn new(session: SessionId, events: async_channel::Sender<NativeEvent>) -> Answer {
            Answer {
                session,
                events: Some(events),
            }
        }

        pub fn session(&self) -> SessionId {
            self.session
        }

        pub fn send(mut self, outcome: PlaceOutcome) {
            self.answer(outcome);
        }

        fn answer(&mut self, outcome: PlaceOutcome) {
            let Some(events) = self.events.take() else {
                return;
            };
            if let Err(error) = events.try_send(NativeEvent::Placed {
                session: self.session,
                outcome,
            }) {
                log::line(
                    "place: unsent",
                    &[
                        ("id", self.session.to_string()),
                        ("error", error.to_string()),
                    ],
                );
            }
        }
    }

    impl Drop for Answer {
        fn drop(&mut self) {
            self.answer(PlaceOutcome::Failed {
                reason: PlaceFailure::NoAnswer,
                landed: None,
            });
        }
    }

    /// One placement and its one answer: `place_window`, its trace logged as
    /// `place trace: id=<n> <trace>`, then its outcome sent.
    pub async fn place_and_answer(
        placer: &impl Placer,
        target: &WinTarget,
        want: PxRect,
        clock: &impl PlacementClock,
        timing: PlacementTiming,
        answer: Answer,
        sink: &mut dyn Sink,
    ) {
        let (outcome, trace) = place_window(placer, target, want, clock, timing).await;
        sink.line(
            &format!("place trace: id={} {trace}", answer.session()),
            &[],
        );
        answer.send(outcome);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use orthant_core::{target::PlaceRefusal, win::place::fake::*};
        use std::{
            pin::pin,
            task::{Context, Waker},
            time::Duration,
        };
        fn label(outcome: PlaceOutcome) -> String {
            match outcome {
                PlaceOutcome::Placed { .. } => "placed".into(),
                PlaceOutcome::Refused(reason) => format!("refused {}", reason.label()),
                PlaceOutcome::Failed { reason, .. } => format!("failed {}", reason.label()),
            }
        }

        #[test]
        fn every_outcome_path_answers_exactly_once() {
            for (i, ((case, twin), (_, w))) in
                every_path().into_iter().zip(every_path()).enumerate()
            {
                let (want, trace) = place(&twin, LEFT_HALF, &FakeClock::default());
                let (tx, rx) = async_channel::unbounded();
                let mut lines: Vec<String> = vec![];
                run(place_and_answer(
                    &w,
                    &target(),
                    LEFT_HALF,
                    &FakeClock::default(),
                    timing(),
                    Answer::new(SessionId(7), tx),
                    &mut lines,
                ));
                let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
                assert_eq!(answers.len(), 1, "path {i} {case}: {answers:?}");
                let NativeEvent::Placed { session, outcome } = answers[0] else {
                    panic!("path {i} {case}: {:?}", answers[0]);
                };
                assert_eq!(
                    (session, outcome),
                    (SessionId(7), want),
                    "path {i} {case}: the placement's own outcome"
                );
                assert_eq!(label(outcome), case, "path {i}");
                assert_eq!(
                    w.beeps(),
                    u32::from(matches!(outcome, PlaceOutcome::Refused(_))),
                    "path {i} {case}"
                );
                assert_eq!(lines.len(), 1, "path {i} {case}: {lines:?}");
                assert_eq!(lines[0], format!("[orthant] place trace: id=7 {trace}"));
                assert!(
                    lines[0].starts_with("[orthant] place trace: id=7 target=[0,0,960,1040] "),
                    "{}",
                    lines[0]
                );
                if let PlaceOutcome::Refused(_) = outcome {
                    assert!(
                        w.writes().is_empty(),
                        "path {i} {case}: refused, so nothing was written"
                    );
                }
            }
        }

        /// A clock whose waits never end: the placement parks at its first poll.
        struct StuckClock;

        impl PlacementClock for StuckClock {
            fn elapsed(&self) -> Duration {
                Duration::ZERO
            }
            fn sleep(&self, _: Duration) -> impl Future<Output = ()> {
                std::future::pending()
            }
        }

        #[test]
        fn dropped_or_cancelled_placement_future_sends_no_answer_fallback_exactly_once() {
            // Cancellation can precede even the first poll, or happen
            // while waiting for a maximized window to restore.
            for poll in [false, true] {
                let w = FakeWindow::maximized();
                let (tx, rx) = async_channel::unbounded();
                let mut lines = vec![];
                let captured = target();
                {
                    let work = place_and_answer(
                        &w,
                        &captured,
                        LEFT_HALF,
                        &StuckClock,
                        timing(),
                        Answer::new(SessionId(3), tx),
                        &mut lines,
                    );
                    let mut work = pin!(work);
                    if poll {
                        assert!(
                            work.as_mut()
                                .poll(&mut Context::from_waker(Waker::noop()))
                                .is_pending()
                        );
                    }
                    assert!(rx.try_recv().is_err());
                }
                assert!(w.writes().is_empty());
                assert!(lines.is_empty());
                assert!(matches!(
                    rx.try_recv(),
                    Ok(NativeEvent::Placed {
                        session: SessionId(3),
                        outcome: PlaceOutcome::Failed {
                            reason: PlaceFailure::NoAnswer,
                            landed: None
                        }
                    })
                ));
                assert!(matches!(
                    rx.try_recv(),
                    Err(async_channel::TryRecvError::Closed)
                ));
            }
        }

        #[test]
        fn a_placement_dropped_unanswered_is_answered_by_its_guard() {
            // The work parked at pass 1's first poll, then dropped, as GPUI drops
            // a cancelled task: the guard answers once, for its session.
            let w = FakeWindow::new(PxRect::new(100, 100, 900, 700));
            let (tx, rx) = async_channel::unbounded();
            let mut lines: Vec<String> = vec![];
            let captured = target();
            {
                let work = place_and_answer(
                    &w,
                    &captured,
                    LEFT_HALF,
                    &StuckClock,
                    timing(),
                    Answer::new(SessionId(4), tx),
                    &mut lines,
                );
                let mut work = pin!(work);
                assert!(
                    work.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert_eq!(w.writes().len(), 1, "pass 1 wrote, then waited");
                assert!(rx.try_recv().is_err(), "no answer while the work is live");
            }
            let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert_eq!(answers.len(), 1, "{answers:?}");
            assert!(
                matches!(
                    answers[0],
                    NativeEvent::Placed {
                        session: SessionId(4),
                        outcome: PlaceOutcome::Failed {
                            reason: PlaceFailure::NoAnswer,
                            landed: None
                        }
                    }
                ),
                "{:?}",
                answers[0]
            );
            assert!(lines.is_empty(), "no trace: the placement never finished");
            // An answer never sent at all: the same.
            let (tx, rx) = async_channel::unbounded();
            drop(Answer::new(SessionId(5), tx));
            let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert!(
                matches!(
                    answers[..],
                    [NativeEvent::Placed {
                        session: SessionId(5),
                        outcome: PlaceOutcome::Failed {
                            reason: PlaceFailure::NoAnswer,
                            ..
                        }
                    }]
                ),
                "{answers:?}"
            );
            // One sent: nothing more when it is dropped.
            let (tx, rx) = async_channel::unbounded();
            Answer::new(SessionId(6), tx).send(PlaceOutcome::Refused(PlaceRefusal::Elevated));
            let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            assert!(
                matches!(
                    answers[..],
                    [NativeEvent::Placed {
                        session: SessionId(6),
                        outcome: PlaceOutcome::Refused(_)
                    }]
                ),
                "{answers:?}"
            );
        }
    }
}
