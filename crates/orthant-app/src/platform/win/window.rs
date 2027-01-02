//! One Windows settings window, hidden between uses.
use super::{announce, dpi, host::WinOverlay, panel};
use crate::log;
use crate::platform::Rect;
use crate::window::{Native, Setup};
use gpui::{App, TitlebarOptions, Window, WindowOptions};
use orthant_core::identity::PlatformKind;
use orthant_core::win::settings_frame::{self, SavedFrame, Screen};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MonitorFromWindow,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, HICON, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible,
    IsZoomed, KillTimer, LR_DEFAULTCOLOR, MINMAXINFO, PostMessageW, SM_CXICON, SM_CXSMICON,
    SW_HIDE, SW_SHOWMINNOACTIVE, SW_SHOWNA, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_EXITSIZEMOVE, WM_GETMINMAXINFO,
    WM_NCDESTROY, WM_NCHITTEST, WM_SETICON, WM_TIMER, WM_WINDOWPOSCHANGED, WS_MAXIMIZEBOX,
};
use windows::core::{BOOL, HSTRING, Owned, w};

pub(crate) const SETUP: Setup = Setup {
    platform: PlatformKind::Windows,
    options,
    adopt,
};

fn options(cx: &App) -> Option<WindowOptions> {
    let strings = cx.try_global::<WinOverlay>()?.engine.strings();
    Some(WindowOptions {
        show: false,
        focus: false,
        titlebar: Some(TitlebarOptions {
            title: Some(strings.app.into()),
            ..Default::default()
        }),
        is_resizable: true,
        is_minimizable: true,
        ..WindowOptions::default()
    })
}

fn adopt(window: &mut Window, cx: &mut App) -> Option<Rc<dyn Native>> {
    let dir = cx.try_global::<WinOverlay>()?.win_app_dir;
    let hwnd = panel::hwnd_of(window).expect("GPUI window has an HWND");
    Some(install(
        hwnd,
        HSTRING::from(format!(r"Software\Orthant\{dir}")),
        visible,
    ))
}

const ID: usize = 0x4F53_5332;
const FOREGROUND: u32 = WM_APP + 0x317;
const SAVE_TIMER: usize = 0x4F44;

struct WinWindow {
    hwnd: HWND,
    key: HSTRING,
    visible: fn(HWND) -> bool,
    ever_shown: Cell<bool>,
    // Some means placed and enables saving; the DPI is checked on show.
    hidden_dpi: Cell<Option<u32>>,
    _icons: [Option<Owned<HICON>>; 2],
}

thread_local! {
    // Keep the icons and the registry key alive through WM_NCDESTROY.
    // As for the event windows, Windows holds no Rust addresses.
    static SETTINGS: RefCell<Option<Rc<WinWindow>>> = const { RefCell::new(None) };
}

fn visible(hwnd: HWND) -> bool {
    // SAFETY: a query on our live window.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

fn install(hwnd: HWND, key: HSTRING, visible: fn(HWND) -> bool) -> Rc<WinWindow> {
    // GPUI couples the maximize box to resizing. Recompute the frame only
    // at placement, when GPUI can borrow its App to deliver WM_SIZE.
    // SAFETY: our own hidden window on this thread.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_MAXIMIZEBOX.0 as isize));
    }
    let window = Rc::new(WinWindow {
        hwnd,
        key,
        visible,
        ever_shown: Cell::new(false),
        hidden_dpi: Cell::new(None),
        _icons: [set_icon(hwnd, ICON_SMALL), set_icon(hwnd, ICON_BIG)],
    });
    // SAFETY: the live window on this thread, no pointers in the subclass.
    if unsafe { SetWindowSubclass(hwnd, Some(settings_proc), ID, 0) }.as_bool() {
        SETTINGS.with_borrow_mut(|slot| *slot = Some(window.clone()));
    } else {
        log::line("window: subclass failed", &[]);
    }
    window
}

// The ICO's entries are PNGs in ascending size. Windows wants one image.
fn set_icon(hwnd: HWND, kind: u32) -> Option<Owned<HICON>> {
    let metric = if kind == ICON_SMALL {
        SM_CXSMICON
    } else {
        SM_CXICON
    };
    // SAFETY: a system metric at the window's DPI.
    let side = unsafe { GetSystemMetricsForDpi(metric, dpi::window_dpi(hwnd)) };
    let ico = include_bytes!("../../../assets/app_icon.ico");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let entry = ico[6..]
        .as_chunks::<16>()
        .0
        .iter()
        .take(count)
        .find(|entry| entry[0] == 0 || i32::from(entry[0]) >= side)?;
    let size = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
    let offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
    // The file offsets need not be DWORD aligned. Give Windows a fresh buffer.
    let image = ico.get(offset..offset + size)?.to_vec();
    // SAFETY: a complete embedded image. The handle is ours (no LR_SHARED)
    // and outlives its use by the window.
    unsafe {
        let icon = CreateIconFromResourceEx(&image, true, 0x0003_0000, side, side, LR_DEFAULTCOLOR)
            .ok()?;
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(kind as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
        Some(Owned::new(icon))
    }
}

fn read(key: &HSTRING) -> Option<SavedFrame> {
    SavedFrame::parse(&read_text(key)?)
}

fn read_text(key: &HSTRING) -> Option<String> {
    let mut units = [0u16; 96];
    let mut bytes = std::mem::size_of_val(&units) as u32;
    // SAFETY: local UTF-16 buffer, size in bytes including the terminator.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("SettingsWindow"),
            RRF_RT_REG_SZ,
            None,
            Some(units.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS || !bytes.is_multiple_of(2) {
        return None;
    }
    let text = units.get(..bytes as usize / 2)?.strip_suffix(&[0])?;
    String::from_utf16(text).ok()
}

fn write(key: &HSTRING, text: &str) {
    let value = HSTRING::from(text);
    // SAFETY: the byte count includes the terminating null.
    let _ = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            w!("SettingsWindow"),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            ((value.len() + 1) * 2) as u32,
        )
    };
}

fn border(hwnd: HWND, dpi: u32) -> (i32, i32) {
    let mut rect = RECT::default();
    // SAFETY: live window and a local RECT. Settings has no menu.
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, ex, dpi);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
}

fn edges(r: Rect) -> [i32; 4] {
    [
        r.x as i32,
        r.y as i32,
        (r.x + r.w) as i32,
        (r.y + r.h) as i32,
    ]
}

impl WinWindow {
    fn place(&self) -> Result<(), String> {
        self.hidden_dpi.set(None);
        let screens: Vec<_> = dpi::monitors_without_ids()?
            .iter()
            .map(|m| Screen {
                frame: edges(m.info.frame),
                work: edges(m.info.visible),
                dpi: m.dpi,
            })
            .collect();
        if screens.is_empty() {
            return Err("no monitors".into());
        }
        let mut cursor = POINT::default();
        // SAFETY: an out-pointer to a local. Fall back to the primary at (0, 0).
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let p = settings_frame::place(read(&self.key), &screens, (cursor.x, cursor.y), |dpi| {
            border(self.hwnd, dpi)
        });
        let screen = screens[p.screen];
        let [left, top, ..] = screen.work;
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: the receiver owns the live window and GPUI's App is free.
        let set = |x, y, height, flags| {
            unsafe { SetWindowPos(self.hwnd, None, x, y, p.width, height, flags) }
                .map_err(|e| e.to_string())
        };
        // Land on the target screen even from a very wide default frame.
        // Let GPUI take the DPI suggestion before the final size.
        set(left, top, p.height, flags)?;
        if dpi::needs_nudge(dpi::window_dpi(self.hwnd), screen.dpi) {
            set(p.left, p.top, p.height - 1, flags)?;
        }
        set(p.left, p.top, p.height, flags | SWP_FRAMECHANGED)?;
        let actual = dpi::window_dpi(self.hwnd);
        if actual != screen.dpi {
            return Err(format!("expected {} DPI, got {actual}", screen.dpi));
        }
        self.hidden_dpi.set(Some(actual));
        Ok(())
    }

    fn normal(&self) -> bool {
        // SAFETY: queries on this window, on its thread.
        self.hidden_dpi.get().is_some()
            && (self.visible)(self.hwnd)
            && !minimized(self.hwnd)
            && !unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    fn save(&self) {
        let hwnd = self.hwnd;
        // SAFETY: this timer belongs to this window alone.
        let _ = unsafe { KillTimer(Some(hwnd), SAVE_TIMER) };
        if !self.normal() {
            return;
        }
        let mut frame = RECT::default();
        let mut client = RECT::default();
        let dpi = i64::from(dpi::window_dpi(hwnd));
        // SAFETY: local rectangles on the window's own thread.
        if dpi == 0
            || unsafe {
                GetWindowRect(hwnd, &mut frame).is_err()
                    || GetClientRect(hwnd, &mut client).is_err()
            }
        {
            return;
        }
        let saved = SavedFrame {
            left: frame.left,
            top: frame.top,
            right: frame.right,
            bottom: frame.bottom,
            height_dip: ((i64::from(client.bottom - client.top) * 96 + dpi / 2) / dpi) as i32,
        };
        write(&self.key, &saved.text());
    }
}

/// # Safety
/// Called by comctl32 with the parameters of a live subclass chain.
unsafe extern "system" fn settings_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO if l.0 != 0 => {
            let dpi = dpi::window_dpi(hwnd);
            // SAFETY: a query on the window Windows is sizing.
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            if dpi != 0
                && let Some((info, _)) = dpi::monitor_info(monitor)
            {
                let work = info.monitorInfo.rcWork;
                let (x, y) = settings_frame::limits(dpi, work.bottom - work.top, border(hwnd, dpi));
                // SAFETY: WM_GETMINMAXINFO lends us the MINMAXINFO for this call.
                let limits = unsafe { &mut *(l.0 as *mut MINMAXINFO) };
                limits.ptMinTrackSize = POINT { x, y };
                limits.ptMaxTrackSize.x = x;
                return LRESULT(0);
            }
        }
        WM_NCHITTEST => {
            // SAFETY: original parameters passed down the chain once.
            let hit = unsafe { DefSubclassProc(hwnd, msg, w, l) };
            return LRESULT(settings_frame::hit(hit.0 as i32) as isize);
        }
        WM_WINDOWPOSCHANGED | WM_EXITSIZEMOVE | WM_TIMER
            if msg != WM_TIMER || w.0 == SAVE_TIMER =>
        {
            // Release the borrow before calling Windows. It can re-enter.
            let window = SETTINGS
                .try_with(|slot| slot.borrow().clone())
                .ok()
                .flatten();
            if let Some(window) = window.filter(|window| window.hwnd == hwnd) {
                if msg == WM_WINDOWPOSCHANGED {
                    if window.normal() {
                        // SAFETY: reset our own timer on each move or resize.
                        unsafe { SetTimer(Some(hwnd), SAVE_TIMER, 1000, None) };
                    }
                } else {
                    window.save();
                }
            }
            if msg == WM_TIMER {
                return LRESULT(0);
            }
            // Pass on position changes for WM_MOVE and WM_SIZE, and the
            // end of a move so GPUI can stop its own timer.
        }
        FOREGROUND => {
            if visible(hwnd) {
                // SAFETY: the window is still up. Never synthesize Alt.
                let _ = unsafe { SetForegroundWindow(hwnd) };
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            // SAFETY: remove only our subclass, then finish destruction
            // before releasing the handles Windows borrowed.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(settings_proc), ID) };
            let result = unsafe { DefSubclassProc(hwnd, msg, w, l) };
            let _ = SETTINGS.try_with(|slot| slot.take());
            return result;
        }
        _ => {}
    }
    // SAFETY: forward the original message unchanged.
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn cloak(hwnd: HWND, on: bool) -> windows::core::Result<()> {
    let value = BOOL::from(on);
    // SAFETY: a live HWND, a local BOOL and its byte count.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const value).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
    }
}

fn post_foreground(hwnd: HWND) {
    // SAFETY: our window, no pointers. GPUI has installed the AccessKit
    // adapter by the time the message loop delivers this.
    let _ = unsafe { PostMessageW(Some(hwnd), FOREGROUND, WPARAM(0), LPARAM(0)) };
}

fn uncloak(hwnd: HWND) {
    if let Err(error) = cloak(hwnd, false) {
        log::line("window: uncloak failed", &[("error", error.to_string())]);
    }
}

fn minimized(hwnd: HWND) -> bool {
    // SAFETY: a query on our live window.
    unsafe { IsIconic(hwnd) }.as_bool()
}

fn restore(hwnd: HWND) {
    // SAFETY: restore our window without activating it.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
}

impl WinWindow {
    /// Place a new window or one whose screen or scale changed. Otherwise keep its frame.
    fn needs_place(&self) -> bool {
        // SAFETY: query the live window, which may have lost its screen.
        let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONULL) };
        monitor.is_invalid() || self.hidden_dpi.get() != Some(dpi::monitor_dpi(monitor))
    }

    /// Windows puts off a change of scale for a window it doesn't draw. If we
    /// restore it under the cloak or size it while hidden, Windows can take
    /// the new size for one at the old scale. The next change gets the height
    /// wrong or minimizes the window again. As an icon it catches up first.
    fn catch_up(&self) {
        if !self.needs_place() {
            return;
        }
        // Unplaced from here on, even if Windows moves it to another screen.
        self.hidden_dpi.set(None);
        // The first turns a normal window into an icon. Only an icon shown again
        // gets its normal frame scaled. GPUI hears of one SIZE_MINIMIZED at most.
        for _ in 0..2 {
            // SAFETY: our own window, neither activated nor left on show.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWMINNOACTIVE);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn show(&self, can_show: bool) {
        let hwnd = self.hwnd;
        let place = self.needs_place();
        let iconic = minimized(hwnd);
        if iconic {
            // A second SIZE_MINIMIZED would lose GPUI's parked request_frame.
            if !can_show {
                return;
            }
            restore(hwnd);
            if minimized(hwnd) {
                return;
            }
        }
        if place && let Err(error) = self.place() {
            log::line("window: place failed", &[("error", error)]);
        }
        if can_show {
            if !iconic {
                // SAFETY: preserve our window's arranged size without activating it.
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNA) };
            }
            self.ever_shown.set(true);
            post_foreground(hwnd);
        }
    }
}

impl Native for WinWindow {
    fn show_concealed(&self) {
        // A never-shown window can send SIZE_MINIMIZED twice and lose GPUI's frame.
        if self.ever_shown.get() {
            self.catch_up();
        }
        self.show(cloak(self.hwnd, true).is_ok());
    }

    fn reveal(&self) {
        if !visible(self.hwnd) {
            // When DWM refused to cloak, the window stayed hidden until now.
            self.show(true);
        }
        uncloak(self.hwnd);
    }

    fn bring_forward(&self) {
        if minimized(self.hwnd) && visible(self.hwnd) {
            restore(self.hwnd);
        }
        post_foreground(self.hwnd);
    }

    fn hide(&self) {
        self.save();
        if minimized(self.hwnd) {
            self.hidden_dpi.set(None);
        } else if self.hidden_dpi.get().is_some() {
            self.hidden_dpi.set(Some(dpi::window_dpi(self.hwnd)));
        }
        // SAFETY: hide first, including when closed before reveal.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        uncloak(self.hwnd);
    }

    fn say(&self, text: &str) -> Result<(), String> {
        announce::post(self.hwnd, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::RegDeleteKeyW;
    use windows::Win32::UI::Shell::GetWindowSubclass;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowPlacement, MSG,
        PM_REMOVE, PeekMessageW, RegisterClassW, SIZE_MINIMIZED, SWP_HIDEWINDOW, SWP_NOSIZE,
        SWP_SHOWWINDOW, SetWindowPlacement, WINDOWPLACEMENT, WINDOWPOS, WM_GETICON, WM_SIZE,
        WM_WINDOWPOSCHANGING, WNDCLASSW, WS_MAXIMIZE, WS_MINIMIZE, WS_MINIMIZEBOX,
        WS_OVERLAPPEDWINDOW,
    };

    thread_local! {
        static FIRST_MOVE: Cell<Option<WINDOWPOS>> = const { Cell::new(None) };
        static SHOWN: RefCell<Option<Vec<&'static str>>> = const { RefCell::new(None) };
    }

    // Records how the window is shown and hidden. Only an icon gets through,
    // which is nowhere on the screen.
    fn note_show(hwnd: HWND, position: &mut WINDOWPOS) {
        SHOWN.with_borrow_mut(|shown| {
            let Some(shown) = shown else { return };
            if position.flags.contains(SWP_HIDEWINDOW) {
                shown.push("hidden");
            }
            if position.flags.contains(SWP_SHOWWINDOW) {
                let icon = minimized(hwnd);
                if !icon {
                    position.flags &= !SWP_SHOWWINDOW;
                }
                shown.push(match (icon, cloaked(hwnd)) {
                    (true, false) => "icon",
                    (true, true) => "cloaked icon",
                    (false, false) => "window",
                    (false, true) => "cloaked window",
                });
            }
        });
    }

    fn cloaked(hwnd: HWND) -> bool {
        let mut value = 0u32;
        // SAFETY: a live HWND, a local DWORD and its byte count.
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut value).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
        .unwrap();
        value != 0
    }

    unsafe extern "system" fn plain(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_WINDOWPOSCHANGING && l.0 != 0 && FIRST_MOVE.get().is_none() {
            // SAFETY: Windows lends us the proposed position for this call.
            FIRST_MOVE.set(Some(unsafe { *(l.0 as *const WINDOWPOS) }));
        }
        if msg == WM_WINDOWPOSCHANGING && l.0 != 0 {
            // SAFETY: as above, and Windows reads our changes to it.
            note_show(hwnd, unsafe { &mut *(l.0 as *mut WINDOWPOS) });
        }
        if msg == WM_SIZE && w.0 as u32 == SIZE_MINIMIZED {
            SHOWN.with_borrow_mut(|shown| {
                if let Some(shown) = shown {
                    shown.push("minimized");
                }
            });
        }
        // SAFETY: forward the message Windows sent to our test window.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    struct Hidden {
        hwnd: HWND,
        key: HSTRING,
    }

    impl Hidden {
        fn new(style: WINDOW_STYLE) -> Self {
            Self::sized(style, 400, 300)
        }

        fn sized(style: WINDOW_STYLE, width: i32, height: i32) -> Self {
            let class = w!("OrthantSettingsTest");
            // SAFETY: a plain window on this test's thread, never shown.
            let hwnd = unsafe {
                let instance = GetModuleHandleW(None).unwrap().into();
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(plain),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!(""),
                    WS_OVERLAPPEDWINDOW | style,
                    40,
                    50,
                    width,
                    height,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .unwrap()
            };
            let key = HSTRING::from(format!(
                r"Software\OrthantFrameTest-{}-{:x}",
                std::process::id(),
                hwnd.0 as usize
            ));
            let test = Self { hwnd, key };
            assert!(!visible(hwnd));
            test
        }

        fn install(&self) -> Rc<WinWindow> {
            install(self.hwnd, self.key.clone(), visible)
        }

        fn seed(&self) {
            write(&self.key, SAVED);
            assert_eq!(read_text(&self.key).as_deref(), Some(SAVED));
        }

        fn move_to(&self, x: i32) {
            // SAFETY: no activation, showing or sizing.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    50,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            }
            .unwrap();
        }

        fn end_move(&self) {
            // SAFETY: synchronous, no pointers.
            unsafe { SendMessageW(self.hwnd, WM_EXITSIZEMOVE, None, None) };
        }

        fn take(&self, message: u32) -> Option<MSG> {
            let mut msg = MSG::default();
            // SAFETY: retrieve just this message for our window into a local.
            unsafe { PeekMessageW(&mut msg, Some(self.hwnd), message, message, PM_REMOVE) }
                .as_bool()
                .then_some(msg)
        }
    }

    impl Drop for Hidden {
        fn drop(&mut self) {
            // SAFETY: destroy this test's window and delete only its private key, even on panic.
            let result = unsafe {
                let _ = DestroyWindow(self.hwnd);
                RegDeleteKeyW(HKEY_CURRENT_USER, &self.key)
            };
            if !std::thread::panicking() {
                assert!(matches!(result, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND));
            }
        }
    }

    #[test]
    fn the_window_answers_with_its_limits() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        let hwnd = window.hwnd;
        let dpi = dpi::window_dpi(hwnd);
        let mut info = MINMAXINFO::default();
        let mut floor = RECT {
            right: (560 * dpi as i32 + 48) / 96,
            bottom: (500 * dpi as i32 + 48) / 96,
            ..Default::default()
        };
        // SAFETY: live test window. The local buffers outlive both calls.
        let monitor = unsafe {
            AdjustWindowRectExForDpi(
                &mut floor,
                WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX,
                false,
                WINDOW_EX_STYLE(0),
                dpi,
            )
            .unwrap();
            SendMessageW(
                hwnd,
                WM_GETMINMAXINFO,
                None,
                Some(LPARAM(&raw mut info as isize)),
            );
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let work = dpi::monitor_info(monitor).unwrap().0.monitorInfo.rcWork;
        assert_eq!(info.ptMinTrackSize.x, floor.right - floor.left);
        assert_eq!(info.ptMaxTrackSize.x, info.ptMinTrackSize.x);
        assert_eq!(
            info.ptMinTrackSize.y,
            (floor.bottom - floor.top).min(work.bottom - work.top)
        );
    }

    #[test]
    fn adopting_moves_nothing() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let before = dpi::window_rect(test.hwnd).unwrap();
        let window = test.install();
        assert_eq!(dpi::window_rect(window.hwnd), Some(before));
        // SAFETY: queries on the live test window.
        unsafe {
            assert!(GetWindowSubclass(window.hwnd, Some(settings_proc), ID, None).as_bool());
            let style = WINDOW_STYLE(GetWindowLongPtrW(window.hwnd, GWL_STYLE) as u32);
            assert!(style.contains(WS_MINIMIZEBOX));
            assert!(!style.contains(WS_MAXIMIZEBOX));
        }
        assert!(!visible(window.hwnd));
    }

    #[test]
    fn the_icon_is_set() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        for size in [ICON_SMALL, ICON_BIG] {
            // SAFETY: a query with no pointers on this thread.
            let icon =
                unsafe { SendMessageW(window.hwnd, WM_GETICON, Some(WPARAM(size as usize)), None) };
            assert_ne!(icon.0, 0, "icon {size}");
        }
    }

    #[gpui::test]
    fn the_foreground_request_runs_from_the_message_loop(cx: &mut gpui::TestAppContext) {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        cx.update(|_| window.bring_forward());
        assert!(!visible(window.hwnd));
        let msg = test.take(FOREGROUND).expect("foreground request posted");
        assert_eq!(msg.hwnd, window.hwnd);
        assert!(test.take(FOREGROUND).is_none());
        // A close can beat the post. Delivery must leave a hidden window alone.
        // SAFETY: the message just taken from our own queue.
        unsafe { DispatchMessageW(&msg) };
        assert!(!visible(window.hwnd));
    }

    const SAVED: &str = "37,41,613,760,680";

    #[test]
    fn placement_sets_the_first_size_and_the_final_frame() {
        for (width, height, saved) in [
            (400, 300, None),
            (1600, 1000, Some(SavedFrame::parse(SAVED).unwrap())),
        ] {
            let test = Hidden::sized(WINDOW_STYLE(0), width, height);
            let mut point = POINT::default();
            if saved.is_some() {
                test.seed();
                assert!(dpi::window_rect(test.hwnd).unwrap().w > 1000.0);
            } else {
                // SAFETY: a local out-pointer. Session 0 can lack a cursor.
                let _ = unsafe { GetCursorPos(&mut point) };
            }
            let window = test.install();
            // SAFETY: the saved frame is on the primary, otherwise use the cursor's screen.
            let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY) };
            let info = dpi::monitor_info(monitor).unwrap().0.monitorInfo;
            let rect = |r: RECT| [r.left, r.top, r.right, r.bottom];
            let screen = Screen {
                frame: rect(info.rcMonitor),
                work: rect(info.rcWork),
                dpi: dpi::monitor_dpi(monitor),
            };
            let p = settings_frame::place(saved, &[screen], (point.x, point.y), |dpi| {
                border(test.hwnd, dpi)
            });
            FIRST_MOVE.set(None);
            window.place().unwrap();
            let first = FIRST_MOVE.get().expect("first move");
            assert!(!first.flags.contains(SWP_NOSIZE));
            assert_eq!((first.x, first.y), (screen.work[0], screen.work[1]));
            assert_eq!((first.cx, first.cy), (p.width, p.height));
            assert_eq!(dpi::window_dpi(test.hwnd), screen.dpi);
            assert_eq!(
                edges(dpi::window_rect(test.hwnd).unwrap()),
                [p.left, p.top, p.left + p.width, p.top + p.height]
            );
            assert!(!visible(test.hwnd));
        }
    }

    #[test]
    fn a_minimized_window_waits_for_reveal_if_cloaking_failed() {
        let test = Hidden::new(WS_MINIMIZE);
        let window = test.install();
        FIRST_MOVE.set(None);
        window.show(false);
        assert!(FIRST_MOVE.get().is_none());
        assert!(minimized(test.hwnd));
        assert!(!visible(test.hwnd));
    }

    #[test]
    fn a_window_catches_up_as_an_icon_before_it_is_cloaked_and_placed() {
        let becomes_icon = [
            "icon",
            "minimized",
            "hidden",
            "icon",
            "hidden",
            "cloaked window",
        ]
        .as_slice();
        // No SIZE_MINIMIZED here: a second one would lose GPUI's parked request_frame.
        let still_icon = ["icon", "hidden", "icon", "hidden", "cloaked window"].as_slice();
        for (state, expected) in [
            ("new", &["cloaked window"] as &[_]),
            ("same scale", &["cloaked window"]),
            ("other scale", becomes_icon),
            ("lost screen", becomes_icon),
            ("minimized", still_icon),
        ] {
            let test = Hidden::new(WINDOW_STYLE(0));
            let window = test.install();
            SHOWN.set(Some(Vec::new()));
            if state != "new" {
                window.show_concealed();
                if state == "minimized" {
                    // SAFETY: an icon only, and hidden again right away.
                    let _ = unsafe { ShowWindow(test.hwnd, SW_SHOWMINNOACTIVE) };
                }
                window.hide();
                match state {
                    "other scale" => window.hidden_dpi.set(Some(1)),
                    "lost screen" => test.move_to(-20_000),
                    _ => {}
                }
                SHOWN.set(Some(Vec::new()));
            }
            window.show_concealed();
            assert_eq!(SHOWN.take().unwrap(), expected, "{state}");
            assert!(!minimized(test.hwnd), "{state}");
            assert_eq!(
                window.hidden_dpi.get(),
                Some(dpi::window_dpi(test.hwnd)),
                "{state}"
            );
            assert!(!visible(test.hwnd), "{state}");
        }
    }

    #[test]
    fn a_window_closed_before_its_first_reveal_skips_the_icon_turns() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        // DWM refused the cloak. We placed the window but never showed it.
        window.show(false);
        assert!(window.hidden_dpi.get().is_some());
        assert!(!visible(test.hwnd));
        window.hide();
        window.hidden_dpi.set(Some(1));

        SHOWN.set(Some(Vec::new()));
        window.show_concealed();
        assert_eq!(SHOWN.take().unwrap(), ["cloaked window"]);
        assert_eq!(window.hidden_dpi.get(), Some(dpi::window_dpi(test.hwnd)));
    }

    #[test]
    fn a_window_shown_despite_failed_placement_still_catches_up() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        SHOWN.set(Some(Vec::new()));
        window.show_concealed();
        // A failed placement leaves no DPI to remember at hide.
        window.hidden_dpi.set(None);
        window.hide();

        SHOWN.set(Some(Vec::new()));
        window.show_concealed();
        assert_eq!(
            SHOWN.take().unwrap(),
            [
                "icon",
                "minimized",
                "hidden",
                "icon",
                "hidden",
                "cloaked window"
            ]
        );
    }

    #[test]
    fn a_window_windows_moved_while_it_caught_up_is_still_placed() {
        let test = Hidden::new(WINDOW_STYLE(0));
        let window = test.install();
        window.place().unwrap();
        test.move_to(-20_000);
        window.catch_up();
        assert!(minimized(test.hwnd) && !visible(test.hwnd));
        // Windows can bring the frame of a lost window back to a screen by itself.
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: a local structure, and the window stays hidden.
        unsafe {
            GetWindowPlacement(test.hwnd, &mut placement).unwrap();
            placement.showCmd = SW_HIDE.0 as u32;
            placement.rcNormalPosition = RECT {
                left: 40,
                top: 50,
                right: 440,
                bottom: 350,
            };
            SetWindowPlacement(test.hwnd, &placement).unwrap();
            assert!(!MonitorFromWindow(test.hwnd, MONITOR_DEFAULTTONULL).is_invalid());
        }
        assert!(window.needs_place());
    }

    #[test]
    fn an_unplaced_window_preserves_the_frame_and_retries() {
        let test = Hidden::new(WINDOW_STYLE(0));
        test.seed();
        let window = install(test.hwnd, test.key.clone(), |_| true);
        test.end_move();
        assert_eq!(read_text(&test.key).as_deref(), Some(SAVED));
        window.hide();
        assert_eq!(read_text(&test.key).as_deref(), Some(SAVED));
        let before = dpi::window_rect(test.hwnd).unwrap();
        window.show(false);
        assert_ne!(dpi::window_rect(test.hwnd).unwrap(), before);
        assert_eq!(window.hidden_dpi.get(), Some(dpi::window_dpi(test.hwnd)));
        assert!(!visible(test.hwnd));
    }

    #[test]
    fn the_frame_is_saved_when_it_should_be() {
        for style in [WINDOW_STYLE(0), WS_MINIMIZE, WS_MAXIMIZE] {
            let test = Hidden::new(style);
            // SAFETY: confirm the two states on the hidden test window.
            unsafe {
                assert_eq!(IsIconic(test.hwnd).as_bool(), style == WS_MINIMIZE);
                assert_eq!(IsZoomed(test.hwnd).as_bool(), style == WS_MAXIMIZE);
            }
            // Only simulate visibility. Windows supplies the actual minimized
            // and maximized states, frame, client size, DPI and timer.
            let window = if style == WINDOW_STYLE(0) {
                test.install()
            } else {
                install(test.hwnd, test.key.clone(), |_| true)
            };
            test.seed();
            // Simulate an earlier placement before minimization or maximization.
            window.hidden_dpi.set(Some(dpi::window_dpi(test.hwnd)));
            test.end_move();
            assert_eq!(read_text(&test.key).as_deref(), Some(SAVED), "{style:?}");
            window.hide();
            assert_eq!(read_text(&test.key).as_deref(), Some(SAVED), "{style:?}");
            assert_eq!(
                window.hidden_dpi.get(),
                if style == WS_MINIMIZE {
                    None
                } else {
                    Some(dpi::window_dpi(test.hwnd))
                },
                "{style:?}"
            );
        }

        let test = Hidden::new(WINDOW_STYLE(0));
        let window = install(test.hwnd, test.key.clone(), |_| true);
        window.place().unwrap();
        test.move_to(100);
        assert_eq!(read(&test.key), None);
        test.end_move();
        let mut frame = RECT::default();
        let mut client = RECT::default();
        // SAFETY: local rectangles for a live hidden window.
        unsafe {
            GetWindowRect(test.hwnd, &mut frame).unwrap();
            GetClientRect(test.hwnd, &mut client).unwrap();
        }
        let dpi = f64::from(dpi::window_dpi(test.hwnd));
        let saved = read(&test.key).expect("saved at the end of the move");
        assert_eq!(
            saved,
            SavedFrame {
                left: 100,
                top: 50,
                right: frame.right,
                bottom: frame.bottom,
                height_dip: (f64::from(client.bottom) * 96.0 / dpi).round() as i32,
            }
        );

        test.move_to(120);
        std::thread::sleep(Duration::from_millis(550));
        test.move_to(140);
        let last_move = Instant::now();
        let timer = loop {
            if let Some(timer) = test.take(WM_TIMER) {
                break timer;
            }
            assert!(
                last_move.elapsed() < Duration::from_secs(4),
                "missing save timer"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(timer.wParam.0, SAVE_TIMER);
        assert!(
            last_move.elapsed() >= Duration::from_millis(950),
            "saved too early"
        );
        assert_eq!(read(&test.key), Some(saved));
        // SAFETY: our own window's timer, removed from this thread's queue.
        unsafe { DispatchMessageW(&timer) };
        assert_eq!(read(&test.key).unwrap().left, 140);

        test.move_to(160);
        window.hide();
        assert_eq!(read(&test.key).unwrap().left, 160);
        // SAFETY: a timer on this test's window should already be gone.
        assert!(unsafe { KillTimer(Some(test.hwnd), SAVE_TIMER) }.is_err());
        assert!(!visible(test.hwnd));
    }
}
