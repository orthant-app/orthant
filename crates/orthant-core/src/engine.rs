//! Serializes shortcut and tray commands around the shared overlay controller.

use crate::a11y::AnnouncePath;
use crate::bindings::{Binding, combo_label_for};
use crate::chord::{
    KeyChord, carbon_key_code, collides_with_windows_overlay_grab, windows_virtual_key,
};
use crate::commands::{
    CommandRef, CustomRegion, ShortcutCommand, rect_for, resolve_direct_display,
};
use crate::controller::{
    Controller, ControllerConfig, DismissReason, OverlayEvent, PanelHost, Pending, Summon,
    offset_rect, stale_windows_press,
};
use crate::geometry::WinRect;
use crate::identity::{AppIdentity, PlatformKind};
use crate::languages::Lang;
use crate::log::Sink;
use crate::platform::{DisplayInfo, HotkeyId, Hotkeys, NativeEvent, RegisterError};
use crate::queue::{CommandQueue, QueuedCommand};
use crate::session::{DisplayId, SessionId};
use crate::settings::{OnboardingState, Settings};
use crate::strings::Strings;
use crate::target::{CaptureRefusal, PlaceOutcome, WindowControl};
use crate::timing::Press;
use crate::tray::{TrayAction, TrayCapabilities, TrayEntry, build_tray_menu};
use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppState {
    pub settings: Settings,
    pub bindings: Vec<Binding>,
    pub regions: Vec<CustomRegion>,
    pub onboarding: OnboardingState,
}

pub trait EngineHost: PanelHost + WindowControl {
    fn active_display(&mut self) -> Option<DisplayInfo>;
    fn is_accessibility_trusted(&mut self) -> bool;
    fn sync_tray(&mut self, entries: &[TrayEntry]);
    fn show_tray_menu(&mut self);
    /// Start or cancel the 1.5 s macOS Accessibility timer.
    fn set_ax_polling(&mut self, enabled: bool);
    fn request_or_open_accessibility(&mut self, already_prompted: bool) -> bool;
    fn read_keyboard_labels(&mut self) -> HashMap<u64, String>;
    fn persist_state(&mut self, state: &AppState);
    /// Drop the native tray and resident panels, log the reason and exit.
    fn request_quit(&mut self, reason: &'static str);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotkeySummary {
    pub registered: usize,
    pub refused: usize,
}

const SHOW_GRID: CommandRef = CommandRef::BuiltIn(ShortcutCommand::ShowGrid);

pub struct AppEngine<H, P, T> {
    identity: AppIdentity,
    platform: PlatformKind,
    state: AppState,
    controller: Controller<H, P, T>,
    queue: CommandQueue,
    pending_direct: Option<Pending>,
    // The serial event pump waits for panel opens. A native press can be
    // older than the live session's transition from opening to shown.
    async_shown: Option<(SessionId, Instant)>,
    unavailable: BTreeSet<CommandRef>,
    labels: HashMap<u64, String>,
    permission_granted: bool,
    suspended: bool,
    quitting: bool,
}

impl<H: Hotkeys, P, T> AppEngine<H, P, T> {
    pub fn new(
        identity: AppIdentity,
        platform: PlatformKind,
        state: AppState,
        hotkeys: H,
        rect_offset: f64,
        announce: AnnouncePath,
    ) -> Self {
        let config = ControllerConfig {
            rect_offset,
            grid_cols: state.settings.grid_cols,
            grid_rows: state.settings.grid_rows,
            gap: state.settings.effective_gap(),
        };
        let mut controller = Controller::with_config(hotkeys, config).with_announce(announce);
        controller.set_strings(Strings {
            lang: Lang::En,
            app: identity.display_name,
        });
        Self {
            identity,
            platform,
            state,
            controller,
            queue: CommandQueue::default(),
            pending_direct: None,
            async_shown: None,
            unavailable: BTreeSet::new(),
            labels: HashMap::new(),
            permission_granted: false,
            suspended: false,
            quitting: false,
        }
    }

    pub fn start<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        host: &mut X,
        sink: &mut dyn Sink,
    ) -> HotkeySummary {
        self.labels = host.read_keyboard_labels();
        self.permission_granted =
            self.platform == PlatformKind::Windows || host.is_accessibility_trusted();
        if !self.permission_granted {
            host.set_ax_polling(true);
        }
        let summary = self.apply_bindings(sink);
        self.sync_tray(host);
        summary
    }

    pub fn set_text_scale(&mut self, scale: f64) {
        self.controller.set_text_scale(scale);
    }

    pub fn take_overlay_events(&mut self) -> Vec<OverlayEvent> {
        self.controller.take_events()
    }

    pub fn unavailable(&self) -> &BTreeSet<CommandRef> {
        &self.unavailable
    }

    fn shortcuts_enabled(&self) -> bool {
        self.permission_granted && !self.suspended && !self.quitting
    }

    pub fn suspend_hotkeys(&mut self, sink: &mut dyn Sink) {
        if !self.suspended {
            self.suspended = true;
            self.controller.hotkeys_mut().unregister_all_shortcuts();
            sink.line("hotkeys: suspended", &[]);
        }
    }

    pub fn resume_hotkeys(&mut self, host: &mut impl EngineHost, sink: &mut dyn Sink) {
        if self.suspended && !self.quitting {
            self.suspended = false;
            self.apply_bindings(sink);
            self.sync_tray(host);
        }
    }

    /// Drop the complete old set before the first registration. Swapping two
    /// chords this way never collides with the other command's old binding.
    pub fn apply_bindings(&mut self, sink: &mut dyn Sink) -> HotkeySummary {
        let mut summary = HotkeySummary::default();
        self.controller.hotkeys_mut().unregister_all_shortcuts();
        self.unavailable.clear();
        if self.shortcuts_enabled() {
            for (index, binding) in self.state.bindings.iter().enumerate() {
                let Some(chord) = binding.chord else { continue };
                let id = binding.command.json_name();
                match register(self.controller.hotkeys_mut(), self.platform, index, &chord) {
                    Ok([key, mods]) => {
                        summary.registered += 1;
                        sink.line("hotkey: registered", &[("id", id), key, mods]);
                    }
                    Err(error) => {
                        summary.refused += 1;
                        self.unavailable.insert(binding.command.clone());
                        sink.line(
                            "hotkey: refused",
                            &[("id", id), ("error", error.describe())],
                        );
                    }
                }
            }
        }
        sink.line(
            "hotkeys:",
            &[
                ("registered", summary.registered.to_string()),
                ("refused", summary.refused.to_string()),
            ],
        );
        summary
    }

    pub fn strings(&self) -> Strings {
        Strings {
            lang: Lang::En,
            app: self.identity.display_name,
        }
    }

    fn sync_tray(&self, host: &mut impl EngineHost) {
        let strings = self.strings();
        let label = combo_label_for(
            &self.state.bindings,
            &SHOW_GRID,
            &self.unavailable,
            &self.labels,
            self.shortcuts_enabled(),
            self.platform,
            strings,
        );
        let entries = build_tray_menu(
            self.identity,
            self.platform,
            TrayCapabilities {
                has_settings_ui: true,
                has_updater: false,
            },
            self.permission_granted,
            label.as_deref(),
            None,
            strings,
        );
        host.sync_tray(&entries);
    }

    fn refresh_permission(&mut self, host: &mut impl EngineHost, sink: &mut dyn Sink) {
        let trusted = host.is_accessibility_trusted();
        if self.permission_granted != trusted {
            self.permission_granted = trusted;
            host.set_ax_polling(!trusted);
            self.apply_bindings(sink);
        }
    }

    fn recover_if_permission_lost(&mut self, host: &mut impl EngineHost, sink: &mut dyn Sink) {
        if self.platform == PlatformKind::Mac && self.permission_granted {
            self.refresh_permission(host, sink);
            if !self.permission_granted {
                self.sync_tray(host);
            }
        }
    }

    fn shortcut(&mut self, id: HotkeyId, pressed: Instant, sink: &mut dyn Sink) {
        if !self.shortcuts_enabled() || !id.is_shortcut() {
            return;
        }
        let Some(binding) = self.state.bindings.get(id.0 as usize) else {
            return;
        };
        if binding.chord.is_none() || self.unavailable.contains(&binding.command) {
            return;
        }
        if binding.command == SHOW_GRID {
            self.queue.push(QueuedCommand::Summon {
                pressed: Some(pressed),
                from_tray: false,
            });
        } else if !self.is_blocking()
            && let Some(live) = self.controller.live_session()
            && !matches!(self.async_shown, Some((id, shown)) if id == live && pressed < shown)
        {
            sink.line("direct: suppressed", &[("reason", "overlay-live".into())]);
        } else {
            self.queue.push(QueuedCommand::Direct {
                command: binding.command.clone(),
            });
        }
    }

    pub fn on_event<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        event: NativeEvent,
        host: &mut X,
        now: impl Fn() -> Instant,
        sink: &mut dyn Sink,
    ) {
        if self.quitting {
            return;
        }
        match event {
            NativeEvent::Hotkey { id, pressed } => self.shortcut(id, pressed, sink),
            NativeEvent::Placed { session, outcome } => {
                if let Some(pending) = self.pending_direct.filter(|p| p.id == session) {
                    self.pending_direct = None;
                    pending.finish("direct:", outcome, host, sink);
                } else {
                    // Only a matching completion ends a placement. A late
                    // failure cannot revoke trust or beep for another session.
                    let placing = self.controller.is_placing();
                    self.controller.on_event(event, host, sink);
                    if !placing || self.controller.is_placing() {
                        return;
                    }
                }
                if matches!(outcome, PlaceOutcome::Failed { .. }) {
                    self.recover_if_permission_lost(host, sink);
                }
            }
            NativeEvent::KeyboardLayoutChanged => {
                self.labels = host.read_keyboard_labels();
                self.sync_tray(host);
            }
            NativeEvent::AccessibilityPollTick => {
                if self.platform == PlatformKind::Mac && !self.permission_granted {
                    self.refresh_permission(host, sink);
                    if self.permission_granted {
                        self.sync_tray(host);
                    }
                }
            }
            NativeEvent::TrayClicked => {
                if self.platform == PlatformKind::Mac {
                    self.refresh_permission(host, sink);
                }
                self.labels = host.read_keyboard_labels();
                self.sync_tray(host);
                host.show_tray_menu();
            }
            NativeEvent::TrayAction(TrayAction::EnableAccessibility)
                if self.platform == PlatformKind::Mac && !self.permission_granted =>
            {
                let prompted = self.state.onboarding.accessibility_prompted;
                if !prompted {
                    self.state.onboarding.accessibility_prompted = true;
                    host.persist_state(&self.state);
                }
                host.request_or_open_accessibility(prompted);
            }
            NativeEvent::TrayAction(TrayAction::OpenGrid) if self.permission_granted => {
                self.queue.push(QueuedCommand::Summon {
                    pressed: None,
                    from_tray: true,
                });
            }
            NativeEvent::TrayAction(TrayAction::Quit) | NativeEvent::QuitRequested => {
                self.quitting = true;
                self.suspend_hotkeys(sink);
                if !self.permission_granted {
                    host.set_ax_polling(false);
                }
                self.controller.dismiss(host, DismissReason::Hide, sink);
                host.end_fades();
                host.request_quit(if matches!(event, NativeEvent::QuitRequested) {
                    "request"
                } else {
                    "tray"
                });
                return;
            }
            NativeEvent::TrayAction(_) | NativeEvent::Ui(_) => {}
            _ => self.controller.on_event(event, host, sink),
        }
        self.drain_queue(host, now, sink);
    }

    /// A completion can start another async open. The host must await any
    /// batch created here before it resumes dispatching native events.
    pub fn finish_open<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        id: SessionId,
        result: Result<(), (DisplayId, String)>,
        host: &mut X,
        now: impl Fn() -> Instant,
        sink: &mut dyn Sink,
    ) {
        if self.quitting {
            return;
        }
        let completed_at = now();
        if let Some(outcome) = self.controller.finish_open(id, result, host, sink) {
            if matches!(outcome, Summon::Shown { .. }) {
                self.async_shown = Some((id, completed_at));
            }
            self.drain_queue(host, now, sink);
        }
    }

    fn is_blocking(&self) -> bool {
        self.pending_direct.is_some()
            || self.controller.is_placing()
            || self.controller.is_opening()
    }

    fn drain_queue<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        host: &mut X,
        now: impl Fn() -> Instant,
        sink: &mut dyn Sink,
    ) {
        while !self.is_blocking() {
            let Some(next) = self.queue.pop() else { break };
            match next {
                QueuedCommand::Summon { pressed, from_tray } => {
                    // A synchronous refusal earlier in this drain can age the press.
                    let now = now();
                    if self.platform == PlatformKind::Windows
                        && !from_tray
                        && pressed.is_some_and(|stamp| stale_windows_press(stamp, now))
                    {
                        sink.line("summon: outcome=stale", &[]);
                        host.beep();
                        continue;
                    }
                    let press = Press::at(pressed.unwrap_or(now));
                    if self.controller.summon_now(host, press, sink)
                        == Summon::NoTarget(CaptureRefusal::NotTrusted)
                    {
                        self.recover_if_permission_lost(host, sink);
                    }
                }
                QueuedCommand::Direct { command } => {
                    if let Err(reason) = self.direct(&command, host, sink) {
                        sink.line(
                            "direct: outcome=refused",
                            &[
                                ("reason", reason.label().into()),
                                ("command", command.json_name()),
                            ],
                        );
                        host.beep();
                        if reason == CaptureRefusal::NotTrusted {
                            self.recover_if_permission_lost(host, sink);
                        }
                    }
                }
            }
        }
    }

    fn direct<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        command: &CommandRef,
        host: &mut X,
        sink: &mut dyn Sink,
    ) -> Result<(), CaptureRefusal> {
        // A direct already queued before a summon opened must capture afresh.
        self.controller.dismiss(host, DismissReason::Hide, sink);
        let displays = host.displays();
        let cursor = if displays.is_empty() {
            host.active_display()
        } else {
            None
        };
        let capture_displays = if displays.is_empty() {
            cursor.as_slice()
        } else {
            &displays
        };
        let captured = host.capture(capture_displays)?;
        let display = resolve_direct_display(captured.frame, &displays, cursor.as_ref())
            .ok_or(CaptureRefusal::Unsupported("no-display"))?;
        let v = display.visible;
        let scale = match self.platform {
            PlatformKind::Mac => 1.,
            PlatformKind::Windows => display.scale,
        };
        let rect = rect_for(
            command,
            WinRect::new(v.x, v.y, v.w, v.h),
            captured.frame,
            &self.state.regions,
            self.state.settings.effective_gap(),
            scale,
        )
        .ok_or(CaptureRefusal::Unsupported("no-rect"))?;
        let id = self.controller.next_session_id();
        let want = offset_rect(rect, self.controller.config().rect_offset);
        self.pending_direct = Some(Pending { id, want });
        host.place(id, captured.target, want);
        Ok(())
    }
}

fn register(
    keys: &mut impl Hotkeys,
    platform: PlatformKind,
    index: usize,
    chord: &KeyChord,
) -> Result<[(&'static str, String); 2], RegisterError> {
    let refused = RegisterError::Unregistrable;
    if index > HotkeyId::SHORTCUT_MAX as usize || chord.mods.is_empty() {
        return Err(refused);
    }
    let fields = match platform {
        PlatformKind::Mac => {
            let code = carbon_key_code(chord.physical).ok_or(refused)?;
            [
                ("code", code.to_string()),
                ("mask", chord.mods.carbon_mask().to_string()),
            ]
        }
        PlatformKind::Windows => {
            if collides_with_windows_overlay_grab(chord) {
                return Err(refused);
            }
            let vk = windows_virtual_key(chord.windows_key()).ok_or(refused)?;
            [
                ("vk", vk.to_string()),
                ("mods", chord.mods.windows_flags().to_string()),
            ]
        }
    };
    keys.register(HotkeyId(index as u32), chord)?;
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::default_bindings;
    use crate::chord::{KeyChord, hid};
    use crate::controller::PanelOpen;
    use crate::geometry::WinRect;
    use crate::identity::PlatformKind::{Mac, Windows};
    use crate::mods::Mods;
    use crate::platform::{Direction, HotkeyId, OverlayKey, Rect, RegisterError};
    use crate::target::{Captured, PlaceFailure, PlaceRefusal};
    use std::time::Duration;

    #[derive(Default)]
    struct Keys {
        registered: HashMap<HotkeyId, KeyChord>,
        refused: HashMap<HotkeyId, RegisterError>,
        attempts: Vec<HotkeyId>,
        resets: usize,
        grabbed: bool,
        refuse_grab: bool,
    }

    impl Hotkeys for Keys {
        fn register(&mut self, id: HotkeyId, chord: &KeyChord) -> Result<(), RegisterError> {
            self.attempts.push(id);
            if let Some(error) = self.refused.get(&id) {
                return Err(error.clone());
            }
            self.registered.insert(id, *chord);
            Ok(())
        }
        fn unregister(&mut self, id: HotkeyId) {
            self.registered.remove(&id);
        }
        fn unregister_all_shortcuts(&mut self) {
            self.resets += 1;
            self.registered.clear();
        }
        fn grab_overlay_keys(&mut self) -> bool {
            self.grabbed = true;
            !self.refuse_grab
        }
        fn release_overlay_keys(&mut self) {
            self.grabbed = false;
        }
    }

    const DISPLAY: DisplayInfo = DisplayInfo {
        id: DisplayId(1),
        frame: Rect {
            x: 0.,
            y: 0.,
            w: 1200.,
            h: 840.,
        },
        visible: Rect {
            x: 0.,
            y: 40.,
            w: 1200.,
            h: 800.,
        },
        scale: 1.,
    };
    const LEFT: WinRect = WinRect::new(0., 40., 600., 800.);
    const RIGHT: WinRect = WinRect::new(600., 40., 600., 800.);
    const FAILED: PlaceOutcome = PlaceOutcome::Failed {
        reason: PlaceFailure::DidNotLand,
        landed: None,
    };

    #[derive(Default)]
    struct Host {
        trusted: bool,
        displays: Vec<DisplayInfo>,
        cursor: Option<DisplayInfo>,
        captures: Vec<Vec<DisplayInfo>>,
        next_refusal: Option<CaptureRefusal>,
        refusal_clock: Option<std::rc::Rc<std::cell::Cell<Instant>>>,
        placements: Vec<(SessionId, usize, WinRect)>,
        opens_async: bool,
        fail_open: bool,
        opens: Vec<SessionId>,
        grids: Vec<(u32, u32)>,
        steps: Vec<&'static str>,
        beeps: usize,
        polling: Vec<bool>,
        prompts: Vec<bool>,
        saved: Vec<AppState>,
        tray: Vec<TrayEntry>,
        labels: HashMap<u64, String>,
        quit: Vec<&'static str>,
    }

    impl PanelHost for Host {
        type Panel = SessionId;
        fn beep(&mut self) {
            self.beeps += 1;
        }
        fn opens_async(&self) -> bool {
            self.opens_async
        }
        fn displays(&mut self) -> Vec<DisplayInfo> {
            self.displays.clone()
        }
        fn open(&mut self, panel: &PanelOpen, _: &mut dyn Sink) -> Result<SessionId, String> {
            self.opens.push(panel.session);
            self.grids.push(panel.shared.borrow().grid());
            if self.fail_open {
                Err("panel failed".into())
            } else {
                Ok(panel.session)
            }
        }
        fn close(&mut self, _: SessionId) {
            self.steps.push("close");
        }
        fn watch_clicks(&mut self, _: Option<u32>) {}
    }

    impl WindowControl for Host {
        type Target = usize;
        fn capture(&mut self, displays: &[DisplayInfo]) -> Result<Captured<usize>, CaptureRefusal> {
            self.steps.push("capture");
            self.captures.push(displays.to_vec());
            if let Some(reason) = self.next_refusal.take() {
                if let Some(clock) = &self.refusal_clock {
                    clock.set(clock.get() + Duration::from_millis(25));
                }
                return Err(reason);
            }
            Ok(Captured {
                target: self.captures.len(),
                app_name: "fixture".into(),
                pid: 123,
                frame: WinRect::new(100., 100., 400., 300.),
                display: DISPLAY.id,
            })
        }
        fn place(&mut self, id: SessionId, target: usize, want: WinRect) {
            self.steps.push("place");
            self.placements.push((id, target, want));
        }
    }

    impl EngineHost for Host {
        fn active_display(&mut self) -> Option<DisplayInfo> {
            self.cursor
        }
        fn is_accessibility_trusted(&mut self) -> bool {
            self.steps.push("trust");
            self.trusted
        }
        fn sync_tray(&mut self, entries: &[TrayEntry]) {
            self.steps.push("sync");
            self.tray = entries.to_vec();
        }
        fn show_tray_menu(&mut self) {
            self.steps.push("show");
        }
        fn set_ax_polling(&mut self, enabled: bool) {
            self.polling.push(enabled);
        }
        fn request_or_open_accessibility(&mut self, already_prompted: bool) -> bool {
            self.prompts.push(already_prompted);
            self.trusted
        }
        fn read_keyboard_labels(&mut self) -> HashMap<u64, String> {
            self.steps.push("labels");
            self.labels.clone()
        }
        fn persist_state(&mut self, state: &AppState) {
            self.saved.push(state.clone());
        }
        fn request_quit(&mut self, reason: &'static str) {
            self.steps.push("quit");
            self.quit.push(reason);
        }
    }

    struct Rig {
        engine: AppEngine<Keys, SessionId, usize>,
        host: Host,
        now: Instant,
        lines: Vec<String>,
    }

    impl Rig {
        fn new(platform: PlatformKind) -> Self {
            let identity = AppIdentity::dev();
            let state = AppState {
                settings: Settings::default(),
                bindings: default_bindings(platform, identity.hotkey_profile),
                regions: Vec::new(),
                onboarding: OnboardingState::default(),
            };
            Self {
                engine: AppEngine::new(
                    identity,
                    platform,
                    state,
                    Keys::default(),
                    0.,
                    AnnouncePath::Off,
                ),
                host: Host {
                    trusted: true,
                    displays: vec![DISPLAY],
                    ..Host::default()
                },
                now: Instant::now(),
                lines: Vec::new(),
            }
        }

        fn start(&mut self) -> HotkeySummary {
            self.engine.start(&mut self.host, &mut self.lines)
        }

        fn event(&mut self, event: NativeEvent) {
            self.engine
                .on_event(event, &mut self.host, || self.now, &mut self.lines);
        }

        fn press(&mut self, id: u32) {
            self.event(NativeEvent::Hotkey {
                id: HotkeyId(id),
                pressed: self.now,
            });
        }

        fn complete(&mut self, id: u64, outcome: PlaceOutcome) {
            self.event(NativeEvent::Placed {
                session: SessionId(id),
                outcome,
            });
        }

        fn finish(&mut self, id: u64, result: Result<(), (DisplayId, String)>) {
            self.engine.finish_open(
                SessionId(id),
                result,
                &mut self.host,
                || self.now,
                &mut self.lines,
            );
        }

        fn overlay_commit(&mut self) {
            self.press(0);
            for key in [
                OverlayKey::Arrow {
                    dir: Direction::Right,
                    extend: false,
                },
                OverlayKey::Commit,
            ] {
                self.event(NativeEvent::OverlayKey {
                    key,
                    pressed: self.now,
                });
            }
        }

        fn tray_entry(&self, action: TrayAction) -> Option<(&str, bool)> {
            self.host.tray.iter().find_map(|entry| match entry {
                TrayEntry::Item {
                    action: item,
                    label,
                    enabled,
                } if *item == action => Some((label.as_str(), *enabled)),
                _ => None,
            })
        }

        fn logged(&self, fragment: &str) -> bool {
            self.lines.iter().any(|line| line.contains(fragment))
        }
    }

    #[test]
    fn fifo_queue_serializes_direct_burst_without_coalescing() {
        let mut r = Rig::new(Mac);
        r.start();
        for id in [1, 2, 2] {
            r.press(id);
        }
        assert_eq!(r.host.placements, [(SessionId(1), 1, LEFT)]);
        assert_eq!(r.host.captures.len(), 1);
        r.complete(1, PlaceOutcome::Placed { landed: LEFT });
        assert_eq!(r.host.placements[1..], [(SessionId(2), 2, RIGHT)]);
        assert_eq!(r.host.captures.len(), 2);
        r.complete(2, PlaceOutcome::Placed { landed: RIGHT });
        assert_eq!(r.host.placements[2..], [(SessionId(3), 3, RIGHT)]);
    }

    #[test]
    fn direct_shortcut_suppressed_while_overlay_live() {
        let mut r = Rig::new(Mac);
        r.start();
        r.press(0);
        r.press(1);
        assert!(r.logged("direct: suppressed reason=overlay-live"));
        assert!(r.engine.controller.hotkeys().grabbed);
        assert!(r.engine.take_overlay_events().is_empty());
        r.event(NativeEvent::ClickAway);
        assert_eq!(
            r.engine.take_overlay_events(),
            [OverlayEvent::Dismissed(DismissReason::ClickAway)]
        );
        assert!(r.host.placements.is_empty());
        assert_eq!(r.host.captures.len(), 1);
        assert_eq!(r.host.beeps, 0);
    }

    #[test]
    fn queued_direct_behind_async_summon_advances_after_finish_open_ok_and_err() {
        for success in [true, false] {
            let mut r = Rig::new(Windows);
            r.host.opens_async = true;
            r.start();
            for id in [2, 0, 1] {
                r.press(id);
            }
            r.complete(1, PlaceOutcome::Placed { landed: RIGHT });
            assert_eq!(r.host.opens, [SessionId(2)]);
            assert_eq!(r.host.placements.len(), 1);
            r.host.steps.clear();
            let result = if success {
                Ok(())
            } else {
                Err((DISPLAY.id, "open failed".into()))
            };
            r.finish(2, result);
            assert_eq!(r.host.steps, ["close", "capture", "place"]);
            assert_eq!(r.host.placements[1..], [(SessionId(3), 3, LEFT)]);
            assert_eq!(r.host.beeps, usize::from(!success));
            let events = r.engine.take_overlay_events();
            if success {
                assert_eq!(events, [OverlayEvent::Dismissed(DismissReason::Hide)]);
            } else {
                assert!(events.is_empty());
            }
        }
    }

    #[test]
    fn queued_summon_after_failed_async_open_starts_next_batch() {
        for intervening_refusal in [false, true] {
            let mut r = Rig::new(Mac);
            r.host.opens_async = true;
            r.start();
            r.press(1);
            r.press(0);
            if intervening_refusal {
                r.press(2);
            }
            r.press(0);
            r.complete(1, PlaceOutcome::Placed { landed: LEFT });
            assert_eq!(r.host.opens, [SessionId(2)]);
            if intervening_refusal {
                r.host.next_refusal = Some(CaptureRefusal::NoWindow);
            }
            r.finish(2, Err((DISPLAY.id, "open failed".into())));
            assert_eq!(r.host.opens, [SessionId(2), SessionId(3)]);
            assert_eq!(r.host.beeps, 1 + usize::from(intervening_refusal));
            r.press(2);
            r.finish(2, Ok(()));
            assert_eq!(r.host.placements.len(), 1);
            r.finish(3, Ok(()));
            assert_eq!(r.host.placements.len(), 2);
            assert_eq!(r.host.placements[1].2, RIGHT);
        }
    }

    #[test]
    fn cancellation_during_open_advances_and_late_completions_cannot_act_on_the_next_operation() {
        let mut r = Rig::new(Mac);
        r.host.opens_async = true;
        r.start();
        r.press(0);
        r.press(1);
        r.press(2);
        r.event(NativeEvent::DisplaysChanged { reason: "display" });
        assert_eq!(r.host.placements, [(SessionId(2), 2, LEFT)]);
        r.host.trusted = false;
        r.finish(1, Err((DISPLAY.id, "obsolete".into())));
        r.complete(1, FAILED);
        assert_eq!(r.host.placements.len(), 1);
        assert!(r.logged("place: stray"));
        assert_eq!(r.host.beeps, 0);
        assert_eq!(r.engine.controller.hotkeys().registered.len(), 11);
        r.complete(2, PlaceOutcome::Placed { landed: LEFT });
        assert_eq!(r.host.placements[1..], [(SessionId(3), 3, RIGHT)]);
    }

    #[test]
    fn direct_and_overlay_completions_advance_once_without_double_beeps() {
        for overlay in [true, false] {
            for outcome in [
                PlaceOutcome::Placed { landed: LEFT },
                PlaceOutcome::Refused(PlaceRefusal::Fullscreen),
                PlaceOutcome::Refused(PlaceRefusal::Elevated),
                FAILED,
            ] {
                let mut r = Rig::new(Mac);
                r.start();
                if overlay {
                    r.overlay_commit();
                } else {
                    r.press(1);
                }
                r.press(2);
                assert_eq!(r.host.placements.len(), 1);
                r.host.trusted = false;
                r.complete(77, FAILED);
                assert_eq!(r.host.placements.len(), 1);
                assert_eq!(r.engine.controller.hotkeys().registered.len(), 11);
                r.host.trusted = true;
                r.complete(1, outcome);
                r.complete(1, FAILED);
                assert_eq!(r.host.placements[1..], [(SessionId(2), 2, RIGHT)]);
                assert_eq!(r.host.beeps, usize::from(outcome == FAILED));
                if !overlay && matches!(outcome, PlaceOutcome::Refused(_)) {
                    assert!(r.logged("direct: outcome=refused"));
                }
                if !overlay && outcome == FAILED {
                    assert!(r.logged("direct: outcome=failed"));
                }
            }
        }
    }

    #[test]
    fn stale_windows_queued_summon_rejected_at_pop_time_and_advances_queue() {
        let mut r = Rig::new(Windows);
        r.start();
        for id in [1, 0, 2] {
            r.press(id);
        }
        r.event(NativeEvent::TrayAction(TrayAction::OpenGrid));
        r.now += Duration::from_millis(1_001);
        r.complete(1, PlaceOutcome::Placed { landed: LEFT });
        assert!(r.logged("summon: outcome=stale"));
        assert_eq!(r.host.beeps, 1);
        assert!(r.host.opens.is_empty());
        assert_eq!(r.host.placements[1..], [(SessionId(2), 2, RIGHT)]);
        r.now += Duration::from_secs(60);
        r.complete(2, PlaceOutcome::Placed { landed: RIGHT });
        assert_eq!(r.host.opens, [SessionId(3)]);
        assert_eq!(r.host.beeps, 1);
    }

    #[test]
    fn windows_summon_ages_past_deadline_during_a_synchronous_direct_refusal() {
        let mut r = Rig::new(Windows);
        r.start();
        for id in [1, 1, 0, 2] {
            r.press(id);
        }
        let clock = std::rc::Rc::new(std::cell::Cell::new(r.now + Duration::from_millis(990)));
        r.host.next_refusal = Some(CaptureRefusal::NoWindow);
        r.host.refusal_clock = Some(clock.clone());
        r.engine.on_event(
            NativeEvent::Placed {
                session: SessionId(1),
                outcome: PlaceOutcome::Placed { landed: LEFT },
            },
            &mut r.host,
            || clock.get(),
            &mut r.lines,
        );
        assert!(r.logged("summon: outcome=stale"), "{:?}", r.lines);
        assert_eq!(r.host.beeps, 2, "one refusal and one stale summon");
        assert!(r.host.opens.is_empty());
        assert_eq!(r.host.placements[1..], [(SessionId(2), 3, RIGHT)]);
    }

    #[test]
    fn windows_rejects_future_presses_but_accepts_exactly_one_second_and_mac_has_no_cutoff() {
        let mut r = Rig::new(Windows);
        r.start();
        r.event(NativeEvent::Hotkey {
            id: HotkeyId(0),
            pressed: r.now + Duration::from_millis(1),
        });
        assert_eq!(r.host.beeps, 1);
        assert!(r.host.opens.is_empty());
        for (platform, delay) in [(Windows, 1_000), (Mac, 1_001)] {
            let mut r = Rig::new(platform);
            r.start();
            let pressed = r.now;
            r.now += Duration::from_millis(delay);
            r.event(NativeEvent::Hotkey {
                id: HotkeyId(0),
                pressed,
            });
            assert_eq!(r.host.opens, [SessionId(1)]);
            assert_eq!(r.host.beeps, 0);
        }
    }

    #[test]
    fn synchronous_summon_outcomes_all_advance_to_the_next_command() {
        for outcome in [
            "shown",
            "busy",
            "refused-capture",
            "keys-refused",
            "failed",
            "no-displays",
        ] {
            let mut r = Rig::new(Windows);
            r.start();
            r.press(1);
            r.press(0);
            match outcome {
                "busy" => r.press(0),
                "refused-capture" => r.host.next_refusal = Some(CaptureRefusal::NoWindow),
                "keys-refused" => r.engine.controller.hotkeys_mut().refuse_grab = true,
                "failed" => r.host.fail_open = true,
                "no-displays" => {
                    r.host.displays.clear();
                    r.host.cursor = Some(DISPLAY);
                }
                _ => {}
            }
            r.press(2);
            r.complete(1, PlaceOutcome::Placed { landed: LEFT });
            assert!(r.logged(outcome), "{outcome}: {:?}", r.lines);
            assert_eq!(r.host.placements.len(), 2, "{outcome}");
            assert_eq!(r.host.placements[1].2, RIGHT);
            assert!(!r.engine.controller.hotkeys().grabbed);
            assert_eq!(
                r.host.beeps,
                usize::from(!matches!(outcome, "shown" | "busy"))
            );
        }
    }

    #[test]
    fn direct_shortcut_empty_display_list_uses_cursor_display_only_on_overlap() {
        let other = DisplayInfo {
            visible: Rect {
                x: 1500.,
                ..DISPLAY.visible
            },
            ..DISPLAY
        };
        for cursor in [Some(DISPLAY), Some(other), None] {
            let mut r = Rig::new(Mac);
            r.host.displays.clear();
            r.host.cursor = cursor;
            r.start();
            r.press(1);
            assert_eq!(r.host.captures, [cursor.into_iter().collect::<Vec<_>>()]);
            if cursor == Some(DISPLAY) {
                assert_eq!(r.host.placements, [(SessionId(1), 1, LEFT)]);
                assert_eq!(r.host.beeps, 0);
            } else {
                assert!(r.host.placements.is_empty());
                assert_eq!(r.host.beeps, 1);
                assert!(r.logged("direct: outcome=refused reason=no-display"));
            }
        }
    }

    #[test]
    fn direct_refusals_do_not_strand_a_following_summon_or_direct() {
        for reason in ["no-window", "no-display", "no-rect"] {
            let mut r = Rig::new(Mac);
            r.engine.state.bindings[1].command = CommandRef::Custom("missing".into());
            r.start();
            for id in [2, 1, 0, 2] {
                r.press(id);
            }
            match reason {
                "no-window" => r.host.next_refusal = Some(CaptureRefusal::NoWindow),
                "no-display" => r.host.displays.clear(),
                _ => {}
            }
            r.complete(1, PlaceOutcome::Placed { landed: RIGHT });
            assert!(r.logged(&format!("direct: outcome=refused reason={reason}")));
            if reason == "no-display" {
                assert_eq!(r.host.beeps, 3);
                assert_eq!(r.host.captures.len(), 3);
            } else {
                assert_eq!(r.host.beeps, 1);
                assert_eq!(r.host.placements[1..], [(SessionId(3), 4, RIGHT)]);
            }
        }
    }

    #[test]
    fn custom_shortcut_uses_target_visible_area_grid_settings_offset_and_platform_gap_units() {
        for (platform, want) in [
            (Windows, WinRect::new(27., 67., 760., 752.)),
            (Mac, WinRect::new(15., 55., 780., 776.)),
        ] {
            let mut r = Rig::new(platform);
            let mut state = r.engine.state;
            state.settings = Settings {
                grid_cols: 4,
                grid_rows: 5,
                gaps: true,
                gap_size: 12,
            };
            state
                .regions
                .push(CustomRegion::new("two".into(), "Left".into(), 3, 1, 0, 1, 0, 0).unwrap());
            state.bindings[1].command = CommandRef::Custom("two".into());
            r.engine = AppEngine::new(
                AppIdentity::dev(),
                platform,
                state,
                Keys::default(),
                3.,
                AnnouncePath::Off,
            );
            let other = DisplayInfo {
                id: DisplayId(2),
                visible: Rect {
                    x: -1200.,
                    ..DISPLAY.visible
                },
                ..DISPLAY
            };
            r.host.displays = vec![
                other,
                DisplayInfo {
                    scale: 2.,
                    ..DISPLAY
                },
            ];
            r.host.cursor = Some(other);
            r.start();
            r.press(1);
            assert_eq!(r.host.placements, [(SessionId(1), 1, want)]);
            r.press(0);
            r.complete(1, PlaceOutcome::Placed { landed: want });
            assert_eq!(r.host.grids, [(4, 5), (4, 5)]);
        }
    }

    #[test]
    fn apply_bindings_tracks_refusals_and_excludes_windows_overlay_grabs_and_ids_over_899() {
        use ShortcutCommand::*;
        let mut r = Rig::new(Windows);
        let bindings = &mut r.engine.state.bindings;
        bindings[1].chord.as_mut().unwrap().mods = Mods::NONE;
        bindings[2].chord.as_mut().unwrap().logical = u64::MAX;
        bindings[3].chord = KeyChord::us(
            hid::S,
            Mods {
                ctrl: true,
                ..Mods::NONE
            },
        );
        bindings[5].chord = None;
        let valid = bindings[6].chord;
        for i in bindings.len()..=900 {
            bindings.push(Binding {
                command: CommandRef::Custom(i.to_string()),
                chord: if i >= 899 { valid } else { None },
            });
        }
        let keys = r.engine.controller.hotkeys_mut();
        keys.refused.insert(HotkeyId(0), RegisterError::Taken);
        keys.refused.insert(HotkeyId(4), RegisterError::Os(55));
        assert_eq!(
            r.start(),
            HotkeySummary {
                registered: 6,
                refused: 6
            }
        );
        assert_eq!(
            r.engine.unavailable(),
            &BTreeSet::from([
                CommandRef::BuiltIn(ShowGrid),
                CommandRef::BuiltIn(LeftHalf),
                CommandRef::BuiltIn(RightHalf),
                CommandRef::BuiltIn(TopHalf),
                CommandRef::BuiltIn(BottomHalf),
                CommandRef::Custom("900".into())
            ])
        );
        assert_eq!(
            r.engine.controller.hotkeys().attempts,
            [0, 4, 6, 7, 8, 9, 10, 899].map(HotkeyId)
        );
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid", true))
        );
        assert!(r.logged("hotkey: refused id=showGrid error=taken"));
        assert!(r.logged("hotkey: refused id=bottomHalf error=os:55"));
        assert!(r.logged("hotkeys: registered=6 refused=6"));
        for id in [0, 1, 2, 3, 4, 5, 900, 901] {
            r.press(id);
        }
        assert!(r.host.captures.is_empty());
        r.event(NativeEvent::TrayAction(TrayAction::OpenGrid));
        assert_eq!(r.host.opens, [SessionId(1)]);
    }

    #[test]
    fn binding_order_and_carbon_code_determine_which_hotkeys_can_fire() {
        let mut r = Rig::new(Mac);
        r.engine.state.bindings.swap(0, 2);
        r.engine.state.bindings[1].chord.as_mut().unwrap().physical = u32::MAX;
        assert_eq!(
            r.start(),
            HotkeySummary {
                registered: 10,
                refused: 1
            }
        );
        assert!(
            !r.engine
                .controller
                .hotkeys()
                .attempts
                .contains(&HotkeyId(1))
        );
        r.press(0);
        assert_eq!(r.host.placements, [(SessionId(1), 1, RIGHT)]);
        r.complete(1, PlaceOutcome::Placed { landed: RIGHT });
        r.press(2);
        assert_eq!(r.host.opens, [SessionId(2)]);
    }

    #[test]
    fn suspend_and_resume_hotkeys_reapplies_atomically() {
        let mut r = Rig::new(Windows);
        r.start();
        r.press(0);
        let resets = r.engine.controller.hotkeys().resets;
        r.engine.suspend_hotkeys(&mut r.lines);
        let keys = r.engine.controller.hotkeys();
        assert_eq!(keys.resets, resets + 1);
        assert!(keys.registered.is_empty());
        assert!(keys.grabbed);
        r.engine.state.bindings[1].chord = None;
        assert_eq!(r.engine.apply_bindings(&mut r.lines).registered, 0);
        assert!(r.engine.controller.hotkeys().registered.is_empty());
        r.event(NativeEvent::ClickAway);
        r.press(2);
        assert!(r.host.placements.is_empty());
        r.engine.resume_hotkeys(&mut r.host, &mut r.lines);
        let keys = r.engine.controller.hotkeys();
        assert_eq!(keys.registered.len(), 10);
        assert!(!keys.registered.contains_key(&HotkeyId(1)));
        let attempts = keys.attempts.len();
        r.engine.resume_hotkeys(&mut r.host, &mut r.lines);
        assert_eq!(r.engine.controller.hotkeys().attempts.len(), attempts);
        r.press(2);
        assert_eq!(r.host.placements, [(SessionId(2), 2, RIGHT)]);
    }

    #[test]
    fn reapply_drops_removed_chords_and_recovers_previously_refused_bindings() {
        let mut r = Rig::new(Mac);
        r.engine
            .controller
            .hotkeys_mut()
            .refused
            .insert(HotkeyId(0), RegisterError::Taken);
        r.start();
        assert!(
            r.engine
                .unavailable()
                .contains(&CommandRef::BuiltIn(ShortcutCommand::ShowGrid))
        );
        r.engine.controller.hotkeys_mut().refused.clear();
        r.engine.state.bindings[2].chord = None;
        let resets = r.engine.controller.hotkeys().resets;
        assert_eq!(
            r.engine.apply_bindings(&mut r.lines),
            HotkeySummary {
                registered: 10,
                refused: 0
            }
        );
        assert!(r.engine.unavailable().is_empty());
        let keys = r.engine.controller.hotkeys();
        assert_eq!(keys.resets, resets + 1);
        assert!(!keys.registered.contains_key(&HotkeyId(2)));
        assert!(keys.registered.contains_key(&HotkeyId(0)));
    }

    #[test]
    fn mac_untrusted_startup_skips_hotkeys_polls_until_grant_and_leaves_onboarded_untouched() {
        let mut r = Rig::new(Mac);
        r.host.trusted = false;
        assert_eq!(
            r.start(),
            HotkeySummary {
                registered: 0,
                refused: 0
            }
        );
        assert!(r.engine.controller.hotkeys().attempts.is_empty());
        assert_eq!(r.host.polling, [true]);
        assert_eq!(r.engine.state.onboarding, OnboardingState::default());
        assert!(r.host.saved.is_empty());
        assert_eq!(
            r.tray_entry(TrayAction::EnableAccessibility),
            Some(("Enable Accessibility…", true))
        );
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid", false))
        );
        r.event(NativeEvent::AccessibilityPollTick);
        r.press(1);
        r.event(NativeEvent::TrayAction(TrayAction::OpenGrid));
        assert!(r.host.captures.is_empty());
        for _ in 0..2 {
            r.event(NativeEvent::TrayAction(TrayAction::EnableAccessibility));
        }
        assert_eq!(r.host.prompts, [false, true]);
        assert_eq!(r.host.saved.len(), 1);
        assert_eq!(
            r.host.saved[0].onboarding,
            OnboardingState {
                accessibility_prompted: true,
                ..OnboardingState::default()
            }
        );
        r.host.trusted = true;
        r.event(NativeEvent::AccessibilityPollTick);
        r.event(NativeEvent::AccessibilityPollTick);
        assert_eq!(r.host.polling, [true, false]);
        assert_eq!(r.engine.controller.hotkeys().attempts.len(), 11);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid   ⌃⌥⇧G", true))
        );
        assert_eq!(r.tray_entry(TrayAction::EnableAccessibility), None);
        r.event(NativeEvent::TrayAction(TrayAction::EnableAccessibility));
        assert_eq!(r.host.prompts.len(), 2);
        assert_eq!(r.engine.state, r.host.saved[0]);
    }

    #[test]
    fn mac_permission_loss_recovers_on_all_four_paths_without_mutating_onboarded() {
        for signal in ["summon", "direct", "overlay-place", "direct-place"] {
            let mut r = Rig::new(Mac);
            let onboarding = OnboardingState {
                onboarded: true,
                onboarding_started: true,
                accessibility_prompted: false,
            };
            r.engine.state.onboarding = onboarding;
            r.start();
            let resets = r.engine.controller.hotkeys().resets;
            r.host.trusted = false;
            match signal {
                "summon" | "direct" => {
                    if signal == "direct" {
                        r.host.displays.clear();
                    }
                    r.host.next_refusal = Some(CaptureRefusal::NotTrusted);
                    r.press(u32::from(signal == "direct"));
                }
                _ => {
                    if signal == "overlay-place" {
                        r.overlay_commit();
                    } else {
                        r.press(1);
                    }
                    r.complete(1, FAILED);
                }
            }
            let keys = r.engine.controller.hotkeys();
            assert_eq!(keys.resets, resets + 1, "{signal}");
            assert!(keys.registered.is_empty());
            assert_eq!(r.host.beeps, 1, "{signal}");
            assert_eq!(r.host.polling.last(), Some(&true));
            assert_eq!(
                r.tray_entry(TrayAction::OpenGrid),
                Some(("Open Grid", false))
            );
            assert_eq!(
                r.tray_entry(TrayAction::EnableAccessibility),
                Some(("Enable Accessibility…", true))
            );
            r.host.trusted = true;
            r.event(NativeEvent::AccessibilityPollTick);
            assert_eq!(r.host.polling.last(), Some(&false));
            assert_eq!(r.engine.controller.hotkeys().registered.len(), 11);
            assert_eq!(
                r.tray_entry(TrayAction::OpenGrid),
                Some(("Open Grid   ⌃⌥⇧G", true))
            );
            assert_eq!(r.engine.state.onboarding, onboarding);
            assert!(r.host.saved.is_empty());
        }
    }

    #[test]
    fn tray_click_refreshes_labels_and_trust_before_showing_and_grant_respects_suspension() {
        let mut r = Rig::new(Mac);
        r.start();
        r.host.labels.insert(hid::G.into(), "X".into());
        r.event(NativeEvent::KeyboardLayoutChanged);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid   ⌃⌥⇧X", true))
        );
        r.host.trusted = false;
        r.event(NativeEvent::TrayClicked);
        assert!(r.host.steps.ends_with(&["trust", "labels", "sync", "show"]));
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid", false))
        );
        assert!(r.engine.controller.hotkeys().registered.is_empty());
        r.engine.suspend_hotkeys(&mut r.lines);
        r.host.trusted = true;
        r.host.labels.insert(hid::G.into(), "Y".into());
        r.event(NativeEvent::TrayClicked);
        assert_eq!(r.host.polling.last(), Some(&false));
        assert!(r.engine.controller.hotkeys().registered.is_empty());
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid", true))
        );
        r.engine.resume_hotkeys(&mut r.host, &mut r.lines);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid   ⌃⌥⇧Y", true))
        );
        assert_eq!(r.engine.controller.hotkeys().registered.len(), 11);
    }

    #[test]
    fn windows_uses_labels_without_ax_or_a_second_tray_popup() {
        let mut r = Rig::new(Windows);
        r.host.trusted = false;
        r.host.labels.insert(0x67, "Y".into());
        assert_eq!(r.start().registered, 11);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid\tWin+Alt+Shift+Y", true))
        );
        r.event(NativeEvent::TrayClicked);
        r.event(NativeEvent::AccessibilityPollTick);
        r.event(NativeEvent::TrayAction(TrayAction::EnableAccessibility));
        assert!(r.host.prompts.is_empty());
        assert!(r.host.polling.is_empty());
        assert_eq!(r.host.steps, ["labels", "sync", "labels", "sync", "show"]);
        assert!(r.host.saved.is_empty());
    }

    #[test]
    fn windows_refreshes_a_saved_oem_shortcut_before_opening_the_menu() {
        let mut r = Rig::new(Windows);
        // VK_OEM_1, the semicolon key on a US keyboard.
        let grid = &mut r.engine.state.bindings[0];
        grid.chord = KeyChord::us(0x0007_0033, grid.chord.unwrap().mods);
        r.host.labels.insert(0x3B, ";".into());
        assert_eq!(r.start().registered, 11);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid\tWin+Alt+Shift+;", true))
        );
        r.host.labels.insert(0x3B, "Ö".into());
        r.event(NativeEvent::TrayClicked);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid\tWin+Alt+Shift+Ö", true))
        );
        assert_eq!(r.host.steps, ["labels", "sync", "labels", "sync", "show"]);

        // A notification updates the same menu without opening it again.
        r.host.steps.clear();
        r.host.labels.insert(0x3B, ";".into());
        r.event(NativeEvent::KeyboardLayoutChanged);
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("Open Grid\tWin+Alt+Shift+;", true))
        );
        assert_eq!(r.host.steps, ["labels", "sync"]);
        assert_eq!(r.engine.controller.hotkeys().resets, 1);
        assert_eq!(r.engine.controller.hotkeys().attempts.len(), 11);
        assert!(r.host.saved.is_empty());
    }

    #[test]
    fn quit_releases_session_and_global_keys_and_stops_dispatch_even_with_a_queued_direct() {
        for (event, reason) in [
            (NativeEvent::TrayAction(TrayAction::Quit), "tray"),
            (NativeEvent::QuitRequested, "request"),
        ] {
            let mut r = Rig::new(Mac);
            r.host.opens_async = true;
            r.start();
            r.press(0);
            r.press(1);
            r.event(event);
            assert_eq!(r.host.quit, [reason]);
            assert!(r.host.steps.ends_with(&["close", "quit"]));
            assert!(r.engine.controller.hotkeys().registered.is_empty());
            assert!(!r.engine.controller.hotkeys().grabbed);
            r.finish(1, Ok(()));
            r.event(NativeEvent::AccessibilityPollTick);
            r.event(NativeEvent::TrayAction(TrayAction::OpenGrid));
            r.press(2);
            assert_eq!(r.host.captures.len(), 1);
            assert!(r.host.placements.is_empty());
        }
    }
}
