//! The macOS platform layer: Carbon hotkeys (`hotkeys`), displays, the
//! click-away monitors and the display-change observer (`monitors`), the
//! overlay panel's overrides (`panel`) and its fade (`fade`), joined here into
//! the grid overlay's host, with the native announcement (`announce`), and
//! capture and placement over the Accessibility API (`windows`, deciding over
//! the `ax` trait, which `ax_sys` implements).

mod activation;
mod announce;
pub(crate) mod appearance;
mod ax_sys;
mod defaults;
pub(crate) use defaults::read_persistent_domain;
mod fade;
mod hotkeys;
mod keyboard_layout;
pub(crate) mod languages;
mod login_item;
pub(crate) mod menu;
mod monitors;
mod panel;
pub(crate) mod window;

use crate::flags::Flags;
use crate::log::{self, Sink};
use crate::overlay::view::{Notifier, PanelView};
use crate::overlay::{
    self, OpenBatch, OpenResult, PanelHost, PanelOpen, PanelSlot, SharedSession, fade_fields,
    placement_scale, summon_fields,
};
use crate::platform::{
    DisplayInfo, NativeEvent, PanelSetup, Rect, Shell, finish_update, tray::AppTray,
};
use crate::store::Store;
use crate::ui::theme::Theme;
pub use ax_sys::{request_trust as request_accessibility, trusted as accessibility_trusted};
use gpui::{
    AnyWindowHandle, App, AppContext, BorrowAppContext, Bounds, DisplayId as GpuiDisplayId, Entity,
    Global, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use hotkeys::CarbonHotkeys;
use keyboard_layout::LayoutObserver;
pub(super) use login_item::MacLoginItemWorker as LoginItemWorker;
use objc2::MainThreadMarker;
use objc2::encode::{Encode, Encoding};
use orthant_core::engine::{AppEngine, AppState, EngineHost, Launch};
use orthant_core::fading::{self, Fading, Removal};
use orthant_core::geometry::WinRect;
use orthant_core::identity::{AppIdentity, PlatformKind};
use orthant_core::mac::{
    Generation,
    ax::Ax,
    eui::{
        AppIncarnation, AxOutcome, EUI_RESTORE_DELAYS, EuiDebtStore, EuiRestoreLedger,
        IncarnationCheck, MainRetryAction, ProbeAction, RestoreVerdict, on_main_retry,
        on_probe_incarnation, restore_verdict,
    },
    windows::{self, DeferredEuiRestore},
};
use orthant_core::recovery::{Reread, StoreProblem};
use orthant_core::screens::WindowView;
use orthant_core::session::{DisplayId, SessionId};
use orthant_core::target::{CaptureRefusal, Captured, WindowControl};
use orthant_core::tray::TrayEntry;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[repr(C)]
struct NSOperatingSystemVersion {
    major: isize,
    minor: isize,
    patch: isize,
}

// SAFETY: Foundation typedefs an anonymous struct of three NSInteger fields.
unsafe impl Encode for NSOperatingSystemVersion {
    const ENCODING: Encoding = Encoding::Struct("?", &[isize::ENCODING; 3]);
}

pub(crate) fn major_version() -> Option<u32> {
    // SAFETY: NSProcessInfo returns the version by value, independent of language.
    unsafe {
        let info: *mut objc2::runtime::AnyObject =
            objc2::msg_send![objc2::class!(NSProcessInfo), processInfo];
        let version: NSOperatingSystemVersion = objc2::msg_send![info, operatingSystemVersion];
        version.major.try_into().ok()
    }
}

/// NSString indexes count UTF-16 code units.
#[repr(C)]
struct NSRange {
    location: usize,
    length: usize,
}

// SAFETY: Foundation's _NSRange contains two consecutive NSUInteger fields.
unsafe impl Encode for NSRange {
    const ENCODING: Encoding = Encoding::Struct("_NSRange", &[usize::ENCODING, usize::ENCODING]);
}

fn ns_string(value: &str) -> objc2::rc::Retained<objc2::runtime::AnyObject> {
    let units: Vec<_> = value.encode_utf16().collect();
    // SAFETY: NSString copies the supplied UTF-16 units before returning.
    unsafe {
        objc2::msg_send![objc2::class!(NSString), stringWithCharacters: units.as_ptr(), length: units.len()]
    }
}

/// # Safety
/// The argument must be a live, unchanging NSString throughout this copy.
unsafe fn rust_string(value: *const objc2::runtime::AnyObject) -> Option<String> {
    // SAFETY: the buffer holds exactly the receiver's length in UTF-16 units.
    unsafe {
        let length: usize = objc2::msg_send![value, length];
        let mut units = vec![0_u16; length];
        // Copy the whole string. Swift-backed NSStrings encode NSRange
        // differently from Foundation in getCharacters:range:.
        let _: () = objc2::msg_send![value, getCharacters: units.as_mut_ptr()];
        String::from_utf16(&units).ok()
    }
}

/// AppKit's geometry, for messages that return it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

// SAFETY: each matches its C struct field for field, f64 being CGFloat on the
// 64-bit Macs this runs on.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: repr(C) width and height are both 64-bit CGFloat.
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: repr(C) uses CGPoint followed by CGSize as in AppKit.
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

/// One open panel.
pub struct MacPanel {
    handle: AnyWindowHandle,
    native: panel::NativePanel,
    session: SessionId,
    display: DisplayId,
    /// The build fades (not `--no-overrides`): it fades out unless Reduce
    /// Motion is on at the dismissal, whatever it was at the summon.
    fades: bool,
}

/// A panel of an ended session, fading out.
struct FadingPanel {
    handle: AnyWindowHandle,
    native: panel::NativePanel,
    session: SessionId,
    display: DisplayId,
}

type FadingPanels = Rc<RefCell<Fading<FadingPanel>>>;

type MacEngine = AppEngine<CarbonHotkeys, PanelSlot<MacPanel>, Target>;

/// UI-thread owners retained until explicit shutdown.
struct MacOverlay {
    engine: MacEngine,
    shell: Shell,
    pending_menu: Option<AppTray>,
    ax_poll_task: Option<gpui::Task<()>>,
    _layout: Option<LayoutObserver>,
    _appearance: appearance::Watch,
    /// Main-thread ownership outlives both the placement and its host.
    eui: EuiRetryState<ax_sys::Element>,
    events: async_channel::Sender<NativeEvent>,
    flags: Flags,
    clicks: Option<monitors::ClickAway>,
    /// The NSWindow pointers of every panel still on screen, a fading one
    /// included, which the local monitor lets through.
    panels: Rc<RefCell<Vec<usize>>>,
    /// The live session's panels observe it.
    notifier: Option<Entity<Notifier>>,
    /// Panels of ended sessions still fading out.
    fading: FadingPanels,
    /// Display changes, for the life of the app (Orthant's `screensChanged`).
    _screens: monitors::ScreenWatch,
}

impl Global for MacOverlay {}

pub(crate) fn start(
    cx: &mut App,
    flags: &Flags,
    identity: AppIdentity,
    store: Store,
    state: AppState,
    launch: Launch,
    events: async_channel::Sender<NativeEvent>,
) -> bool {
    let _main = MainThreadMarker::new().expect("macOS startup requires the main thread");
    // Once, before any capture: a hung target then costs one timeout per
    // message, not macOS's default.
    let timeout = ax_sys::set_messaging_timeout(windows::MESSAGING_TIMEOUT_S);
    if timeout != 0 {
        log::line(
            "ax: messaging timeout refused",
            &[("code", timeout.to_string())],
        );
    }
    log::line(
        "displays:",
        &[
            ("nsscreen", monitors::displays().len().to_string()),
            ("gpui", cx.displays().len().to_string()),
        ],
    );
    let hotkeys = match CarbonHotkeys::new(identity.carbon_signature, events.clone()) {
        Ok(hotkeys) => hotkeys,
        Err(status) => {
            log::line("hotkey: handler failed", &[("status", status.to_string())]);
            return false;
        }
    };
    let engine = AppEngine::new(
        identity,
        PlatformKind::Mac,
        state,
        hotkeys,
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
    menu::bind(cx, events.clone());
    menu::install(cx, engine.strings());
    cx.set_global(MacOverlay {
        engine,
        shell,
        pending_menu: None,
        ax_poll_task: None,
        _layout: Some(LayoutObserver::install(events.clone())),
        _appearance: appearance::Watch::install(events.clone()),
        eui: EuiRetryState::default(),
        _screens: monitors::ScreenWatch::install(events.clone()),
        events,
        flags: flags.clone(),
        clicks: None,
        panels: Rc::default(),
        notifier: None,
        fading: FadingPanels::default(),
    });
    with_host(cx, |engine, host| {
        appearance::apply(host.cx);
        engine.set_text_scale(f64::from(Theme::get(host.cx).text_scale));
        let summary = engine.start(host, &mut log::Stdout);
        host.shell.ready(summary);
    });
    true
}

fn with_host(cx: &mut App, f: impl FnOnce(&mut MacEngine, &mut MacAppHost)) -> OpenBatch {
    let mut opens = OpenBatch::default();
    let (events, quit) = cx.update_global::<MacOverlay, _>(|overlay, cx| {
        let mut host = MacAppHost {
            cx,
            shell: &mut overlay.shell,
            pending_menu: &mut overlay.pending_menu,
            ax_poll_task: &mut overlay.ax_poll_task,
            eui: &mut overlay.eui,
            opens: &mut opens,
            flags: &overlay.flags,
            events: &overlay.events,
            clicks: &mut overlay.clicks,
            panels: &overlay.panels,
            notifier: &mut overlay.notifier,
            fading: &overlay.fading,
            setup: PanelSetup::default(),
        };
        let previous = overlay.engine.strings();
        f(&mut overlay.engine, &mut host);
        if overlay.engine.strings() != previous {
            menu::install(host.cx, overlay.engine.strings());
        }
        Theme::set_language(host.cx, overlay.engine.strings().lang);
        overlay
            .engine
            .set_text_scale(f64::from(Theme::get(host.cx).text_scale));
        (
            overlay.engine.take_overlay_events(),
            overlay.shell.quit_reason,
        )
    });
    finish_update::<MacOverlay>(cx, events, quit);
    opens
}

pub fn reopen(cx: &mut App) {
    if let Some(overlay) = cx.try_global::<MacOverlay>() {
        let _ = overlay.events.try_send(NativeEvent::Reopen);
    }
}

pub(crate) fn handle(event: NativeEvent, cx: &mut App) -> OpenBatch {
    with_host(cx, |engine, host| {
        if crate::platform::handle_appearance(event, host.cx, engine, appearance::apply) {
            return;
        }
        engine.on_event(event, host, Instant::now, &mut log::Stdout)
    })
}

pub(crate) fn finish_open(id: SessionId, result: OpenResult, cx: &mut App) -> OpenBatch {
    with_host(cx, |engine, host| {
        engine.finish_open(id, result, host, Instant::now, &mut log::Stdout)
    })
}

/// AppKit tracks the menu inside a nested loop. Pause the serial pump,
/// releasing the GPUI borrow while native callbacks enqueue new events.
pub(crate) fn track_menu(cx: &mut gpui::AsyncApp) {
    let menu = cx.update_global::<MacOverlay, _>(|overlay, _| overlay.pending_menu.take());
    if let Some(tray) = menu {
        tray.show_menu();
        cx.update_global::<MacOverlay, _>(|overlay, _| overlay.shell.tray = Some(tray));
    }
}

/// Whether the event AppKit is dispatching is a left mouse-down or mouse-up:
/// `[NSApp currentEvent]`, the native event behind the GPUI event being
/// handled (GPUI's view handles `mouseDown:` and `mouseUp:` synchronously).
pub fn native_left_mouse() -> bool {
    /// `NSEventTypeLeftMouseDown`, `NSEventTypeLeftMouseUp`.
    const LEFT_MOUSE_DOWN: usize = 1;
    const LEFT_MOUSE_UP: usize = 2;
    // SAFETY: AppKit messages on the main thread; a nil event answers false.
    unsafe {
        let app: *mut objc2::runtime::AnyObject =
            objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let event: *mut objc2::runtime::AnyObject = objc2::msg_send![app, currentEvent];
        if event.is_null() {
            return false;
        }
        let kind: usize = objc2::msg_send![event, type];
        kind == LEFT_MOUSE_DOWN || kind == LEFT_MOUSE_UP
    }
}

fn set_ax_polling(
    task: &mut Option<gpui::Task<()>>,
    enabled: bool,
    events: &async_channel::Sender<NativeEvent>,
    cx: &mut App,
) {
    if !enabled {
        *task = None;
    } else if task.is_none() {
        let events = events.clone();
        *task = Some(cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                if events.try_send(NativeEvent::AccessibilityPollTick).is_err() {
                    break;
                }
            }
        }));
    }
}

struct MacAppHost<'a> {
    shell: &'a mut Shell,
    pending_menu: &'a mut Option<AppTray>,
    ax_poll_task: &'a mut Option<gpui::Task<()>>,
    eui: &'a mut EuiRetryState<ax_sys::Element>,
    cx: &'a mut App,
    opens: &'a mut OpenBatch,
    flags: &'a Flags,
    events: &'a async_channel::Sender<NativeEvent>,
    clicks: &'a mut Option<monitors::ClickAway>,
    panels: &'a Rc<RefCell<Vec<usize>>>,
    notifier: &'a mut Option<Entity<Notifier>>,
    fading: &'a FadingPanels,
    /// What this summon read once for all its panels (`begin`).
    setup: PanelSetup,
}

/// A panel off screen at once (`orderOut:`), sent only from inside the panel's
/// window update, which runs only while the window lives: GPUI closes a removed window
/// only on a later turn of its executor (gpui_platform_macos 0.3.0
/// `window.rs:1491-1501`, `Drop` spawns the `close`), and a panel still
/// ordered in until then can be made key if the app activates meanwhile.
fn order_out(native: &panel::NativePanel) {
    // SAFETY: the panel's own NSWindow, still live (its GPUI window has not
    // been removed yet), on the main thread.
    unsafe {
        let _: () = objc2::msg_send![native.raw(), orderOut: std::ptr::null_mut::<objc2::runtime::AnyObject>()];
    }
}

/// Takes a faded panel off screen: off the local monitor's list, ordered
/// out, then out of GPUI, and says how it went.
fn remove_faded(cx: &mut App, panels: &Rc<RefCell<Vec<usize>>>, panel: FadingPanel, by: Removal) {
    panels.borrow_mut().retain(|&p| p != panel.native.address());
    let native = panel.native;
    let _ = panel.handle.update(cx, |_, window, _| {
        order_out(&native);
        window.remove_window()
    });
    log::line(
        "overlay fade out: removed",
        &[
            ("id", panel.session.to_string()),
            ("display", panel.display.to_string()),
            ("by", by.label().into()),
        ],
    );
}

impl EngineHost for MacAppHost<'_> {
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
        monitors::active_display()
    }
    fn is_accessibility_trusted(&mut self) -> bool {
        accessibility_trusted()
    }
    fn sync_tray(&mut self, entries: &[TrayEntry]) {
        self.shell.sync_tray(entries, self.events);
    }
    fn show_tray_menu(&mut self) {
        *self.pending_menu = self.shell.tray.take();
    }
    fn set_ax_polling(&mut self, enabled: bool) {
        set_ax_polling(self.ax_poll_task, enabled, self.events, self.cx);
    }
    fn request_or_open_accessibility(&mut self, already_prompted: bool) -> bool {
        if already_prompted {
            activation::open_accessibility_settings()
        } else {
            request_accessibility()
        }
    }
    fn read_keyboard_labels(&mut self) -> std::collections::HashMap<u64, String> {
        let _main = MainThreadMarker::new().expect("keyboard labels require the main thread");
        keyboard_layout::current_labels()
    }
    fn persist_state(&mut self, state: &AppState) -> Option<StoreProblem> {
        self.shell.persist_state(state)
    }
    fn reread_state(&mut self) -> Result<Reread, StoreProblem> {
        let legacy = || Ok(read_persistent_domain(AppIdentity::prod().mac_bundle_id));
        self.shell.store.read_again(legacy, &mut crate::log::Stdout)
    }
    fn adopt_reread(&mut self) {
        self.shell.adopt_reread();
    }
    fn keep_state(&mut self, state: &AppState) -> Result<(), StoreProblem> {
        self.shell.keep_state(state)
    }
    fn request_quit(&mut self, reason: &'static str) {
        self.shell.request_quit(reason, self.events);
        std::mem::take(self.eui).restore_on_quit(
            Instant::now,
            ax_sys::check_incarnation,
            |el, timeout| {
                if !el.set_timeout(timeout) {
                    return None;
                }
                ax_sys::SysAx.flag(el, windows::ENHANCED_UI).ok().flatten()
            },
            |el| ax_sys::SysAx.set_flag(el, windows::ENHANCED_UI, true),
            &mut log::Stdout,
        );
    }
}

impl PanelHost for MacAppHost<'_> {
    type Panel = PanelSlot<MacPanel>;
    fn opens_async(&self) -> bool {
        self.opens.session().is_some()
    }
    fn beep(&mut self) {
        ax_sys::beep();
    }

    fn displays(&mut self) -> Vec<DisplayInfo> {
        monitors::displays()
    }

    fn pointer_display(&mut self) -> Option<DisplayId> {
        monitors::pointer_display()
    }

    fn end_fades(&mut self) {
        let fading = self.fading.borrow_mut().take_all();
        for panel in fading {
            remove_faded(self.cx, self.panels, panel, Removal::Summon);
        }
    }

    fn begin(&mut self, shared: &SharedSession) {
        overlay::seed_delay(shared, self.flags, &mut log::Stdout);
        *self.notifier = Some(self.cx.new(|_| Notifier));
        // Once per summon, before any panel shows, as Orthant's show() reads it.
        self.setup = PanelSetup {
            reduce_motion: fade::reduce_motion(),
        };
    }

    fn end(&mut self) {
        self.opens.cancel();
        *self.notifier = None;
    }

    fn changed(&mut self) {
        if let Some(n) = self.notifier.as_ref() {
            n.update(self.cx, |_, cx| cx.notify());
        }
    }

    fn open(&mut self, open: &PanelOpen, _: &mut dyn Sink) -> Result<Self::Panel, String> {
        let session = open.session;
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
        let display_id = Some(GpuiDisplayId::new(u64::from(display.id.0)));
        if !self
            .cx
            .displays()
            .iter()
            .any(|d| Some(d.id()) == display_id)
        {
            return Err(format!("GPUI does not list display {}", display.id));
        }
        let origin = (
            display.visible.x - display.frame.x,
            display.visible.y - display.frame.y,
        );
        let v = display.visible;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(origin.0 as f32), px(origin.1 as f32)),
                size: size(px(v.w as f32), px(v.h as f32)),
            })),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_background: WindowBackgroundAppearance::Transparent,
            // A panel is never active, and the default would cap it near 30 fps.
            inactive_frame_interval: None,
            ..WindowOptions::default()
        };
        let flags = self.flags.clone();
        let events = self.events.clone();
        let setup = self.setup;
        let panels = self.panels.clone();
        let request = open.clone();
        Ok(self.opens.open(self.cx, open, options, move |window, cx| {
            let open = &request;
            let display = &open.display;
            let result = panel::native_window(window)
                .ok_or_else(|| "no native window behind the panel".to_string())
                .map(|native| {
                    let sink = &mut log::Stdout;
                    let applied = panel::configure(&native, &flags, &setup);
                    let dpr = window.scale_factor();
                    for workaround in &applied {
                        workaround.log(sink, display.id);
                    }
                    let facts = panel::facts(&native);
                    // Where the panel's card, chip and cells are, globally: from the frame
                    // AppKit reports, so a harness press lands on the panel as it is.
                    let k = placement_scale(display);
                    let global = |r: orthant_core::geometry::WinRect| Rect {
                        x: facts.frame.x + r.x * k,
                        y: facts.frame.y + r.y * k,
                        w: r.width * k,
                        h: r.height * k,
                    };
                    sink.line(
                        "overlay summon:",
                        &summon_fields(session, open.active, dpr, k, display.id),
                    );
                    // The panel facts line keeps the probe panel's name and fields, which
                    // `run.facts` reads on both platforms; `press=` is now the cell area,
                    // where a primary press begins a selection.
                    sink.line(
                        "probe panel:",
                        &[
                            ("id", session.to_string()),
                            ("display", display.id.to_string()),
                            ("frame", facts.frame.describe()),
                            ("press", global(layout.cells).describe()),
                            ("class", facts.class),
                            ("can-become-key", facts.can_become_key.to_string()),
                            ("can-become-main", facts.can_become_main.to_string()),
                            (
                                "key-only-if-needed",
                                facts
                                    .key_only_if_needed
                                    .map_or("n/a".into(), |v| v.to_string()),
                            ),
                            ("level", facts.level.to_string()),
                            ("style", facts.style.to_string()),
                            ("collection", facts.collection.to_string()),
                            ("shadow", facts.shadow.to_string()),
                            ("hides-on-deactivate", facts.hides_on_deactivate.to_string()),
                            ("opaque", facts.opaque.to_string()),
                            ("background-alpha", facts.background_alpha.to_string()),
                            (
                                "ignores-mouse-events",
                                facts.ignores_mouse_events.to_string(),
                            ),
                            ("card", global(layout.card).describe()),
                            ("chip", global(layout.chip).describe()),
                        ],
                    );
                    // Whether this panel fades, and for how long, as the summon decided:
                    // Orthant's 100 ms each way, none under Reduce Motion, none in a
                    // build without overrides. The suite's `run.fade` row reads this line.
                    let fades = !flags.no_overrides;
                    let ramp = fade::Fade::new(fades, setup.reduce_motion).ms();
                    sink.line(
                        "overlay fade:",
                        &fade_fields(
                            session,
                            display.id,
                            ramp,
                            ramp,
                            Some(setup.reduce_motion),
                            fades,
                        ),
                    );
                    panels.borrow_mut().push(native.address());
                    MacPanel {
                        handle: window.window_handle(),
                        native,
                        session,
                        display: display.id,
                        fades,
                    }
                });
            (
                cx.new(|cx| PanelView::new(open, notifier, events, cx)),
                result,
            )
        }))
    }

    fn close(&mut self, panel: Self::Panel) {
        let Some(panel) = Rc::into_inner(panel).and_then(|cell| cell.into_inner()) else {
            return;
        };
        // Reduce Motion is read again here, as Orthant's dismiss() does.
        let reduce_motion = fade::reduce_motion();
        let ms = fade::Fade::new(panel.fades, reduce_motion).ms();
        let MacPanel {
            handle,
            native,
            session,
            display,
            fades,
        } = panel;
        if fades {
            log::line(
                "overlay fade out:",
                &[
                    ("id", session.to_string()),
                    ("display", display.to_string()),
                    ("out-ms", ms.to_string()),
                    ("reduce-motion", reduce_motion.to_string()),
                ],
            );
        }
        if ms == 0 {
            self.panels.borrow_mut().retain(|&p| p != native.address());
            // No fade (Reduce Motion) in a build with the overrides: off
            // screen at once, as a faded one is (`order_out`), from inside the
            // window's update (so only while it lives). A stock build
            // (`--no-overrides`) keeps GPUI's own close.
            let _ = handle.update(self.cx, |_, window, _| {
                if fades {
                    order_out(&native);
                }
                window.remove_window()
            });
            return;
        }
        // Logged only now that it is sent.
        fade::FADE_OUT.log(&mut log::Stdout, display);
        // Off screen once the ramp ends, from AppKit's completion, or at the
        // deadline if that never comes, or at the next summon, whichever is
        // first. Until then the panel is still listed, so a press on it is not
        // a click-away, and its session is over, so it takes nothing.
        // Keyed by the fade, never by the address, which AppKit may reuse.
        let id = self.fading.borrow_mut().start(FadingPanel {
            handle,
            native: native.clone(),
            session,
            display,
        });
        let (done_tx, done_rx) = async_channel::bounded::<()>(1);
        fade::fade_out(&native, ms, move || {
            let _ = done_tx.try_send(());
        });
        // Each wait ends in `fading::after`, which takes the panel only for
        // the first of them to come.
        let (fading, panels) = (self.fading.clone(), self.panels.clone());
        self.cx
            .spawn(async move |cx| {
                let completion = async move {
                    let _ = done_rx.recv().await;
                };
                if let Some(panel) = fading::after(completion, fading, id).await {
                    cx.update(|cx| remove_faded(cx, &panels, panel, Removal::Completion));
                }
            })
            .detach();
        let (fading, panels) = (self.fading.clone(), self.panels.clone());
        let deadline = std::time::Duration::from_millis(u64::from(fade::FADE_DEADLINE_MS));
        self.cx
            .spawn(async move |cx| {
                let timer = cx.background_executor().timer(deadline);
                if let Some(panel) = fading::after(timer, fading, id).await {
                    cx.update(|cx| remove_faded(cx, &panels, panel, Removal::Deadline));
                }
            })
            .detach();
    }

    fn announce(
        &mut self,
        panels: &[Self::Panel],
        display: orthant_core::session::DisplayId,
        text: &str,
    ) -> String {
        match panels
            .iter()
            .filter_map(|p| p.get())
            .find(|p| p.display == display)
        {
            Some(p) => match announce::post(Some(&p.native), text) {
                Ok(()) => "posted".into(),
                Err(why) => format!("error:{why}"),
            },
            None => "error:no-panel".into(),
        }
    }

    /// The process is not needed: every press outside the panels ends the
    /// session (Orthant's event monitors).
    fn watch_clicks(&mut self, watch: Option<u32>) {
        if watch.is_some() {
            if self.clicks.is_none() {
                *self.clicks = Some(monitors::ClickAway::install(
                    self.events.clone(),
                    self.panels.clone(),
                ));
            }
        } else {
            *self.clicks = None;
        }
    }
}

/// What a summon captures and a commit places on macOS.
pub type Target = windows::MacTarget<ax_sys::Element>;

/// Capture and placement over the Accessibility API (`windows`), on the main
/// thread, each message bounded by the messaging timeout `start` set.
impl WindowControl for MacAppHost<'_> {
    type Target = Target;

    fn capture(&mut self, displays: &[DisplayInfo]) -> Result<Captured<Target>, CaptureRefusal> {
        // pid_t, which std hands over as a u32.
        windows::capture(&ax_sys::SysAx, std::process::id() as i32, displays)
    }

    /// Placed now, and answered once on the host's event channel, on every
    /// path; the controller hears it on its next event.
    fn place(&mut self, session: SessionId, target: Target, rect: orthant_core::geometry::WinRect) {
        if let Some(debt) = place_and_answer(
            &mut ax_sys::SysAx,
            self.eui,
            session,
            target,
            rect,
            self.events,
        ) {
            schedule_restore(self.cx, debt);
        }
    }
}

/// One placement and its one answer: `apply_frame`'s outcome, sent once as
/// `NativeEvent::Placed` for `session`. The controller refuses every summon
/// until that answer arrives. The target is released when this returns.
fn place_and_answer<A: Ax>(
    ax: &mut A,
    eui: &mut EuiRetryState<A::El>,
    session: SessionId,
    target: windows::MacTarget<A::El>,
    rect: WinRect,
    events: &async_channel::Sender<NativeEvent>,
) -> Option<DeferredEuiRestore> {
    let (outcome, deferred) = windows::apply_frame(ax, eui, &target, rect);
    if let Err(error) = events.try_send(NativeEvent::Placed { session, outcome }) {
        log::line(
            "place: unsent",
            &[("id", session.to_string()), ("error", error.to_string())],
        );
    }
    deferred
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProbeResult {
    Responsive,
    Gone,
    Retry,
}

fn probe_result(check: IncarnationCheck, probe: impl FnOnce() -> bool) -> ProbeResult {
    match on_probe_incarnation(check) {
        ProbeAction::Probe if probe() => ProbeResult::Responsive,
        ProbeAction::Probe | ProbeAction::RetryNext => ProbeResult::Retry,
        ProbeAction::SettleWithoutWrite => ProbeResult::Gone,
    }
}

fn debt_fields(debt: DeferredEuiRestore) -> [(&'static str, String); 2] {
    [
        ("pid", debt.incarnation.pid.to_string()),
        ("gen", debt.generation.0.to_string()),
    ]
}

/// Only the process identity crosses into the background task. Resuming the
/// foreground task serializes completions with placements on the main thread.
fn schedule_restore(cx: &mut App, debt: DeferredEuiRestore) {
    log::line("eui: deferred", &debt_fields(debt));
    cx.spawn(async move |cx| {
        for (attempt, delay) in EUI_RESTORE_DELAYS.into_iter().enumerate() {
            cx.background_executor().timer(delay).await;
            let app = debt.incarnation;
            let probe = cx
                .background_spawn(async move {
                    probe_result(ax_sys::check_incarnation(app), || {
                        ax_sys::probe_eui_for_pid(app.pid)
                    })
                })
                .await;
            if !cx.has_global::<MacOverlay>() {
                break;
            }
            let retry = cx.update_global::<MacOverlay, _>(|overlay, _| {
                overlay.eui.complete(
                    debt,
                    attempt,
                    probe,
                    ax_sys::check_incarnation,
                    |el| ax_sys::SysAx.set_flag(el, windows::ENHANCED_UI, true),
                    &mut log::Stdout,
                )
            });
            if !retry {
                break;
            }
        }
    })
    .detach();
}

struct EuiRetryState<H> {
    ledger: EuiRestoreLedger,
    handles: std::collections::HashMap<AppIncarnation, H>,
}

impl<H> Default for EuiRetryState<H> {
    fn default() -> Self {
        Self {
            ledger: EuiRestoreLedger::default(),
            handles: Default::default(),
        }
    }
}

impl<H> EuiDebtStore<H> for EuiRetryState<H> {
    fn claim(&mut self, app: AppIncarnation) -> bool {
        self.handles.remove(&app);
        self.ledger.claim(app)
    }

    fn defer(&mut self, app: AppIncarnation, app_el: H) -> Generation {
        self.handles.insert(app, app_el);
        self.ledger.owe(app)
    }
}

impl<H> EuiRetryState<H> {
    /// The event channel is closed. Consume the ledger on the main thread
    /// before the delayed tasks lose their global and retained elements.
    fn restore_on_quit(
        self,
        now: impl Fn() -> Instant,
        mut check: impl FnMut(AppIncarnation) -> IncarnationCheck,
        mut read: impl FnMut(&H, Duration) -> Option<bool>,
        mut write: impl FnMut(&H) -> AxOutcome,
        sink: &mut dyn Sink,
    ) {
        let deadline = now() + Duration::from_secs(1);
        let mut pending = self.ledger.pending();
        while let Some((app, generation)) = pending.next() {
            // Budget for a read, the write and its possible verification.
            // A hung target cannot consume the entire budget on one read.
            let left = deadline.saturating_duration_since(now());
            if left < Duration::from_millis(3) {
                sink.line(
                    "eui: quit deadline",
                    &[("remaining", (pending.len() + 1).to_string())],
                );
                break;
            }
            let timeout = (left / 3).min(Duration::from_millis(100));
            let el = &self.handles[&app];
            let debt = DeferredEuiRestore {
                incarnation: app,
                generation,
            };
            let probe = match on_probe_incarnation(check(app)) {
                ProbeAction::SettleWithoutWrite => continue,
                ProbeAction::Probe if now() + timeout <= deadline => match read(el, timeout) {
                    Some(true) => continue,
                    Some(false) => ProbeResult::Responsive,
                    None => ProbeResult::Retry,
                },
                ProbeAction::Probe | ProbeAction::RetryNext => ProbeResult::Retry,
            };
            let restore = |el: &H| {
                if now() + timeout * 2 <= deadline {
                    write(el)
                } else {
                    AxOutcome::Unavailable
                }
            };
            if self.needs_retry(debt, probe, &mut check, restore) {
                sink.line("eui: unresolved at quit", &debt_fields(debt));
            }
        }
    }

    /// Returns true only when another delayed attempt is still owed.
    fn complete(
        &mut self,
        debt: DeferredEuiRestore,
        attempt: usize,
        probe: ProbeResult,
        recheck: impl FnOnce(AppIncarnation) -> IncarnationCheck,
        write: impl FnOnce(&H) -> AxOutcome,
        sink: &mut dyn Sink,
    ) -> bool {
        let app = debt.incarnation;
        let owns = self.ledger.owns(app, debt.generation);
        // A stale probe needs neither a lookup nor a handle. An earlier match
        // on the background thread cannot vouch for the process now.
        if owns {
            let [pid, generation] = debt_fields(debt);
            sink.line(
                "eui: retry",
                &[pid, generation, ("attempt", (attempt + 1).to_string())],
            );
        }
        let retry = self.needs_retry(debt, probe, recheck, write);
        if retry && attempt + 1 < EUI_RESTORE_DELAYS.len() {
            return true;
        }
        if self.ledger.settle(app, debt.generation) {
            self.handles.remove(&app);
            if retry {
                sink.line("eui: exhausted", &debt_fields(debt));
            }
        }
        false
    }

    fn needs_retry(
        &self,
        debt: DeferredEuiRestore,
        probe: ProbeResult,
        recheck: impl FnOnce(AppIncarnation) -> IncarnationCheck,
        write: impl FnOnce(&H) -> AxOutcome,
    ) -> bool {
        let app = debt.incarnation;
        let owns = self.ledger.owns(app, debt.generation);
        let check = match probe {
            ProbeResult::Responsive if owns => recheck(app),
            ProbeResult::Gone => IncarnationCheck::Different,
            ProbeResult::Responsive | ProbeResult::Retry => IncarnationCheck::Unavailable,
        };
        match on_main_retry(owns, check) {
            MainRetryAction::DiscardStale | MainRetryAction::SettleWithoutWrite => false,
            MainRetryAction::RetryNext => true,
            MainRetryAction::WriteRestore => {
                restore_verdict(write(&self.handles[&app])) == RestoreVerdict::Retry
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::mac::ax::AxError;
    use orthant_core::{
        mac::ax::{
            AxError::{CannotComplete, InvalidElement, Other},
            FAILURE,
            fake::FakeAx as ChannelAx,
        },
        target::{PlaceFailure, PlaceOutcome},
    };
    use std::cell::Cell;

    #[test]
    fn the_major_version_matches_the_kernel() {
        let mut buf = [0u8; 64];
        let mut len = buf.len();
        // SAFETY: the named sysctl writes at most len bytes into buf.
        let result = unsafe {
            libc::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
        let version = std::ffi::CStr::from_bytes_with_nul(&buf[..len]).unwrap();
        let major = version.to_str().unwrap().split('.').next().unwrap();
        assert_eq!(major_version(), Some(major.parse().unwrap()));
    }

    #[gpui::test]
    fn ax_polling_ticks_once_per_interval_only_until_cancelled(cx: &mut gpui::TestAppContext) {
        let (events, received) = async_channel::unbounded();
        let mut task = None;
        let executor = cx.executor();
        let advance = |ms| {
            executor.advance_clock(std::time::Duration::from_millis(ms));
            while executor.tick() {}
        };
        cx.update(|cx| set_ax_polling(&mut task, true, &events, cx));
        advance(0);
        advance(1000);
        cx.update(|cx| set_ax_polling(&mut task, true, &events, cx));
        advance(499);
        assert!(received.try_recv().is_err());
        advance(1);
        assert!(matches!(
            received.try_recv(),
            Ok(NativeEvent::AccessibilityPollTick)
        ));
        advance(1500);
        assert!(matches!(
            received.try_recv(),
            Ok(NativeEvent::AccessibilityPollTick)
        ));
        assert!(received.try_recv().is_err());
        cx.update(|cx| set_ax_polling(&mut task, false, &events, cx));
        advance(3000);
        assert!(received.try_recv().is_err());
        assert!(task.is_none());
    }

    const WANT: WinRect = WinRect::new(0.0, 25.0, 720.0, 875.0);
    const NO_VALUE: i32 = -25212;
    #[test]
    fn every_placement_answers_once_whatever_fails_where() {
        // Each error at each call of the healthy path (eight calls) and of the
        // longest (twelve): exactly one answer for the session, in bounded calls.
        for frozen in [false, true] {
            for at in 0..13 {
                for error in [
                    CannotComplete,
                    InvalidElement,
                    Other(FAILURE),
                    Other(NO_VALUE),
                ] {
                    let mut ax = ChannelAx::with_window(
                        4242,
                        "Text Editor",
                        10,
                        WinRect::new(1600.0, 100.0, 800.0, 600.0),
                    );
                    ax.frozen = frozen;
                    ax.fail_at = Some((at, error));
                    let (tx, rx) = async_channel::unbounded();
                    let mut eui = EuiRetryState::default();
                    let restore = place_and_answer(
                        &mut ax,
                        &mut eui,
                        SessionId(7),
                        windows::MacTarget {
                            app: ChannelAx::APP,
                            window: 10,
                            pid: 4242,
                        },
                        WANT,
                        &tx,
                    );
                    assert_eq!(restore, None);
                    let case = format!("frozen={frozen} at={at} {error:?}");
                    let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
                    assert_eq!(answers.len(), 1, "{case}");
                    let NativeEvent::Placed { session, outcome } = answers[0] else {
                        panic!("{case}: {:?}", answers[0]);
                    };
                    assert_eq!(session, SessionId(7), "{case}");
                    let calls = ax.calls();
                    assert!(
                        calls.len() <= 12 && ax.writes().len() <= 8,
                        "{case}: {calls:?}"
                    );
                    let reached = at < calls.len();
                    match error {
                        CannotComplete if reached => {
                            assert_eq!(
                                outcome,
                                PlaceOutcome::Failed {
                                    reason: PlaceFailure::NotAnswering,
                                    landed: None
                                },
                                "{case}"
                            );
                            assert_eq!(calls.len(), at + 1, "{case}");
                        }
                        InvalidElement if reached => {
                            assert_eq!(
                                outcome,
                                PlaceOutcome::Failed {
                                    reason: PlaceFailure::TargetGone,
                                    landed: None
                                },
                                "{case}"
                            );
                            assert_eq!(calls.len(), at + 1, "{case}");
                        }
                        _ => {}
                    }
                    match outcome {
                        PlaceOutcome::Placed { landed } => {
                            assert_eq!(
                                ax.last_frame_ok.get(),
                                Some(true),
                                "{case}: placed from a read frame only"
                            );
                            assert!(windows::origin_matches(landed, WANT), "{case}");
                        }
                        PlaceOutcome::Refused(_) => assert!(ax.writes().is_empty(), "{case}"),
                        PlaceOutcome::Failed { .. } => {}
                    }
                }
            }
        }
    }

    #[test]
    fn a_hung_placement_answers_once_and_returns_the_owned_restore_to_schedule() {
        let mut ax = ChannelAx::with_window(APP.pid, "Editor", 10, WANT);
        ax.incarnation = Some(APP);
        ax.flags
            .insert((ChannelAx::APP, windows::ENHANCED_UI), Ok(Some(true)));
        ax.fail_at = Some((3, CannotComplete));
        let target = windows::MacTarget {
            app: ChannelAx::APP,
            window: 10,
            pid: APP.pid,
        };
        let mut state = EuiRetryState::default();
        let (tx, rx) = async_channel::unbounded();
        let debt = place_and_answer(&mut ax, &mut state, SessionId(7), target, WANT, &tx)
            .expect("return retry to the scheduler");
        assert_eq!(debt.incarnation, APP);
        assert!(state.ledger.owns(APP, debt.generation));
        assert!(matches!(
            rx.try_recv(),
            Ok(NativeEvent::Placed {
                session: SessionId(7),
                outcome: PlaceOutcome::Failed {
                    reason: PlaceFailure::NotAnswering,
                    landed: None
                }
            })
        ));
        assert!(rx.try_recv().is_err());
    }

    const APP: AppIncarnation = AppIncarnation {
        pid: 501,
        started_at_us: 1234,
    };

    struct TrackedHandle(Rc<Cell<usize>>);

    impl TrackedHandle {
        fn new(live: &Rc<Cell<usize>>) -> Self {
            live.set(live.get() + 1);
            Self(live.clone())
        }
    }

    impl Clone for TrackedHandle {
        fn clone(&self) -> Self {
            Self::new(&self.0)
        }
    }

    impl Drop for TrackedHandle {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    fn defer(
        state: &mut EuiRetryState<TrackedHandle>,
        live: &Rc<Cell<usize>>,
    ) -> DeferredEuiRestore {
        DeferredEuiRestore {
            incarnation: APP,
            generation: state.defer(APP, TrackedHandle::new(live)),
        }
    }

    fn assert_stale(state: &mut EuiRetryState<TrackedHandle>, debt: DeferredEuiRestore) {
        let mut lines = Vec::<String>::new();
        assert!(!state.complete(
            debt,
            2,
            ProbeResult::Responsive,
            |_| panic!("stale completion rechecked identity"),
            |_| panic!("stale completion wrote"),
            &mut lines
        ));
        assert!(lines.is_empty());
    }

    #[test]
    fn orderly_quit_restores_only_the_current_generation_of_a_recovered_app() {
        let mut state = EuiRetryState::default();
        state.defer(APP, 1);
        assert!(state.claim(APP));
        state.defer(APP, 2);
        let mut writes = Vec::new();
        let mut lines = Vec::<String>::new();
        state.restore_on_quit(
            Instant::now,
            |app| {
                assert_eq!(app, APP);
                IncarnationCheck::Same
            },
            |&handle, timeout| {
                assert_eq!(handle, 2);
                assert!(!timeout.is_zero());
                Some(false)
            },
            |&handle| {
                writes.push(handle);
                AxOutcome::Ok
            },
            &mut lines,
        );
        assert_eq!(writes, [2]);
        assert!(lines.is_empty());
    }

    #[test]
    fn orderly_quit_rechecks_the_process_after_probing_and_reports_unresolved_restores() {
        use IncarnationCheck::*;
        for (before, flag, after, unresolved) in [
            (Different, None, Different, false),
            (Unavailable, None, Same, true),
            (Same, None, Same, true),
            (Same, Some(true), Same, false),
            (Same, Some(false), Different, false),
            (Same, Some(false), Unavailable, true),
        ] {
            let mut state = EuiRetryState::default();
            state.defer(APP, 7);
            let mut checks = [before, after].into_iter();
            let mut reads = 0;
            let mut lines = Vec::<String>::new();
            state.restore_on_quit(
                Instant::now,
                |_| checks.next().unwrap(),
                |_, _| {
                    reads += 1;
                    flag
                },
                |_| panic!("unsafe or redundant write"),
                &mut lines,
            );
            assert_eq!(reads, usize::from(before == Same));
            assert_eq!(lines.len(), usize::from(unresolved));
            if unresolved {
                assert_eq!(lines, ["[orthant] eui: unresolved at quit pid=501 gen=1"]);
            }
        }
    }

    #[test]
    fn orderly_quit_bounds_total_time_across_targets_and_reports_a_failed_write() {
        let mut state = EuiRetryState::default();
        for pid in 501..505 {
            state.defer(AppIncarnation { pid, ..APP }, pid);
        }
        let now = Cell::new(Instant::now());
        let mut reads = 0;
        let mut writes = 0;
        let mut lines = Vec::<String>::new();
        state.restore_on_quit(
            || now.get(),
            |_| IncarnationCheck::Same,
            |_, timeout| {
                reads += 1;
                assert!(timeout * 3 <= Duration::from_secs(1));
                Some(false)
            },
            |_| {
                writes += 1;
                now.set(now.get() + Duration::from_secs(1));
                AxOutcome::Unavailable
            },
            &mut lines,
        );
        assert_eq!((reads, writes), (1, 1));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("[orthant] eui: unresolved at quit pid="));
        assert_eq!(lines[1], "[orthant] eui: quit deadline remaining=3");
    }

    #[test]
    fn orderly_quit_stops_if_the_deadline_passes_during_the_identity_recheck() {
        let mut state = EuiRetryState::default();
        state.defer(APP, 1);
        let now = Cell::new(Instant::now());
        let mut checks = 0;
        let mut writes = 0;
        let mut lines = Vec::<String>::new();
        state.restore_on_quit(
            || now.get(),
            |_| {
                checks += 1;
                if checks == 2 {
                    now.set(now.get() + Duration::from_secs(1));
                }
                IncarnationCheck::Same
            },
            |_, _| Some(false),
            |_| {
                writes += 1;
                AxOutcome::Ok
            },
            &mut lines,
        );
        assert_eq!(writes, 0);
        assert_eq!(lines, ["[orthant] eui: unresolved at quit pid=501 gen=1"]);
    }

    #[test]
    fn orderly_quit_without_debt_never_messages_ax() {
        let mut lines = Vec::<String>::new();
        EuiRetryState::<u32>::default().restore_on_quit(
            Instant::now,
            |_| panic!("no process lookup"),
            |_, _| panic!("no probe"),
            |_| panic!("no write"),
            &mut lines,
        );
        assert!(lines.is_empty());
    }

    #[test]
    fn eui_retry_state_retains_handle_on_defer_and_drops_on_settle() {
        let live = Rc::default();
        let mut state = EuiRetryState::default();
        let debt = defer(&mut state, &live);
        assert_eq!(live.get(), 1);
        let mut writes = 0;
        let mut lines = Vec::<String>::new();
        assert!(!state.complete(
            debt,
            0,
            ProbeResult::Responsive,
            |app| {
                assert_eq!(app, APP);
                IncarnationCheck::Same
            },
            |handle| {
                assert!(Rc::ptr_eq(&handle.0, &live));
                writes += 1;
                AxOutcome::Ok
            },
            &mut lines
        ));
        assert_eq!(writes, 1);
        assert_eq!(live.get(), 0);
        assert!(!state.claim(APP));
        assert_eq!(lines, ["[orthant] eui: retry pid=501 gen=1 attempt=1"]);
    }

    #[test]
    fn eui_retry_state_drops_handle_on_claim_followed_by_inline_restore_and_discards_stale_completion()
     {
        let live = Rc::default();
        let mut state = EuiRetryState::default();
        let debt = defer(&mut state, &live);
        assert!(state.claim(APP));
        assert_eq!(live.get(), 0);
        assert_stale(&mut state, debt);
        assert!(!state.claim(APP));
    }

    #[test]
    fn eui_retry_state_replaces_handle_on_claim_and_re_defer_without_leaking_first() {
        let (first, second) = (Rc::default(), Rc::default());
        let mut state = EuiRetryState::default();
        let a = defer(&mut state, &first);
        assert!(state.claim(APP));
        assert_eq!(first.get(), 0);
        let b = defer(&mut state, &second);
        assert_ne!(a.generation, b.generation);
        assert_eq!(second.get(), 1);
        assert!(state.claim(APP));
        assert_eq!(second.get(), 0);
    }

    #[test]
    fn eui_retry_state_stale_completion_never_drops_newer_generations_handle() {
        let live = Rc::default();
        let mut state = EuiRetryState::default();
        let old = defer(&mut state, &live);
        assert!(state.claim(APP));
        let current = defer(&mut state, &live);
        assert_stale(&mut state, old);
        assert_eq!(live.get(), 1);
        assert!(state.ledger.owns(APP, current.generation));
        assert!(state.claim(APP));
        assert_eq!(live.get(), 0);
    }

    #[test]
    fn eui_retry_state_exhaustion_drops_handle_and_logs_exhausted_only_for_owning_generation() {
        let live = Rc::default();
        let mut state = EuiRetryState::default();
        let stale = defer(&mut state, &live);
        assert!(state.claim(APP));
        let current = defer(&mut state, &live);
        let mut lines = Vec::<String>::new();
        let mut fail = |state: &mut EuiRetryState<TrackedHandle>, debt, attempt| {
            state.complete(
                debt,
                attempt,
                ProbeResult::Retry,
                |_| panic!("probe failed"),
                |_| panic!("no restore until responsive"),
                &mut lines,
            )
        };
        assert!(!fail(&mut state, stale, 2));
        assert_eq!(live.get(), 1);
        assert!(fail(&mut state, current, 0));
        assert!(fail(&mut state, current, 1));
        assert_eq!(live.get(), 1);
        assert!(!fail(&mut state, current, 2));
        assert_eq!(live.get(), 0);
        assert!(!state.claim(APP));
        assert_eq!(
            lines,
            [
                "[orthant] eui: retry pid=501 gen=2 attempt=1",
                "[orthant] eui: retry pid=501 gen=2 attempt=2",
                "[orthant] eui: retry pid=501 gen=2 attempt=3",
                "[orthant] eui: exhausted pid=501 gen=2",
            ]
        );
    }

    #[test]
    fn deferred_eui_write_verifies_the_retained_app_before_settling() {
        use orthant_core::mac::ax::fake::Call;
        let mut ax = ChannelAx::with_window(APP.pid, "Editor", 10, WANT);
        ax.flags
            .insert((ChannelAx::APP, windows::ENHANCED_UI), Ok(Some(false)));
        ax.flag_write_error = Some(Other(-25208));
        let mut state = EuiRetryState::default();
        let debt = DeferredEuiRestore {
            incarnation: APP,
            generation: state.defer(APP, ChannelAx::APP),
        };
        let mut lines = Vec::<String>::new();
        // The first write misses and the second read times out. Even a
        // responsive probe cannot vouch for either write.
        for (attempt, failure) in [Some((0, Other(-25208))), Some((3, CannotComplete)), None]
            .into_iter()
            .enumerate()
        {
            ax.fail_at = failure;
            ax.frontmost = match attempt {
                0 => Some((902, "Other app".into())),
                1 => None,
                _ => Some((903, "Another app".into())),
            };
            let retry = state.complete(
                debt,
                attempt,
                ProbeResult::Responsive,
                |_| IncarnationCheck::Same,
                |el| ax.set_flag(el, windows::ENHANCED_UI, true),
                &mut lines,
            );
            assert_eq!(retry, attempt < 2);
            assert_eq!(state.ledger.owns(APP, debt.generation), retry);
            assert_eq!(state.handles.contains_key(&APP), retry);
            assert_eq!(
                ax.calls()[attempt * 2..],
                [
                    Call::SetFlag(ChannelAx::APP, windows::ENHANCED_UI.into(), true),
                    Call::Flag(ChannelAx::APP, windows::ENHANCED_UI.into())
                ]
            );
            if retry {
                assert!(ax.lines.is_empty());
            }
        }
        assert_eq!(ax.lines, ["[orthant] eui: restored pid=501"]);
        assert_eq!(lines.len(), 3, "three retries without exhaustion");
    }

    #[test]
    fn only_a_confirmed_match_probes_and_a_timeout_retries() {
        use IncarnationCheck::*;
        let never = || panic!("an unidentified app was probed");
        assert_eq!(probe_result(Different, never), ProbeResult::Gone);
        assert_eq!(probe_result(Unavailable, never), ProbeResult::Retry);
        assert_eq!(probe_result(Same, || false), ProbeResult::Retry);
        assert_eq!(probe_result(Same, || true), ProbeResult::Responsive);
    }

    #[test]
    fn retry_rechecks_identity_and_keeps_a_debt_only_for_transient_failures() {
        use IncarnationCheck::*;
        use ProbeResult::*;
        for (probe, main, result, retry) in [
            (Gone, None, None, false),
            (Responsive, Some(Different), None, false),
            (Responsive, Some(Unavailable), None, true),
            (Responsive, Some(Same), Some(AxOutcome::Gone), false),
            (Responsive, Some(Same), Some(AxOutcome::Unavailable), true),
        ] {
            let live = Rc::default();
            let mut state = EuiRetryState::default();
            let debt = defer(&mut state, &live);
            let mut checked = false;
            let mut wrote = false;
            assert_eq!(
                state.complete(
                    debt,
                    0,
                    probe,
                    |_| {
                        checked = true;
                        main.expect("unexpected recheck")
                    },
                    |_| {
                        wrote = true;
                        result.expect("unexpected write")
                    },
                    &mut Vec::<String>::new()
                ),
                retry
            );
            assert_eq!((checked, wrote), (main.is_some(), result.is_some()));
            assert_eq!(live.get(), usize::from(retry));
            assert_eq!(state.claim(APP), retry);
            assert_eq!(live.get(), 0);
        }
    }

    /// An application that hangs on the first size write and recovers for
    /// the next placement, still carrying the EUI setting we wrote.
    struct FakeAx {
        enabled: bool,
        hang: bool,
        writes: Vec<bool>,
        app: Rc<Cell<usize>>,
    }

    impl Ax for FakeAx {
        type El = TrackedHandle;

        fn trusted(&self) -> bool {
            unreachable!()
        }
        fn frontmost(&self) -> Option<(i32, String)> {
            unreachable!()
        }
        fn app(&self, _: i32) -> TrackedHandle {
            unreachable!()
        }
        fn focused_window(&self, _: &TrackedHandle) -> Result<Option<TrackedHandle>, AxError> {
            unreachable!()
        }
        fn windows(&self, _: &TrackedHandle) -> Result<Vec<TrackedHandle>, AxError> {
            unreachable!()
        }
        fn role(&self, _: &TrackedHandle) -> Result<String, AxError> {
            unreachable!()
        }

        fn incarnation(&self, pid: i32) -> Option<AppIncarnation> {
            assert_eq!(pid, APP.pid);
            Some(APP)
        }

        fn flag(&self, el: &TrackedHandle, name: &str) -> Result<Option<bool>, AxError> {
            match name {
                windows::FULL_SCREEN => Ok(Some(false)),
                windows::ENHANCED_UI => {
                    assert!(Rc::ptr_eq(&el.0, &self.app));
                    assert_eq!(self.app.get(), 1, "previous handle dropped before EUI read");
                    Ok(Some(self.enabled))
                }
                _ => panic!("unexpected attribute"),
            }
        }

        fn set_flag_checked(
            &mut self,
            el: &TrackedHandle,
            name: &str,
            value: bool,
        ) -> Option<AxOutcome> {
            assert!(Rc::ptr_eq(&el.0, &self.app));
            assert_eq!(name, windows::ENHANCED_UI);
            self.writes.push(value);
            self.enabled = value;
            Some(AxOutcome::Ok)
        }

        fn beep(&mut self) {
            panic!("no placement refusal")
        }

        fn frame(&self, _: &TrackedHandle) -> Result<WinRect, AxError> {
            Ok(WANT)
        }

        fn set_size(&mut self, _: &TrackedHandle, _: f64, _: f64) -> Result<(), AxError> {
            assert!(!self.enabled);
            if std::mem::take(&mut self.hang) {
                Err(CannotComplete)
            } else {
                Ok(())
            }
        }

        fn set_position(&mut self, _: &TrackedHandle, _: f64, _: f64) -> Result<(), AxError> {
            assert!(!self.enabled);
            Ok(())
        }
    }

    #[test]
    fn apply_frame_through_eui_retry_state_releases_retained_handle_on_inline_restore_and_ignores_stale_retry()
     {
        let live = Rc::default();
        let windows = Rc::default();
        let target = || windows::MacTarget {
            app: TrackedHandle::new(&live),
            window: TrackedHandle::new(&windows),
            pid: APP.pid,
        };
        let mut state = EuiRetryState::default();
        let mut ax = FakeAx {
            enabled: true,
            hang: true,
            writes: vec![],
            app: live.clone(),
        };
        let (outcome, deferred) = windows::apply_frame(&mut ax, &mut state, &target(), WANT);
        assert_eq!(
            outcome,
            PlaceOutcome::Failed {
                reason: PlaceFailure::NotAnswering,
                landed: None
            }
        );
        let stale = deferred.expect("first placement must defer");
        assert_eq!(stale.incarnation, APP);
        assert_eq!(stale.generation, Generation(1));
        assert_eq!(ax.writes, [false]);
        assert_eq!((live.get(), windows.get()), (1, 0));

        assert_eq!(
            windows::apply_frame(&mut ax, &mut state, &target(), WANT),
            (PlaceOutcome::Placed { landed: WANT }, None)
        );
        assert_eq!(ax.writes, [false, true]);
        assert_eq!((live.get(), windows.get()), (0, 0));
        assert_stale(&mut state, stale);
        assert_eq!((live.get(), windows.get()), (0, 0));
        assert!(!state.claim(APP));
    }
}
