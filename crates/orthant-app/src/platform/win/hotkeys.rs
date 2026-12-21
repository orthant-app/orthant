//! Global hotkeys on Windows, as Orthant's runner registers them
//! (`windows/runner/window_channel.cpp`, `windows_overlay_set.cpp`):
//! `RegisterHotKey` with `MOD_NOREPEAT` on one window, `WM_HOTKEY` for every
//! press, and the press stamped from `GetMessageTime` (`PressTick`), not from
//! when the message was handled. The app's window is message-only.

#[cfg(test)]
use orthant_core::chord::hid;
use orthant_core::chord::{KeyChord, windows_virtual_key};
use orthant_core::chord::{WINDOWS_OVERLAY_GRABS, WinGrabSpec};
use orthant_core::log::Sink;
#[cfg(test)]
use orthant_core::mods::Mods;
use orthant_core::platform::{HotkeyId, Hotkeys, NativeEvent, RegisterError};
use std::collections::BTreeSet;
use std::time::Instant;

/// `MOD_NOREPEAT`: a held chord fires once. Orthant's runner adds it to every
/// registration; so does every registration here.
pub const MOD_NOREPEAT: u32 = 0x4000;
/// `ERROR_HOTKEY_ALREADY_REGISTERED`: another registration holds the chord.
pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;

#[cfg(test)]
const WIN_ALT_SHIFT: Mods = Mods {
    ctrl: false,
    alt: true,
    shift: true,
    meta: true,
};

/// The dev grid summon on Windows: Win+Alt+Shift+G.
#[cfg(test)]
pub fn summon_chord() -> KeyChord {
    KeyChord::us(hid::G, WIN_ALT_SHIFT).expect("G is a bindable key")
}

fn grabs() -> &'static [WinGrabSpec] {
    WINDOWS_OVERLAY_GRABS
}

/// A hotkey message's press on `GetTickCount64`'s clock: Orthant's
/// `PressTickAt` (`windows/runner/overlay_rules.cpp`). A message time is the
/// low 32 bits of the same tick count, so the time it waited is taken modulo
/// 2^32: a press just before the low bits wrapped is still a moment ago.
pub fn press_tick_at(now: u64, message_time: u32) -> u64 {
    let queued = (now as u32).wrapping_sub(message_time);
    now.saturating_sub(u64::from(queued))
}

/// The `Instant` of a press `queued_ms` before `now`: what a `NativeEvent`
/// carries, so the press, not the dispatch, starts every timing.
pub fn pressed_at(now: Instant, queued_ms: u64) -> Instant {
    now.checked_sub(std::time::Duration::from_millis(queued_ms))
        .unwrap_or(now)
}

/// The event a `WM_HOTKEY` of registration `id` becomes, if it is one of ours.
pub fn native_event_for(id: i32, pressed: Instant) -> Option<NativeEvent> {
    let shortcut = HotkeyId(u32::try_from(id).ok()?);
    if shortcut.is_shortcut() {
        return Some(NativeEvent::Hotkey {
            id: shortcut,
            pressed,
        });
    }
    grabs()
        .iter()
        .find(|g| g.id == id)
        .map(|g| NativeEvent::OverlayKey {
            key: g.key,
            pressed,
        })
}

/// A refusal's Win32 error as the trait's error.
fn register_error(code: u32) -> RegisterError {
    if code == ERROR_HOTKEY_ALREADY_REGISTERED {
        RegisterError::Taken
    } else {
        RegisterError::Os(i64::from(code))
    }
}

/// What `RegisterHotKey` and `UnregisterHotKey` do, so the grab logic is
/// tested with no window: `Win32Registrar` in the app, a fake in tests.
pub trait Registrar {
    /// `flags` already holds `MOD_NOREPEAT`. Err is the Win32 error code.
    fn register(&mut self, id: i32, flags: u32, vk: u32) -> Result<(), u32>;
    fn unregister(&mut self, id: i32);
}

/// The app's shortcuts and session grabs over a [`Registrar`].
pub struct WinHotkeys<R: Registrar, S: Sink> {
    reg: R,
    sink: S,
    shortcuts: BTreeSet<i32>,
    grabbed: Vec<i32>,
}

impl<R: Registrar, S: Sink> WinHotkeys<R, S> {
    pub fn new(reg: R, sink: S) -> Self {
        WinHotkeys {
            reg,
            sink,
            shortcuts: BTreeSet::new(),
            grabbed: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn registrar(&self) -> &R {
        &self.reg
    }

    #[cfg(test)]
    pub fn sink(&self) -> &S {
        &self.sink
    }
}

impl<R: Registrar, S: Sink> Hotkeys for WinHotkeys<R, S> {
    fn register(&mut self, id: HotkeyId, chord: &KeyChord) -> Result<(), RegisterError> {
        if !id.is_shortcut() {
            return Err(RegisterError::Unregistrable);
        }
        // The key's meaning under the layout it was recorded on (a recorded
        // chord reaches here unchanged), as Orthant's runner registers it.
        let vk = windows_virtual_key(chord.windows_key()).ok_or(RegisterError::Unregistrable)?;
        // Registering a live id replaces its chord.
        self.unregister(id);
        self.reg
            .register(
                id.0 as i32,
                chord.mods.windows_flags() | MOD_NOREPEAT,
                u32::from(vk),
            )
            .map_err(register_error)?;
        self.shortcuts.insert(id.0 as i32);
        Ok(())
    }

    fn unregister(&mut self, id: HotkeyId) {
        if self.shortcuts.remove(&(id.0 as i32)) {
            self.reg.unregister(id.0 as i32);
        }
    }

    fn unregister_all_shortcuts(&mut self) {
        for id in std::mem::take(&mut self.shortcuts) {
            self.reg.unregister(id);
        }
    }

    fn grab_overlay_keys(&mut self) -> bool {
        // GrabKeys (windows_overlay_set.cpp:1119): in kGrabs order, and a
        // required grab refused stops there, its caller releasing whatever
        // was taken. The others cost only their own key.
        let table = grabs();
        let mut refused: Vec<String> = Vec::new();
        let mut orthants = String::new();
        let mut ok = true;
        for g in table {
            match self.reg.register(g.id, g.mods | MOD_NOREPEAT, g.vk) {
                Ok(()) => self.grabbed.push(g.id),
                Err(code) => {
                    refused.push(format!("{}:{code}", g.name));
                    orthants.push_str(&format!(" {} ({code})", g.orthant_name));
                    if g.required {
                        ok = false;
                        break;
                    }
                }
            }
        }
        let list = if refused.is_empty() {
            "none".to_string()
        } else {
            refused.join(",")
        };
        self.sink.line(
            "overlay keys:",
            &[("taken", self.grabbed.len().to_string()), ("refused", list)],
        );
        // Match GrabKeys' refusal log for required and optional grabs.
        if !refused.is_empty() {
            let aborted = if ok { "" } else { "; summon aborted" };
            self.sink
                .line(&format!("overlay keys refused:{orthants}{aborted}"), &[]);
        }
        ok
    }

    fn release_overlay_keys(&mut self) {
        let released = self.grabbed.len();
        for id in self.grabbed.drain(..) {
            self.reg.unregister(id);
        }
        self.sink
            .line("overlay keys:", &[("released", released.to_string())]);
    }
}

#[cfg(target_os = "windows")]
pub use win32::{HotkeyHost, Win32Registrar};

#[cfg(target_os = "windows")]
mod win32 {
    use super::super::event_window::EventWindow;
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetMessageTime, HWND_MESSAGE, RegisterClassW,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_HOTKEY, WNDCLASSW,
    };
    use windows::core::w;

    type Events = async_channel::Sender<NativeEvent>;

    /// The message-only window every chord is registered on. Its window
    /// procedure turns each `WM_HOTKEY` into a `NativeEvent` stamped with the
    /// press, and decides nothing.
    pub struct HotkeyHost {
        window: EventWindow,
    }

    /// # Safety
    /// Called by Windows with live message parameters for the owning thread.
    unsafe extern "system" fn host_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_HOTKEY {
            // The press, not the dispatch (PressTick): this is the message
            // GetMessage just returned, so GetMessageTime is its time.
            // SAFETY: plain queries on this thread.
            let (message_time, now_tick) = unsafe { (GetMessageTime() as u32, GetTickCount64()) };
            let now = Instant::now();
            let press = press_tick_at(now_tick, message_time);
            let pressed = pressed_at(now, now_tick - press);
            if let Ok(id) = i32::try_from(wparam.0)
                && let Some(event) = native_event_for(id, pressed)
            {
                EventWindow::send(hwnd, event);
            }
            return LRESULT(0);
        }
        // SAFETY: the message this window was sent.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    impl HotkeyHost {
        pub fn new(events: Events) -> Result<Self, String> {
            let class = w!("OrthantHotkeys");
            // SAFETY: a class and a message-only window of the app's own; the
            // returned HWND is owned by EventWindow for this thread.
            unsafe {
                let hinstance =
                    GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(host_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                // 0 when already registered (a second host), which is fine.
                RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!(""),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinstance.into()),
                    None,
                )
                .map_err(|e| format!("CreateWindowExW: {e}"))?;
                Ok(HotkeyHost {
                    window: EventWindow::new(hwnd, events, 0),
                })
            }
        }

        pub fn registrar(&self) -> Win32Registrar {
            Win32Registrar {
                hwnd: self.window.handle(),
            }
        }
    }

    /// `RegisterHotKey` on the host window.
    pub struct Win32Registrar {
        hwnd: HWND,
    }

    /// The Win32 error inside an `HRESULT_FROM_WIN32`, as GetLastError said it.
    fn win32_code(error: &windows::core::Error) -> u32 {
        let hr = error.code().0 as u32;
        if hr & 0xFFFF_0000 == 0x8007_0000 {
            hr & 0xFFFF
        } else {
            hr
        }
    }

    impl Registrar for Win32Registrar {
        fn register(&mut self, id: i32, flags: u32, vk: u32) -> Result<(), u32> {
            // SAFETY: the host's live window and plain values.
            unsafe { RegisterHotKey(Some(self.hwnd), id, HOT_KEY_MODIFIERS(flags), vk) }
                .map_err(|e| win32_code(&e))
        }
        fn unregister(&mut self, id: i32) {
            // SAFETY: as above; an id never registered is refused harmlessly.
            let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::controller::ControllerConfig;
    use orthant_core::controller::{Controller, PanelHost, PanelOpen, Summon};
    use orthant_core::geometry::WinRect;
    use orthant_core::platform::{Direction, OverlayKey};
    use orthant_core::platform::{DisplayInfo, Rect};
    use orthant_core::session::{DisplayId, SessionId};
    use orthant_core::target::{CaptureRefusal, Captured, WindowControl};
    use orthant_core::timing::Press;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    /// The system's hotkey table, shared by every registrar on it, as one
    /// desktop's is: a chord held by one registration refuses every other.
    #[derive(Default)]
    struct System {
        /// (flags without MOD_NOREPEAT, vk) -> (owner, id)
        held: BTreeMap<(u32, u32), (&'static str, i32)>,
    }

    struct FakeRegistrar {
        system: Rc<RefCell<System>>,
        owner: &'static str,
        /// Every flags value it was asked to register with.
        flags_seen: Vec<u32>,
    }

    impl FakeRegistrar {
        fn on(system: &Rc<RefCell<System>>, owner: &'static str) -> Self {
            FakeRegistrar {
                system: system.clone(),
                owner,
                flags_seen: Vec::new(),
            }
        }
    }

    impl Registrar for FakeRegistrar {
        fn register(&mut self, id: i32, flags: u32, vk: u32) -> Result<(), u32> {
            self.flags_seen.push(flags);
            let mut sys = self.system.borrow_mut();
            let chord = (flags & !MOD_NOREPEAT, vk);
            if sys.held.contains_key(&chord) {
                return Err(ERROR_HOTKEY_ALREADY_REGISTERED);
            }
            sys.held.insert(chord, (self.owner, id));
            Ok(())
        }
        fn unregister(&mut self, id: i32) {
            let owner = self.owner;
            self.system
                .borrow_mut()
                .held
                .retain(|_, (o, i)| !(*o == owner && *i == id));
        }
    }

    #[derive(Default)]
    struct FakeHost {
        flags: crate::flags::Flags,
        delay_lines: Vec<String>,
        opened_at: Vec<Instant>,
        opened: usize,
        open_now: usize,
        watching: bool,
    }

    impl PanelHost for FakeHost {
        type Panel = u32;
        fn beep(&mut self) {}
        fn displays(&mut self) -> Vec<DisplayInfo> {
            (1..=2)
                .map(|id| {
                    let r = Rect {
                        x: 2560.0 * (id - 1) as f64,
                        y: 0.0,
                        w: 2560.0,
                        h: 1392.0,
                    };
                    DisplayInfo {
                        id: DisplayId(id),
                        frame: r,
                        visible: r,
                        scale: 1.0,
                    }
                })
                .collect()
        }
        fn begin(&mut self, shared: &crate::overlay::SharedSession) {
            crate::overlay::seed_delay(shared, &self.flags, &mut self.delay_lines);
        }
        fn open(&mut self, open: &PanelOpen, _: &mut dyn Sink) -> Result<u32, String> {
            self.opened_at.push(Instant::now());
            self.opened += 1;
            self.open_now += 1;
            Ok(open.display.id.0)
        }
        fn close(&mut self, _: u32) {
            self.open_now -= 1;
        }
        fn watch_clicks(&mut self, watch: Option<u32>) {
            self.watching = watch.is_some();
        }
    }

    /// Captures one window on the first display, as a foreground app's.
    impl WindowControl for FakeHost {
        type Target = u32;
        fn capture(&mut self, displays: &[DisplayInfo]) -> Result<Captured<u32>, CaptureRefusal> {
            Ok(Captured {
                target: 1,
                app_name: "place-target".into(),
                pid: 4242,
                frame: WinRect::new(100.0, 100.0, 800.0, 600.0),
                display: displays[0].id,
            })
        }
        fn place(&mut self, _: SessionId, _: u32, _: WinRect) {}
    }

    fn app_on(system: &Rc<RefCell<System>>) -> WinHotkeys<FakeRegistrar, Vec<String>> {
        WinHotkeys::new(FakeRegistrar::on(system, "app"), Vec::new())
    }

    /// The grab another app would take for `key`.
    fn helper_takes(system: &Rc<RefCell<System>>, key: OverlayKey) {
        let g = grabs()
            .iter()
            .find(|g| g.key == key)
            .expect("a grab for it");
        let mut helper = FakeRegistrar::on(system, "helper");
        helper
            .register(7, g.mods | MOD_NOREPEAT, g.vk)
            .expect("the helper takes it first");
    }

    #[test]
    fn grabs_use_typed_core_table_without_runtime_json() {
        let table: &'static [WinGrabSpec] = grabs();
        assert_eq!(table.len(), 11);
        assert_eq!(
            (table[0].id, table[0].vk, table[0].required),
            (901, 0x1b, true)
        );
        assert_eq!((table[10].id, table[10].mods, table[10].vk), (917, 4, 0x28));
        assert_eq!(table, orthant_core::chord::WINDOWS_OVERLAY_GRABS);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_esc_grab_is_vk_escape() {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
        assert_eq!(grabs()[0].vk, u32::from(VK_ESCAPE.0));
    }

    #[test]
    fn press_ticks_match_orthants_rule() {
        // overlay_rules_test.cpp, PressTicks(), case for case.
        assert_eq!(
            press_tick_at(1_000_050, 1_000_000),
            1_000_000,
            "a press 50 ms ago is 50 ms ago"
        );
        assert_eq!(
            press_tick_at(1_000_000, 1_000_000),
            1_000_000,
            "a press this moment is now"
        );
        let now = 0x1_0000_0010u64;
        assert_eq!(
            press_tick_at(now, 0xFFFF_FFF0),
            0xFFFF_FFF0,
            "a press just before the low 32 bits wrapped"
        );
        let later = 0x1_0000_0000u64 * 3 + 500;
        assert_eq!(
            press_tick_at(later, 400),
            later - 100,
            "a press after several wraps is still 100 ms ago"
        );
        // The Instant a press carries is that far before now.
        let t = Instant::now();
        assert_eq!(t.duration_since(pressed_at(t, 250)).as_millis(), 250);
    }

    #[test]
    fn seed_delay_blocks_before_the_panels_open() {
        use crate::flags::Flags;
        use orthant_core::session::DismissReason;
        use std::time::Duration;
        let system = Rc::new(RefCell::new(System::default()));
        let mut ctl: Controller<_, u32, u32> = Controller::new(app_on(&system));
        let mut host = FakeHost {
            flags: Flags::parse(["--seed-delay-ms=40".into()]).unwrap(),
            ..FakeHost::default()
        };
        let mut lines = Vec::new();
        let t0 = Instant::now();
        assert_eq!(
            ctl.summon_now(&mut host, Press::now(), &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            }
        );
        assert!(t0.elapsed() >= Duration::from_millis(40));
        let first = host.opened_at[0].duration_since(t0);
        assert!(
            first >= Duration::from_millis(40),
            "the first panel opened {first:?} after the summon began"
        );
        assert_eq!(host.delay_lines, ["[orthant] seed: delay id=1 ms=40"]);
        let t1 = Instant::now();
        assert!(ctl.dismiss(&mut host, DismissReason::Esc, &mut lines));
        host.flags = Flags::default();
        assert_eq!(
            ctl.summon_now(&mut host, Press::now(), &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 2
            }
        );
        assert!(
            t1.elapsed() < Duration::from_millis(40),
            "no flag, no delay"
        );
        assert_eq!(host.delay_lines.len(), 1);
    }

    #[test]
    fn taken_chord_refuses() {
        // A helper registers Esc first, as another app holding it would: the
        // summon must abort cleanly, logging the refusal, opening nothing and
        // leaving nothing of the app's grabbed.
        let system = Rc::new(RefCell::new(System::default()));
        helper_takes(&system, OverlayKey::Dismiss);
        let mut ctl: Controller<_, u32, u32> = Controller::new(app_on(&system));
        let mut host = FakeHost::default();
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(
                &mut host,
                Press { ns: 0 },
                &ControllerConfig::default(),
                &mut lines
            ),
            Summon::Refused,
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "[orthant] overlay keys refused"),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("summon: outcome=shown")),
            "{lines:?}"
        );
        assert_eq!(host.opened, 0, "no panel may open");
        assert!(!host.watching);
        let held: Vec<_> = system.borrow().held.values().map(|(o, _)| *o).collect();
        assert_eq!(
            held,
            ["helper"],
            "only the helper's Esc is held: the app left nothing grabbed"
        );
        let grab_lines = ctl.hotkeys().sink();
        assert!(
            grab_lines
                .iter()
                .any(|l| l == "[orthant] overlay keys: taken=0 refused=esc:1409"),
            "{grab_lines:?}"
        );
        // Match the original GrabKeys diagnostic too.
        assert!(
            grab_lines
                .iter()
                .any(|l| l == "[orthant] overlay keys refused: Esc (1409); summon aborted"),
            "{grab_lines:?}"
        );
    }

    #[test]
    fn free_chords_take_every_grab_with_no_repeat() {
        // The companion of taken_chord_refuses: with nothing held, the same
        // summon shows, takes all eleven grabs with MOD_NOREPEAT, and gives
        // them all back when the session ends.
        let system = Rc::new(RefCell::new(System::default()));
        let mut ctl: Controller<_, u32, u32> = Controller::new(app_on(&system));
        let mut host = FakeHost::default();
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(
                &mut host,
                Press { ns: 0 },
                &ControllerConfig::default(),
                &mut lines
            ),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            },
            "{lines:?}"
        );
        assert_eq!(system.borrow().held.len(), 11);
        let flags = &ctl.hotkeys().registrar().flags_seen;
        assert_eq!(flags.len(), 11);
        assert!(flags.iter().all(|f| f & MOD_NOREPEAT != 0), "{flags:?}");
        assert!(ctl.dismiss(
            &mut host,
            orthant_core::session::DismissReason::Esc,
            &mut lines
        ));
        assert!(system.borrow().held.is_empty(), "released with the panels");
        let sink = ctl.hotkeys().sink();
        assert!(
            sink.iter()
                .any(|l| l == "[orthant] overlay keys: taken=11 refused=none"),
            "{sink:?}"
        );
        assert!(
            sink.iter()
                .any(|l| l == "[orthant] overlay keys: released=11"),
            "{sink:?}"
        );
        assert!(
            !sink.iter().any(|l| l.contains("overlay keys refused")),
            "nothing refused: {sink:?}"
        );
    }

    #[test]
    fn return_refused_refuses_but_an_arrow_does_not() {
        // kGrabs: Esc and Enter are required, and a required refusal stops
        // the grab there; the others cost only their own key.
        let system = Rc::new(RefCell::new(System::default()));
        helper_takes(&system, OverlayKey::Commit);
        let mut ctl: Controller<_, u32, u32> = Controller::new(app_on(&system));
        let mut host = FakeHost::default();
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(
                &mut host,
                Press { ns: 0 },
                &ControllerConfig::default(),
                &mut lines
            ),
            Summon::Refused
        );
        assert_eq!(
            system.borrow().held.len(),
            1,
            "Esc, taken first, was given back"
        );

        let system = Rc::new(RefCell::new(System::default()));
        helper_takes(
            &system,
            OverlayKey::Arrow {
                dir: Direction::Left,
                extend: false,
            },
        );
        let mut ctl: Controller<_, u32, u32> = Controller::new(app_on(&system));
        assert!(matches!(
            ctl.summon(
                &mut host,
                Press { ns: 0 },
                &ControllerConfig::default(),
                &mut lines
            ),
            Summon::Shown { .. }
        ));
        assert_eq!(
            system.borrow().held.len(),
            11,
            "ten of the app's and the helper's Left"
        );
        let sink = ctl.hotkeys().sink();
        assert!(
            sink.iter()
                .any(|l| l == "[orthant] overlay keys refused: Left (1409)"),
            "{sink:?}"
        );
    }

    #[test]
    fn unregister_all_shortcuts_leaves_every_overlay_grab_held() {
        let system = Rc::new(RefCell::new(System::default()));
        let mut hk = app_on(&system);
        hk.register(HotkeyId(0), &summon_chord()).unwrap();
        hk.register(HotkeyId(899), &KeyChord::us(hid::P, WIN_ALT_SHIFT).unwrap())
            .unwrap();
        assert!(hk.grab_overlay_keys());
        hk.unregister_all_shortcuts();
        assert_eq!(system.borrow().held.len(), 11);
        for g in grabs() {
            assert_eq!(
                system.borrow().held.get(&(g.mods, g.vk)),
                Some(&("app", g.id))
            );
        }
        hk.release_overlay_keys();
        assert!(system.borrow().held.is_empty());
    }

    #[test]
    fn every_shortcut_id_can_be_registered_and_released_while_grabs_are_live() {
        let system = Rc::new(RefCell::new(System::default()));
        let mut hk = app_on(&system);
        assert!(hk.grab_overlay_keys());
        let overlay = system.borrow().held.clone();
        for id in 0..=899 {
            hk.register(HotkeyId(id), &summon_chord()).unwrap();
            assert_eq!(
                system.borrow().held.get(&(0xD, 0x47)),
                Some(&("app", id as i32))
            );
            hk.unregister_all_shortcuts();
            assert_eq!(system.borrow().held, overlay, "shortcut {id}");
        }
    }

    #[test]
    fn invalid_shortcut_ids_cannot_replace_or_release_a_grab() {
        let system = Rc::new(RefCell::new(System::default()));
        let mut hk = app_on(&system);
        assert!(hk.grab_overlay_keys());
        let overlay = system.borrow().held.clone();
        for id in [900, 901, 903, 917, 918, u32::MAX] {
            assert_eq!(
                hk.register(HotkeyId(id), &summon_chord()),
                Err(RegisterError::Unregistrable)
            );
            hk.unregister(HotkeyId(id));
            assert_eq!(system.borrow().held, overlay, "invalid shortcut {id}");
        }
    }

    #[test]
    fn a_chord_registers_its_virtual_key_with_no_repeat() {
        let system = Rc::new(RefCell::new(System::default()));
        let mut hk = app_on(&system);
        hk.register(HotkeyId::SUMMON, &summon_chord()).unwrap();
        let o = windows_virtual_key(summon_chord().windows_key()).unwrap() as u32;
        let flags = summon_chord().mods.windows_flags();
        assert_eq!(system.borrow().held.get(&(flags, o)), Some(&("app", 1)));
        assert_eq!(hk.registrar().flags_seen, [flags | MOD_NOREPEAT]);
        // Taken by another registration: refused as taken, not as an OS error.
        let mut other = WinHotkeys::new(FakeRegistrar::on(&system, "helper"), Vec::<String>::new());
        assert_eq!(
            other.register(HotkeyId::SUMMON, &summon_chord()),
            Err(RegisterError::Taken)
        );
        hk.unregister(HotkeyId::SUMMON);
        assert!(system.borrow().held.is_empty());
    }

    #[test]
    fn presses_map_to_their_events() {
        let now = Instant::now();
        assert!(matches!(
            native_event_for(1, now),
            Some(NativeEvent::Hotkey {
                id: HotkeyId::SUMMON,
                ..
            })
        ));
        for id in 0..=899 {
            match native_event_for(id, now) {
                Some(NativeEvent::Hotkey {
                    id: actual,
                    pressed,
                }) => {
                    assert_eq!(actual, HotkeyId(id as u32));
                    assert_eq!(pressed, now);
                }
                other => panic!("shortcut {id}: {other:?}"),
            }
        }
        for g in grabs() {
            match native_event_for(g.id, now) {
                Some(NativeEvent::OverlayKey { key, pressed }) => {
                    assert_eq!(key, g.key, "{}", g.name);
                    assert_eq!(pressed, now);
                }
                other => panic!("{}: {other:?}", g.name),
            }
        }
        assert!(
            native_event_for(903, now).is_none(),
            "macOS's keypad id has no Windows twin"
        );
        for id in [i32::MIN, -1, 900, 905, 906, 907, 908, 909, 918, i32::MAX] {
            assert!(native_event_for(id, now).is_none(), "id {id}");
        }
    }

    #[test]
    fn the_summon_chord_is_win_alt_shift_g() {
        let c = summon_chord();
        assert_eq!(
            orthant_core::chord::windows_virtual_key(c.windows_key()),
            Some(0x47)
        );
        // MOD_ALT | MOD_SHIFT | MOD_WIN, no MOD_CONTROL (avoid AltGr).
        assert_eq!(c.mods.windows_flags(), 0x1 | 0x4 | 0x8);
        assert!(!c.mods.ctrl);
    }
}
