//! Runs the app window, shortcuts and tray on one event queue.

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
use crate::languages::{Lang, resolve};
use crate::log::Sink;
use crate::login_item::LoginItemStatus;
use crate::platform::{DisplayInfo, HotkeyId, Hotkeys, NativeEvent, RegisterError};
use crate::queue::{CommandQueue, QueuedCommand};
use crate::screens::{Facts, Number, Shown, Tab, UiEvent, WindowView, describe};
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

#[derive(Default)]
pub struct Launch {
    pub languages: Vec<String>,
    pub language_choice: Option<String>,
    pub mac_version: Option<u32>,
    pub version: String,
}

pub trait EngineHost: PanelHost + WindowControl {
    fn show_window(&mut self, view: &WindowView);
    fn update_window(&mut self, view: &WindowView);
    fn hide_window(&mut self);
    fn say(&mut self, text: &str);
    fn read_login_status(&mut self);
    fn set_login_item(&mut self, on: bool);
    fn open_login_settings(&mut self);
    fn store_language(&mut self, tag: Option<&str>) -> bool;
    fn schedule_save(&mut self);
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
    launch: Launch,
    lang: Lang,
    shown: Option<Shown>,
    showing: u64,
    last_view: Option<WindowView>,
    login: Option<LoginItemStatus>,
    dirty: bool,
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
            launch: Launch::default(),
            lang: Lang::En,
            shown: None,
            showing: 0,
            last_view: None,
            login: None,
            dirty: false,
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

    pub fn with_launch(mut self, mut launch: Launch) -> Self {
        launch.language_choice = launch.language_choice.filter(|tag| !tag.trim().is_empty());
        self.launch = launch;
        self.resolve_language();
        self
    }

    pub fn start<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        host: &mut X,
        sink: &mut dyn Sink,
    ) -> HotkeySummary {
        self.log_language(sink);
        self.labels = host.read_keyboard_labels();
        self.permission_granted =
            self.platform == PlatformKind::Windows || host.is_accessibility_trusted();
        let summary = self.apply_bindings(sink);
        self.sync_tray(host);
        if !self.permission_granted {
            if !self.state.onboarding.onboarding_started {
                self.state.onboarding.onboarding_started = true;
                self.save(host);
            }
            self.show(Shown::Permission, host, sink);
            host.set_ax_polling(true);
        } else if !self.state.onboarding.onboarded {
            if self.platform == PlatformKind::Windows
                || self.state.onboarding.has_started_onboarding()
            {
                self.show(Shown::Ready, host, sink);
            } else {
                self.finish_onboarding(host);
            }
        }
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
            lang: self.lang,
            app: self.identity.display_name,
        }
    }

    fn resolve_language(&mut self) {
        self.lang = resolve(
            &self.launch.languages,
            self.launch.language_choice.as_deref(),
        );
        self.controller.set_strings(self.strings());
    }

    fn log_language(&self, sink: &mut dyn Sink) {
        sink.line(
            "language:",
            &[
                (
                    "choice",
                    self.launch
                        .language_choice
                        .as_deref()
                        .unwrap_or("system")
                        .into(),
                ),
                ("shown", self.lang.tag().into()),
            ],
        );
    }

    fn view(&self, shown: Shown) -> WindowView {
        describe(&Facts {
            strings: self.strings(),
            platform: self.platform,
            mac_version: self.launch.mac_version,
            version: &self.launch.version,
            shown,
            showing: self.showing,
            granted: self.permission_granted,
            settings: &self.state.settings,
            language_choice: self.launch.language_choice.as_deref(),
            login: self.login,
            notice: None,
            bindings: &self.state.bindings,
            unavailable: &self.unavailable,
            labels: &self.labels,
        })
    }

    fn update_window(&mut self, host: &mut impl EngineHost) {
        if let Some(shown) = self.shown {
            let view = self.view(shown);
            if self.last_view.as_ref() != Some(&view) {
                host.update_window(&view);
                self.last_view = Some(view);
            }
        }
    }

    fn save(&mut self, host: &mut impl EngineHost) {
        host.persist_state(&self.state);
        self.dirty = false;
    }

    fn flush(&mut self, host: &mut impl EngineHost) {
        if self.dirty {
            self.save(host);
        }
    }

    fn finish_onboarding(&mut self, host: &mut impl EngineHost) {
        self.state.onboarding.onboarded = true;
        self.save(host);
    }

    fn show<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        shown: Shown,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        // The grid holds Return, Esc and the arrows. A placement has
        // already released them and still gets its completion.
        self.controller.dismiss(host, DismissReason::Hide, sink);
        if self.shown == Some(Shown::Ready) && shown != Shown::Ready {
            self.finish_onboarding(host);
        }
        self.showing += 1;
        self.shown = Some(shown);
        let view = self.view(shown);
        host.show_window(&view);
        self.last_view = Some(view);
        if matches!(shown, Shown::Settings(_)) {
            host.read_login_status();
        }
    }

    fn hide(&mut self, host: &mut impl EngineHost, already_hidden: bool) {
        if self.shown == Some(Shown::Ready) {
            self.finish_onboarding(host);
        }
        self.flush(host);
        if !already_hidden {
            host.hide_window();
        }
        self.shown = None;
        self.last_view = None;
    }

    fn ui_event(&mut self, event: UiEvent, host: &mut impl EngineHost, sink: &mut dyn Sink) {
        use Shown::{Permission, Ready, Settings};
        let Some(shown) = self.shown else { return };
        match (shown, event) {
            (_, UiEvent::Closed(showing)) if showing == self.showing => self.hide(host, true),
            (_, UiEvent::Active) => {
                if matches!(shown, Settings(_)) {
                    host.read_login_status();
                }
                if self.platform == PlatformKind::Windows {
                    self.labels = host.read_keyboard_labels();
                    self.sync_tray(host);
                }
            }
            (Ready, UiEvent::Done) => self.hide(host, false),
            (Permission | Settings(Tab::General), UiEvent::OpenAccessibility)
                if !self.permission_granted =>
            {
                let prompted = self.state.onboarding.accessibility_prompted;
                if !prompted {
                    self.state.onboarding.accessibility_prompted = true;
                    self.save(host);
                }
                host.request_or_open_accessibility(prompted);
            }
            (Settings(_), UiEvent::Tab(tab)) => self.shown = Some(Settings(tab)),
            (Settings(Tab::General), UiEvent::ToggleLogin) => {
                host.set_login_item(self.login != Some(LoginItemStatus::Enabled));
            }
            (Settings(Tab::General), UiEvent::OpenLoginSettings)
                if self.login == Some(LoginItemStatus::RequiresApproval) =>
            {
                host.open_login_settings()
            }
            (Settings(Tab::General), UiEvent::PickLanguage(choice)) => {
                let tag = choice.map(Lang::tag);
                self.launch.language_choice = tag.map(str::to_owned);
                self.resolve_language();
                self.log_language(sink);
                self.sync_tray(host);
                self.update_window(host);
                if !host.store_language(tag) {
                    sink.line("language: not stored", &[]);
                }
            }
            (Settings(Tab::General), event) => self.edit_grid(event, host),
            _ => {}
        }
    }

    fn edit_grid(&mut self, event: UiEvent, host: &mut impl EngineHost) {
        let mut next = self.state.settings;
        match event {
            UiEvent::Step { number, .. } | UiEvent::SetNumber { number, .. } => {
                let field = match number {
                    Number::Columns => &mut next.grid_cols,
                    Number::Rows => &mut next.grid_rows,
                    Number::Gap if next.gaps => &mut next.gap_size,
                    Number::Gap => return,
                };
                *field = match event {
                    UiEvent::Step { up: true, .. } => field.saturating_add(1),
                    UiEvent::Step { up: false, .. } => field.saturating_sub(1),
                    UiEvent::SetNumber { value, .. } if value.is_finite() => value.round() as u32,
                    _ => return,
                };
                next = next.clamped();
            }
            UiEvent::ToggleGaps => next.gaps = !next.gaps,
            UiEvent::ResetGrid => next = Settings::default(),
            _ => return,
        }
        if next != self.state.settings {
            self.state.settings = next;
            self.controller
                .set_grid(next.grid_cols, next.grid_rows, next.effective_gap());
            self.dirty = true;
            self.update_window(host);
            host.schedule_save();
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

    fn refresh_permission<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        let trusted = host.is_accessibility_trusted();
        if self.permission_granted != trusted {
            self.permission_granted = trusted;
            host.set_ax_polling(!trusted);
            self.apply_bindings(sink);
            if trusted {
                if !self.state.onboarding.onboarded {
                    self.show(Shown::Ready, host, sink);
                }
                if self.shown.is_some() {
                    let strings = self.strings();
                    host.say(&format!(
                        "{}\n{}",
                        strings.onboarding_granted(),
                        strings.ready_title()
                    ));
                }
                if self.shown == Some(Shown::Permission) {
                    self.hide(host, false);
                }
            }
        }
    }

    fn recover_if_permission_lost<X: EngineHost<Panel = P, Target = T>>(
        &mut self,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        if self.platform == PlatformKind::Mac && self.permission_granted {
            self.refresh_permission(host, sink);
            if !self.permission_granted {
                self.sync_tray(host);
                self.show(Shown::Permission, host, sink);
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
            NativeEvent::Ui(event) => self.ui_event(event, host, sink),
            NativeEvent::LoginStatus(status) => self.login = Some(status),
            NativeEvent::SaveDue => self.flush(host),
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
                // Polling already runs for the entire untrusted interval.
                self.show(Shown::Permission, host, sink);
            }
            NativeEvent::TrayAction(TrayAction::Settings) => {
                self.show(Shown::Settings(Tab::General), host, sink);
            }
            NativeEvent::TrayAction(TrayAction::About) => {
                self.show(Shown::Settings(Tab::About), host, sink);
            }
            NativeEvent::TrayAction(TrayAction::OpenGrid) if self.permission_granted => {
                self.queue.push(QueuedCommand::Summon {
                    pressed: None,
                    from_tray: true,
                });
            }
            NativeEvent::TrayAction(TrayAction::Quit) | NativeEvent::QuitRequested => {
                self.quitting = true;
                self.flush(host);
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
            NativeEvent::TrayAction(_) => {}
            _ => self.controller.on_event(event, host, sink),
        }
        self.drain_queue(host, now, sink);
        self.update_window(host);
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
    use crate::login_item::LoginItemStatus;
    use crate::mods::Mods;
    use crate::platform::{Direction, HotkeyId, OverlayKey, Rect, RegisterError};
    use crate::screens::{GeneralView, Number, Pane, Screen, Shown, Tab, UiEvent};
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
        calls: Vec<&'static str>,
        window: Option<WindowView>,
        said: Vec<String>,
        login_requests: Vec<bool>,
        language_writes: Vec<Option<String>>,
        refuse_language: bool,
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
            self.calls.push("close grid");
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
        fn show_window(&mut self, view: &WindowView) {
            self.calls.push("show");
            self.window = Some(view.clone());
        }
        fn update_window(&mut self, view: &WindowView) {
            self.calls.push("update");
            self.window = Some(view.clone());
        }
        fn hide_window(&mut self) {
            self.calls.push("hide");
            self.window = None;
        }
        fn say(&mut self, text: &str) {
            self.calls.push("say");
            self.said.push(text.into());
        }
        fn read_login_status(&mut self) {
            self.calls.push("read login");
        }
        fn set_login_item(&mut self, on: bool) {
            self.calls.push("set login");
            self.login_requests.push(on);
        }
        fn open_login_settings(&mut self) {
            self.calls.push("open login");
        }
        fn store_language(&mut self, tag: Option<&str>) -> bool {
            self.calls.push("language");
            self.language_writes.push(tag.map(str::to_owned));
            !self.refuse_language
        }
        fn schedule_save(&mut self) {
            self.calls.push("schedule");
        }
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
            self.calls.push("accessibility");
            self.prompts.push(already_prompted);
            self.trusted
        }
        fn read_keyboard_labels(&mut self) -> HashMap<u64, String> {
            self.steps.push("labels");
            self.labels.clone()
        }
        fn persist_state(&mut self, state: &AppState) {
            self.calls.push("save");
            self.saved.push(state.clone());
        }
        fn request_quit(&mut self, reason: &'static str) {
            self.calls.push("quit");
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

        fn settings(platform: PlatformKind) -> Self {
            let mut r = Self::new(platform);
            r.engine.state.onboarding.onboarded = true;
            r.start();
            r.tray(TrayAction::Settings);
            r
        }

        fn tray(&mut self, action: TrayAction) {
            self.event(NativeEvent::TrayAction(action));
        }

        fn ui(&mut self, event: UiEvent) {
            self.event(NativeEvent::Ui(event));
        }

        fn step(&mut self, number: Number, up: bool) {
            self.ui(UiEvent::Step { number, up });
        }

        fn close(&mut self) {
            let showing = self.host.window.take().expect("window to close").showing;
            self.ui(UiEvent::Closed(showing));
        }

        fn shown(&self) -> Option<Shown> {
            Some(match &self.host.window.as_ref()?.screen {
                Screen::Permission(_) => Shown::Permission,
                Screen::Ready(_) => Shown::Ready,
                Screen::Settings(view) => Shown::Settings(match view.pane {
                    Pane::General(_) => Tab::General,
                    Pane::About(_) => Tab::About,
                }),
            })
        }

        fn general(&self) -> &GeneralView {
            if let Some(Screen::Settings(settings)) = self.host.window.as_ref().map(|w| &w.screen)
                && let Pane::General(view) = &settings.pane
            {
                return view;
            }
            panic!("expected General, got {:?}", self.shown())
        }
    }

    #[test]
    fn an_existing_mac_grant_starts_silently_unless_ready_is_owed() {
        let mut r = Rig::new(Mac);
        assert_eq!(r.start().registered, 11);
        assert_eq!(r.host.calls, ["save"]);
        assert!(r.host.saved[0].onboarding.onboarded);
        assert_eq!(r.shown(), None);

        for prompted in [false, true] {
            let mut r = Rig::new(Mac);
            r.engine.state.onboarding.onboarding_started = !prompted;
            r.engine.state.onboarding.accessibility_prompted = prompted;
            r.start();
            assert_eq!(r.shown(), Some(Shown::Ready));
            assert_eq!(r.host.calls, ["show"]);
            assert!(!r.engine.state.onboarding.onboarded);
        }
    }

    #[test]
    fn settings_and_about_work_without_permission() {
        let mut r = Rig::new(Mac);
        r.host.trusted = false;
        r.engine.state.settings.grid_cols = 4;
        r.engine.state.settings.grid_rows = 3;
        r.engine = r.engine.with_launch(Launch {
            mac_version: Some(14),
            version: "0.0.0 (abcdef0)".into(),
            ..Launch::default()
        });
        r.start();
        r.host.calls.clear();
        r.tray(TrayAction::Settings);
        assert_eq!(r.shown(), Some(Shown::Settings(Tab::General)));
        assert_eq!(r.host.calls, ["show", "read login"]);
        assert_eq!(r.general().columns.value, 4);
        assert_eq!(r.general().rows.value, 3);
        assert_eq!(r.general().open_grid.name, "⌃⌥⇧G");
        assert!(r.engine.controller.hotkeys().registered.is_empty());
        r.event(NativeEvent::LoginStatus(LoginItemStatus::RequiresApproval));
        assert_eq!(
            r.general().login.link,
            Some(r.engine.strings().general_open_login_items_mac13())
        );
        r.ui(UiEvent::OpenAccessibility);
        assert_eq!(r.host.prompts, [false]);
        r.host.calls.clear();
        r.tray(TrayAction::About);
        assert_eq!(r.host.calls, ["show", "read login"]);
        assert_eq!(r.shown(), Some(Shown::Settings(Tab::About)));
        let Screen::Settings(settings) = &r.host.window.as_ref().unwrap().screen else {
            unreachable!()
        };
        let Pane::About(view) = &settings.pane else {
            unreachable!()
        };
        assert_eq!(view.version.as_deref(), Some("Version 0.0.0 (abcdef0)"));
        r.ui(UiEvent::Tab(Tab::General));
        assert_eq!(r.shown(), Some(Shown::Settings(Tab::General)));
        assert_eq!(r.host.calls, ["show", "read login", "update"]);
    }

    #[test]
    fn ready_retires_once_on_done_close_or_replacement_but_not_quit() {
        for platform in [Windows, Mac] {
            for action in ["done", "close", "settings", "quit"] {
                let mut r = Rig::new(platform);
                r.engine.state.onboarding.onboarding_started = platform == Mac;
                assert_eq!(r.start().registered, 11);
                assert_eq!(r.shown(), Some(Shown::Ready));
                assert_eq!(r.host.calls, ["show"]);
                assert_eq!(r.tray_entry(TrayAction::EnableAccessibility), None);
                assert!(!r.engine.state.onboarding.onboarded);
                match action {
                    "done" => {
                        r.ui(UiEvent::Done);
                        r.ui(UiEvent::Done);
                        assert_eq!(r.host.calls, ["show", "save", "hide"]);
                        assert_eq!(r.shown(), None);
                        if platform == Mac {
                            r.host.trusted = false;
                            r.event(NativeEvent::TrayClicked);
                            r.host.trusted = true;
                            r.event(NativeEvent::AccessibilityPollTick);
                            assert_eq!(r.shown(), None);
                        }
                    }
                    "close" => {
                        r.close();
                        assert_eq!(r.host.calls, ["show", "save"]);
                    }
                    "settings" => {
                        r.tray(TrayAction::Settings);
                        assert_eq!(r.shown(), Some(Shown::Settings(Tab::General)));
                        assert_eq!(r.host.saved.len(), 1);
                        r.close();
                    }
                    _ => {
                        r.event(NativeEvent::QuitRequested);
                        assert!(!r.engine.state.onboarding.onboarded);
                        assert!(r.host.saved.is_empty());
                        continue;
                    }
                }
                assert_eq!(r.host.saved.len(), 1);
                assert!(r.host.saved[0].onboarding.onboarded);
                let mut next = Rig::new(platform);
                next.engine.state = r.host.saved.remove(0);
                next.start();
                assert_eq!(next.shown(), None);
                assert!(next.host.calls.is_empty());
            }
        }
    }

    #[test]
    fn closing_permission_still_owes_ready_and_remembers_the_prompt() {
        let mut r = Rig::new(Mac);
        r.host.trusted = false;
        r.start();
        r.ui(UiEvent::OpenAccessibility);
        assert_eq!(r.host.prompts, [false]);
        r.close();
        assert!(!r.engine.state.onboarding.onboarded);
        assert_eq!(r.host.polling, [true]);
        let mut next = Rig::new(Mac);
        next.host.trusted = false;
        next.engine.state = r.host.saved.last().unwrap().clone();
        next.start();
        next.ui(UiEvent::OpenAccessibility);
        assert_eq!(next.host.prompts, [true]);
        assert!(next.host.saved.is_empty());
        for mut r in [r, next] {
            r.host.trusted = true;
            r.event(NativeEvent::AccessibilityPollTick);
            assert_eq!(r.shown(), Some(Shown::Ready));
            assert_eq!(r.host.calls.iter().filter(|s| **s == "show").count(), 2);
        }
    }

    #[test]
    fn a_late_close_never_touches_the_next_screen() {
        for action in [
            None,
            Some(TrayAction::Settings),
            Some(TrayAction::EnableAccessibility),
        ] {
            let mut r = Rig::new(Mac);
            r.host.trusted = false;
            r.start();
            assert_eq!(r.shown(), Some(Shown::Permission));
            let old = r.host.window.as_ref().unwrap().showing;
            let expected = if let Some(action) = action {
                r.tray(action);
                if action == TrayAction::Settings {
                    Shown::Settings(Tab::General)
                } else {
                    Shown::Permission
                }
            } else {
                r.host.trusted = true;
                r.event(NativeEvent::AccessibilityPollTick);
                Shown::Ready
            };
            assert_ne!(old, r.host.window.as_ref().unwrap().showing);
            r.host.calls.clear();
            r.ui(UiEvent::Closed(old));
            assert!(r.host.calls.is_empty());
            assert_eq!(r.shown(), Some(expected));
            assert!(!r.engine.state.onboarding.onboarded);
            match expected {
                Shown::Ready => r.ui(UiEvent::Done),
                Shown::Permission => r.ui(UiEvent::OpenAccessibility),
                Shown::Settings(_) => r.step(Number::Columns, true),
            }
            assert!(!r.host.calls.is_empty());
        }
    }

    #[test]
    fn a_press_after_closing_does_nothing() {
        use crate::recovery::NoticeAction;
        use Shown::*;
        let general = Settings(Tab::General);
        let about = Settings(Tab::About);
        for screen in [general, about, Permission, Ready] {
            let mut r = Rig::new(Mac);
            r.host.trusted = screen == Ready;
            r.engine.state.settings.grid_cols = 8;
            r.engine.state.onboarding.onboarding_started = true;
            r.start();
            if let Settings(tab) = screen {
                r.tray(if tab == Tab::General {
                    TrayAction::Settings
                } else {
                    TrayAction::About
                });
            }
            assert_eq!(r.shown(), Some(screen));
            r.event(NativeEvent::LoginStatus(LoginItemStatus::RequiresApproval));
            let showing = r.host.window.as_ref().unwrap().showing;
            for closed in [false, true] {
                if closed {
                    r.close();
                }
                let state = r.engine.state.clone();
                let window = r.host.window.clone();
                let tray = r.host.tray.clone();
                r.host.calls.clear();
                r.host.steps.clear();
                for (event, belongs) in [
                    (UiEvent::Tab(Tab::About), matches!(screen, Settings(_))),
                    (
                        UiEvent::Step {
                            number: Number::Columns,
                            up: true,
                        },
                        screen == general,
                    ),
                    (
                        UiEvent::SetNumber {
                            number: Number::Rows,
                            value: 4.,
                        },
                        screen == general,
                    ),
                    (UiEvent::ToggleGaps, screen == general),
                    (UiEvent::ResetGrid, screen == general),
                    (UiEvent::PickLanguage(Some(Lang::ZhHans)), screen == general),
                    (UiEvent::ToggleLogin, screen == general),
                    (UiEvent::OpenLoginSettings, screen == general),
                    (
                        UiEvent::OpenAccessibility,
                        screen == general || screen == Permission,
                    ),
                    (UiEvent::Done, screen == Ready),
                    (UiEvent::Notice(NoticeAction::TryAgain), false),
                    (UiEvent::Closed(showing), true),
                    (UiEvent::Active, matches!(screen, Settings(_))),
                ] {
                    if closed || !belongs {
                        r.ui(event);
                        assert!(
                            r.host.calls.is_empty(),
                            "{event:?} on {:?}, closed={closed}",
                            screen
                        );
                        assert!(r.host.steps.is_empty());
                        assert_eq!(r.engine.state, state);
                        assert_eq!(r.host.window, window);
                        assert_eq!(r.host.tray, tray);
                    }
                }
                r.event(NativeEvent::SaveDue);
                assert!(r.host.calls.is_empty());
            }
        }
    }

    #[test]
    fn two_quick_steps_count_twice() {
        let mut r = Rig::settings(Mac);
        r.step(Number::Columns, true);
        r.step(Number::Columns, true);
        assert_eq!(r.engine.state.settings.grid_cols, 8);
        assert_eq!(r.general().columns.value, 8);
        r.step(Number::Rows, false);
        r.ui(UiEvent::ToggleGaps);
        r.ui(UiEvent::SetNumber {
            number: Number::Gap,
            value: 20.,
        });
        r.press(0);
        assert_eq!(r.host.grids, [(8, 5)]);
        assert_eq!(r.engine.controller.config().gap, 20.);
        r.event(NativeEvent::ClickAway);
        r.press(1);
        assert_eq!(r.host.placements[0].2, WinRect::new(20., 60., 570., 760.));
    }

    #[test]
    fn each_number_changes_alone_and_stops_at_both_limits() {
        for (number, down, up, min, max) in [
            (Number::Columns, 5, 7, 2, 12),
            (Number::Rows, 5, 7, 2, 12),
            (Number::Gap, 7, 9, 0, 64),
        ] {
            let mut r = Rig::settings(Windows);
            r.ui(UiEvent::ToggleGaps);
            let expected = |n| {
                let base = Settings {
                    gaps: true,
                    ..Settings::default()
                };
                match number {
                    Number::Columns => Settings {
                        grid_cols: n,
                        ..base
                    },
                    Number::Rows => Settings {
                        grid_rows: n,
                        ..base
                    },
                    Number::Gap => Settings {
                        gap_size: n,
                        ..base
                    },
                }
            };
            for (event, n) in [
                (UiEvent::Step { number, up: false }, down),
                (
                    UiEvent::SetNumber {
                        number,
                        value: f64::from(up) - 0.5,
                    },
                    up,
                ),
                (
                    UiEvent::SetNumber {
                        number,
                        value: -100.,
                    },
                    min,
                ),
                (UiEvent::Step { number, up: false }, min),
                (UiEvent::Step { number, up: true }, min + 1),
                (
                    UiEvent::SetNumber {
                        number,
                        value: 1000.,
                    },
                    max,
                ),
                (UiEvent::Step { number, up: true }, max),
                (UiEvent::Step { number, up: false }, max - 1),
            ] {
                r.ui(event);
                assert_eq!(r.engine.state.settings, expected(n), "{event:?}");
            }
            r.host.calls.clear();
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                r.ui(UiEvent::SetNumber { number, value });
            }
            assert_eq!(r.engine.state.settings, expected(max - 1));
            assert!(r.host.calls.is_empty());
            r.event(NativeEvent::SaveDue);
            assert_eq!(r.host.saved[0].settings, expected(max - 1));
        }
    }

    #[test]
    fn toggling_keeps_the_size_and_reset_only_restores_grid_and_gaps() {
        let mut r = Rig::settings(Mac);
        r.engine
            .state
            .regions
            .push(CustomRegion::new("1".into(), "Half".into(), 2, 1, 0, 0, 0, 0).unwrap());
        r.ui(UiEvent::PickLanguage(Some(Lang::ZhHant)));
        let original = r.engine.state.clone();
        r.step(Number::Columns, true);
        r.step(Number::Rows, false);
        r.ui(UiEvent::ToggleGaps);
        r.ui(UiEvent::SetNumber {
            number: Number::Gap,
            value: 12.,
        });
        r.ui(UiEvent::ToggleGaps);
        assert_eq!(
            r.engine.state.settings,
            Settings {
                grid_cols: 7,
                grid_rows: 5,
                gaps: false,
                gap_size: 12
            }
        );
        assert_eq!(r.general().preview.gap, 0);
        r.step(Number::Gap, true);
        r.ui(UiEvent::SetNumber {
            number: Number::Gap,
            value: 10.,
        });
        r.ui(UiEvent::ToggleGaps);
        assert_eq!(r.general().preview.gap, 12);
        r.ui(UiEvent::ResetGrid);
        assert_eq!(r.engine.state, original);
        assert_eq!(r.host.window.unwrap().lang, Lang::ZhHant);
        assert_eq!(r.engine.controller.config().gap, 0.);
    }

    #[test]
    fn quick_changes_save_once() {
        let mut r = Rig::settings(Windows);
        for _ in 0..5 {
            r.step(Number::Columns, true);
        }
        assert!(r.host.saved.is_empty());
        assert_eq!(r.host.calls.iter().filter(|s| **s == "schedule").count(), 5);
        r.event(NativeEvent::SaveDue);
        r.event(NativeEvent::SaveDue);
        r.close();
        assert_eq!(r.host.saved, [r.engine.state.clone()]);
        assert_eq!(r.host.saved[0].settings.grid_cols, 11);
    }

    #[test]
    fn quit_saves_first() {
        for quit in [
            NativeEvent::QuitRequested,
            NativeEvent::TrayAction(TrayAction::Quit),
        ] {
            let mut r = Rig::settings(Mac);
            r.step(Number::Rows, false);
            r.event(quit);
            assert!(r.host.calls.ends_with(&["save", "quit"]));
            assert_eq!(r.host.saved[0].settings.grid_rows, 5);
        }
    }

    #[test]
    fn hiding_saves_first() {
        let mut r = Rig::settings(Windows);
        r.step(Number::Rows, true);
        assert_eq!(r.engine.state.settings.grid_rows, 7);
        assert_eq!(r.general().rows.value, 7);
        assert!(r.host.saved.is_empty());
        r.close();
        assert_eq!(r.host.saved, [r.engine.state.clone()]);
        r.event(NativeEvent::SaveDue);
        r.event(NativeEvent::QuitRequested);
        assert_eq!(r.host.saved.len(), 1);
    }

    #[test]
    fn state_then_screen_then_disk() {
        let mut r = Rig::new(Mac);
        r.host.trusted = false;
        r.start();
        assert_eq!(r.host.calls, ["save", "show"]);
        assert!(r.host.saved[0].onboarding.onboarding_started);
        r.ui(UiEvent::OpenAccessibility);
        assert!(r.host.calls.ends_with(&["save", "accessibility"]));
        assert!(r.host.saved[1].onboarding.accessibility_prompted);
        r.tray(TrayAction::Settings);
        r.host.calls.clear();
        r.ui(UiEvent::SetNumber {
            number: Number::Columns,
            value: 9.,
        });
        assert_eq!(r.general().columns.value, 9);
        assert_eq!(r.host.calls, ["update", "schedule"]);
        r.event(NativeEvent::SaveDue);
        assert_eq!(r.host.calls, ["update", "schedule", "save"]);
        assert_eq!(r.host.saved[2].settings.grid_cols, 9);
        r.ui(UiEvent::PickLanguage(Some(Lang::ZhHant)));
        assert!(r.host.calls.ends_with(&["update", "language"]));
    }

    #[test]
    fn a_grant_is_announced() {
        for onboarded in [false, true] {
            for before in [
                Some(Shown::Permission),
                Some(Shown::Settings(Tab::General)),
                None,
            ] {
                let mut r = Rig::new(Mac);
                r.host.trusted = false;
                r.engine.state.onboarding.onboarded = onboarded;
                r.engine = r.engine.with_launch(Launch {
                    languages: vec!["zh-TW".into()],
                    ..Launch::default()
                });
                r.start();
                assert_eq!(r.shown(), Some(Shown::Permission));
                match before {
                    Some(Shown::Settings(_)) => r.tray(TrayAction::Settings),
                    None => r.close(),
                    _ => {}
                }
                r.host.calls.clear();
                r.host.trusted = true;
                r.event(NativeEvent::AccessibilityPollTick);
                r.event(NativeEvent::AccessibilityPollTick);
                if onboarded && before.is_none() {
                    assert!(r.host.said.is_empty());
                    assert!(r.host.calls.is_empty());
                    continue;
                }
                assert_eq!(r.host.said, ["已授權\nOrthantDev 已就緒"]);
                if !onboarded {
                    assert_eq!(r.shown(), Some(Shown::Ready));
                    assert_eq!(r.host.calls, ["show", "say"]);
                } else if before == Some(Shown::Permission) {
                    assert_eq!(r.host.calls, ["say", "hide"]);
                    assert_eq!(r.shown(), None);
                } else {
                    assert_eq!(r.shown(), before);
                    assert!(r.general().accessibility.as_ref().unwrap().granted);
                }
            }
        }
    }

    #[test]
    fn every_loss_shows_permission() {
        for signal in ["summon", "direct", "overlay-place", "direct-place"] {
            for lost in [true, false] {
                let mut r = Rig::new(Mac);
                r.start();
                let resets = r.engine.controller.hotkeys().resets;
                r.host.trusted = !lost;
                r.host.calls.clear();
                match signal {
                    "summon" | "direct" => {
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
                assert_eq!(r.shown(), lost.then_some(Shown::Permission), "{signal}");
                assert_eq!(
                    r.host.calls.iter().filter(|s| **s == "show").count(),
                    usize::from(lost)
                );
                assert_eq!(
                    r.engine.controller.hotkeys().resets,
                    resets + usize::from(lost)
                );
            }
        }
    }

    #[test]
    fn a_grant_on_a_tray_click_counts() {
        for onboarded in [false, true] {
            let mut r = Rig::new(Mac);
            r.engine.state.onboarding.onboarded = onboarded;
            r.host.trusted = false;
            r.start();
            r.host.trusted = true;
            r.event(NativeEvent::TrayClicked);
            assert_eq!(r.host.said, ["Permission granted\nOrthantDev is ready"]);
            assert_eq!(r.shown(), (!onboarded).then_some(Shown::Ready));
            assert!(r.host.steps.ends_with(&["sync", "show"]));
            assert_eq!(r.host.polling, [true, false]);
            assert_eq!(r.engine.controller.hotkeys().registered.len(), 11);
            r.host.calls.clear();
            r.event(NativeEvent::AccessibilityPollTick);
            assert!(r.host.calls.is_empty());
            r.host.trusted = false;
            r.event(NativeEvent::TrayClicked);
            assert!(r.host.calls.is_empty());
            assert_eq!(r.host.polling.last(), Some(&true));
            assert!(r.engine.controller.hotkeys().registered.is_empty());
        }
    }

    #[test]
    fn coming_back_reads_the_login_status() {
        for platform in [Mac, Windows] {
            let mut r = Rig::settings(platform);
            assert_eq!(r.host.calls, ["show", "read login"]);
            r.event(NativeEvent::LoginStatus(LoginItemStatus::RequiresApproval));
            assert!(r.general().login.link.is_some());
            r.ui(UiEvent::OpenLoginSettings);
            assert_eq!(r.host.calls.last(), Some(&"open login"));
            r.host.calls.clear();
            r.host.labels.insert(0x67, "Y".into());
            r.ui(UiEvent::Active);
            assert_eq!(r.host.calls[0], "read login");
            if platform == Windows {
                assert_eq!(r.general().open_grid.name, "Win+Alt+Shift+Y");
                assert_eq!(
                    r.tray_entry(TrayAction::OpenGrid),
                    Some(("Open Grid\tWin+Alt+Shift+Y", true))
                );
            }
            r.event(NativeEvent::LoginStatus(LoginItemStatus::Enabled));
            assert!(r.general().login.check.on);
            assert!(r.general().login.link.is_none());
            r.tray(TrayAction::About);
            r.ui(UiEvent::Active);
            assert!(
                r.host
                    .calls
                    .ends_with(&["show", "read login", "read login"])
            );
            r.close();
            r.host.calls.clear();
            r.host.steps.clear();
            r.ui(UiEvent::Active);
            assert!(r.host.calls.is_empty());
            assert!(r.host.steps.is_empty());
        }
        let mut r = Rig::new(Windows);
        r.start();
        r.host.labels.insert(0x67, "X".into());
        r.ui(UiEvent::Active);
        assert_eq!(r.host.calls, ["show", "update"]);
        let Screen::Ready(view) = &r.host.window.unwrap().screen else {
            unreachable!()
        };
        assert_eq!(view.grid.chords[0].name, "Win+Alt+Shift+X");
    }

    #[test]
    fn two_login_clicks_use_the_same_system_answer() {
        let mut r = Rig::settings(Mac);
        for status in [LoginItemStatus::Disabled, LoginItemStatus::Enabled] {
            r.event(NativeEvent::LoginStatus(status));
            r.ui(UiEvent::ToggleLogin);
            r.ui(UiEvent::ToggleLogin);
            assert_eq!(
                r.host.login_requests.len(),
                if status == LoginItemStatus::Enabled {
                    4
                } else {
                    2
                }
            );
            assert_eq!(
                r.general().login.check.on,
                status == LoginItemStatus::Enabled
            );
        }
        assert_eq!(r.host.login_requests, [true, true, false, false]);
    }

    #[test]
    fn opening_our_window_closes_the_grid() {
        for action in [
            TrayAction::Settings,
            TrayAction::About,
            TrayAction::EnableAccessibility,
        ] {
            let mut r = Rig::new(Mac);
            r.start();
            r.press(0);
            if action == TrayAction::EnableAccessibility {
                r.host.trusted = false;
                r.event(NativeEvent::TrayClicked);
            }
            r.host.calls.clear();
            r.tray(action);
            assert!(r.host.calls.starts_with(&["close grid", "show"]));
            assert!(!r.engine.controller.hotkeys().grabbed);
            assert!(r.host.prompts.is_empty());
        }
        let mut r = Rig::new(Mac);
        r.engine.state.onboarding.onboarding_started = true;
        r.start();
        r.press(0);
        r.host.trusted = false;
        r.event(NativeEvent::TrayClicked);
        r.host.calls.clear();
        r.host.trusted = true;
        r.event(NativeEvent::AccessibilityPollTick);
        assert_eq!(r.host.calls, ["close grid", "show", "say"]);
        for overlay in [false, true] {
            let mut r = Rig::new(Mac);
            r.start();
            if overlay {
                r.overlay_commit();
            } else {
                r.press(1);
            }
            r.tray(TrayAction::Settings);
            assert_eq!(r.shown(), Some(Shown::Settings(Tab::General)));
            r.complete(1, FAILED);
            assert_eq!(r.host.beeps, 1);
            r.press(2);
            assert_eq!(r.host.placements.len(), 2);
        }
    }

    #[test]
    fn an_unchanged_window_is_not_updated() {
        let mut r = Rig::new(Mac);
        r.host.trusted = false;
        r.start();
        r.event(NativeEvent::AccessibilityPollTick);
        r.event(NativeEvent::KeyboardLayoutChanged);
        assert_eq!(r.host.calls, ["save", "show"]);
        r.tray(TrayAction::Settings);
        r.host.calls.clear();
        r.event(NativeEvent::KeyboardLayoutChanged);
        r.ui(UiEvent::Tab(Tab::General));
        r.event(NativeEvent::LoginStatus(LoginItemStatus::Disabled));
        assert!(r.host.calls.is_empty());
        r.host.labels.insert(hid::G.into(), "X".into());
        r.event(NativeEvent::KeyboardLayoutChanged);
        assert_eq!(r.host.calls, ["update"]);
        assert_eq!(r.general().open_grid.name, "⌃⌥⇧X");
    }

    #[test]
    fn the_first_tray_and_grid_use_the_launch_language() {
        for (platform, locale, granted, lang, labels) in [
            (
                Mac,
                "en-US",
                false,
                Lang::En,
                vec![
                    "Enable Accessibility…",
                    "Open Grid",
                    "Settings…",
                    "About OrthantDev",
                    "Quit OrthantDev",
                ],
            ),
            (
                Mac,
                "zh-TW",
                false,
                Lang::ZhHant,
                vec![
                    "啟用輔助使用⋯",
                    "開啟格線",
                    "設定⋯",
                    "關於 OrthantDev",
                    "結束 OrthantDev",
                ],
            ),
            (
                Mac,
                "zh-CN",
                true,
                Lang::ZhHans,
                vec![
                    "打开网格   ⌃⌥⇧G",
                    "设置…",
                    "关于 OrthantDev",
                    "退出 OrthantDev",
                ],
            ),
            (
                Windows,
                "zh-Hant-TW",
                true,
                Lang::ZhHant,
                vec![
                    "開啟格線\tWin+Alt+Shift+G",
                    "設定⋯",
                    "關於 OrthantDev",
                    "結束 OrthantDev",
                ],
            ),
        ] {
            let mut r = Rig::new(platform);
            assert_eq!(r.engine.strings().lang, Lang::En);
            assert!(r.engine.launch.language_choice.is_none());
            r.engine = r.engine.with_launch(Launch {
                languages: vec![locale.into()],
                ..Launch::default()
            });
            r.host.trusted = granted;
            r.start();
            assert_eq!(r.engine.strings().lang, lang);
            assert!(r.logged(&format!("language: choice=system shown={}", lang.tag())));
            let actual: Vec<_> = r
                .host
                .tray
                .iter()
                .filter_map(|entry| match entry {
                    TrayEntry::Item {
                        label,
                        enabled,
                        action,
                    } => {
                        assert_eq!(*enabled, granted || *action != TrayAction::OpenGrid);
                        Some(label.as_str())
                    }
                    TrayEntry::Separator => None,
                })
                .collect();
            assert_eq!(actual, labels);
            assert!(matches!(
                r.host.tray.as_slice(),
                [
                    ..,
                    TrayEntry::Separator,
                    TrayEntry::Item {
                        action: TrayAction::Quit,
                        ..
                    }
                ]
            ));
            assert_eq!(
                crate::tray::tray_tooltip(r.engine.identity, platform, None, r.engine.strings())
                    .as_deref(),
                Some("OrthantDev")
            );
            if !granted {
                r.host.trusted = true;
                r.event(NativeEvent::AccessibilityPollTick);
            }
            r.press(0);
            assert_eq!(
                r.engine
                    .controller
                    .session()
                    .unwrap()
                    .borrow()
                    .strings()
                    .lang,
                lang
            );
        }
    }

    #[test]
    fn launch_keeps_a_whole_choice_and_treats_blank_as_system() {
        for (stored, choice, system, shown) in [
            ("zh-Hant-HK", Some("zh-Hant-HK"), "en", Lang::ZhHantHk),
            ("ja", Some("ja"), "zh-TW", Lang::ZhHant),
            ("ja", Some("ja"), "en", Lang::En),
            ("", None, "zh-CN", Lang::ZhHans),
            ("   ", None, "zh-CN", Lang::ZhHans),
            ("\t", None, "zh-CN", Lang::ZhHans),
        ] {
            let mut r = Rig::new(Windows);
            r.engine = r.engine.with_launch(Launch {
                languages: vec![system.into()],
                language_choice: Some(stored.into()),
                ..Launch::default()
            });
            r.start();
            assert_eq!(r.engine.strings().lang, shown);
            assert_eq!(r.engine.launch.language_choice.as_deref(), choice);
            assert!(r.host.language_writes.is_empty());
            assert_eq!(r.host.window.as_ref().unwrap().lang, shown);
        }
    }

    #[test]
    fn a_language_change_reaches_everything() {
        let mut r = Rig::new(Windows);
        let grid = &mut r.engine.state.bindings[0];
        grid.chord = KeyChord::us(0x0007_002C, grid.chord.unwrap().mods);
        r.start();
        r.tray(TrayAction::Settings);
        r.ui(UiEvent::PickLanguage(Some(Lang::ZhHans)));
        assert_eq!(r.host.language_writes, [Some("zh-Hans".into())]);
        assert_eq!(r.general().open_grid.name, "Win+Alt+Shift+空格键");
        assert_eq!(
            r.tray_entry(TrayAction::OpenGrid),
            Some(("打开网格\tWin+Alt+Shift+空格键", true))
        );
        assert_eq!(r.tray_entry(TrayAction::Settings), Some(("设置…", true)));
        assert_eq!(r.host.window.as_ref().unwrap().lang, Lang::ZhHans);
        assert!(r.logged("language: choice=zh-Hans shown=zh-Hans"));
        r.press(0);
        assert_eq!(
            r.engine
                .controller
                .session()
                .unwrap()
                .borrow()
                .strings()
                .lang,
            Lang::ZhHans
        );
    }

    #[test]
    fn a_failed_write_keeps_the_language_until_quit() {
        let mut r = Rig::settings(Mac);
        r.host.refuse_language = true;
        r.ui(UiEvent::PickLanguage(Some(Lang::ZhHant)));
        assert_eq!(r.host.language_writes, [Some("zh-Hant".into())]);
        assert_eq!(r.tray_entry(TrayAction::Settings), Some(("設定⋯", true)));
        assert_eq!(r.host.window.as_ref().unwrap().lang, Lang::ZhHant);
        assert!(
            r.general()
                .languages
                .iter()
                .any(|entry| entry.chosen && entry.choice == Some(Lang::ZhHant))
        );
        r.press(0);
        assert_eq!(
            r.engine
                .controller
                .session()
                .unwrap()
                .borrow()
                .strings()
                .lang,
            Lang::ZhHant
        );
    }

    #[test]
    fn quick_language_picks_keep_the_last_then_system_reuses_launch_languages() {
        for (locale, picked, system, settings) in [
            ("en-US", Lang::ZhHant, Lang::En, "Settings…"),
            ("zh-HK", Lang::ZhHantHk, Lang::ZhHantHk, "設定⋯"),
        ] {
            let mut r = Rig::new(Mac);
            r.engine = r.engine.with_launch(Launch {
                languages: vec![locale.into()],
                ..Launch::default()
            });
            r.start();
            r.tray(TrayAction::Settings);
            r.ui(UiEvent::PickLanguage(Some(Lang::ZhHans)));
            r.ui(UiEvent::PickLanguage(Some(Lang::ZhHant)));
            assert_eq!(
                r.host.language_writes,
                [Some("zh-Hans".into()), Some("zh-Hant".into())]
            );
            assert_eq!(r.host.window.as_ref().unwrap().lang, picked);
            r.press(0);
            assert_eq!(
                r.engine
                    .controller
                    .session()
                    .unwrap()
                    .borrow()
                    .strings()
                    .lang,
                picked
            );
            r.event(NativeEvent::ClickAway);
            r.ui(UiEvent::PickLanguage(None));
            assert_eq!(r.host.language_writes.last(), Some(&None));
            assert!(r.general().languages[0].chosen);
            assert_eq!(r.host.window.as_ref().unwrap().lang, system);
            assert_eq!(r.tray_entry(TrayAction::Settings), Some((settings, true)));
            r.press(0);
            assert_eq!(
                r.engine
                    .controller
                    .session()
                    .unwrap()
                    .borrow()
                    .strings()
                    .lang,
                system
            );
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
        assert_eq!(
            r.engine.state.onboarding,
            OnboardingState {
                onboarding_started: true,
                ..OnboardingState::default()
            }
        );
        assert_eq!(r.host.saved, [r.engine.state.clone()]);
        assert_eq!(r.shown(), Some(Shown::Permission));
        assert!(r.host.prompts.is_empty());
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
        assert_eq!(r.shown(), Some(Shown::Permission));
        assert!(r.host.prompts.is_empty());
        assert_eq!(r.host.saved.len(), 1);
        r.ui(UiEvent::OpenAccessibility);
        r.ui(UiEvent::OpenAccessibility);
        assert_eq!(r.host.prompts, [false, true]);
        assert_eq!(r.host.saved.len(), 2);
        assert_eq!(
            r.host.saved[1].onboarding,
            OnboardingState {
                onboarding_started: true,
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
        assert_eq!(r.engine.state, *r.host.saved.last().unwrap());
        assert_eq!(r.shown(), Some(Shown::Ready));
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
