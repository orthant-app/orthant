use super::*;
use crate::ui::{
    testing::{Events, Probe, TestWindow},
    theme::{Theme, color},
};
use gpui::{FocusHandle, PlatformInput, point, px};
use orthant_core::{
    bindings::{Binding, default_bindings},
    commands::CommandRef,
    identity::{HotkeyProfile, PlatformKind},
    languages::Lang::{self, En},
    login_item::LoginItemStatus::Enabled,
    screens::*,
    settings::Settings,
    strings::Strings,
};
use std::{collections::BTreeSet, rc::Rc, time::Duration};

pub(crate) fn view(
    platform: PlatformKind,
    lang: Lang,
    tab: Tab,
    change: impl FnOnce(&mut Facts<'_>),
) -> WindowView {
    view_with_bindings(platform, lang, tab, None, &BTreeSet::new(), change)
}

pub(super) fn view_with_bindings(
    platform: PlatformKind,
    lang: Lang,
    tab: Tab,
    bindings: Option<&[Binding]>,
    unavailable: &BTreeSet<CommandRef>,
    change: impl FnOnce(&mut Facts<'_>),
) -> WindowView {
    let defaults = default_bindings(platform, HotkeyProfile::Prod);
    let mut facts = Facts {
        strings: Strings {
            lang,
            app: "Orthant",
        },
        platform,
        mac_version: Some(27),
        version: "1.0.0 (2)",
        shown: Shown::Settings(tab),
        showing: 1,
        granted: true,
        settings: &Settings::default(),
        language_choice: (lang != En).then(|| lang.tag()),
        login: Some(Enabled),
        notice: None,
        bindings: bindings.unwrap_or(&defaults),
        unavailable,
        labels: &Default::default(),
    };
    change(&mut facts);
    describe(&facts)
}

pub(super) struct Page {
    focus: FocusHandle,
    screens: Entity<Screens>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(color(Theme::get(cx).tokens.window_background))
            .track_focus(&self.focus)
            .on_key_down(crate::ui::traverse)
            .on_key_down(Screens::default_button(
                self.screens.clone(),
                self.focus.clone(),
            ))
            .child(self.screens.clone())
    }
}

pub(super) fn page(
    w: &mut Window,
    cx: &mut Context<Page>,
    view: WindowView,
    theme: Theme,
    events: Events,
) -> Page {
    cx.set_global(theme);
    cx.set_global(Probe::default());
    let focus = crate::window::root_focus(w, cx);
    focus.focus(w, cx);
    let screens = cx.new(|cx| {
        let mut s = Screens::new(Rc::new(move |e, _| events.borrow_mut().push(e)), cx);
        s.set(view, cx);
        s
    });
    Page { focus, screens }
}

pub(super) fn open(view: WindowView, scale: f32, size: (f32, f32)) -> (TestWindow, Events) {
    open_with_theme(
        view,
        size,
        Theme {
            text_scale: scale,
            ..Theme::default()
        },
    )
}

fn open_with_theme(view: WindowView, size: (f32, f32), theme: Theme) -> (TestWindow, Events) {
    let events = Events::default();
    let out = events.clone();
    let w = TestWindow::open(size, move |w, cx| page(w, cx, view, theme, out));
    (w, events)
}

pub(super) fn update<R>(
    w: &mut TestWindow,
    f: impl FnOnce(&mut Screens, &mut Context<Screens>) -> R,
) -> R {
    w.update(|w, cx| {
        w.root::<Page>()
            .unwrap()
            .unwrap()
            .read(cx)
            .screens
            .clone()
            .update(cx, f)
    })
}

pub(super) fn set(w: &mut TestWindow, view: WindowView) {
    w.update(|_, cx| cx.global_mut::<Probe>().labels.clear());
    update(w, |s, cx| s.set(view, cx));
}

pub(super) fn drawn(w: &mut TestWindow, word: &str) -> bool {
    w.update(|_, cx| cx.global::<Probe>().labels.contains_key(word))
}

pub(super) fn label(w: &mut TestWindow, word: &str) -> [f32; 4] {
    w.update(|_, cx| {
        let b = cx.global::<Probe>().labels[word].1.bounds();
        [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from)
    })
}

pub(super) fn near<const N: usize>(got: [f32; N], want: [f32; N]) {
    assert!(
        got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 0.5),
        "{got:?} expected {want:?}"
    );
}

pub(super) fn click(w: &mut TestWindow, id: &'static str) {
    let [x, y, width, h] = w.bounds(id);
    w.click((x + width / 2., y + h / 2.));
}

pub(super) fn open_on(
    view: WindowView,
    platform: PlatformKind,
    scale: f32,
    size: (f32, f32),
) -> (TestWindow, Events) {
    open_with_theme(
        view,
        size,
        Theme {
            platform,
            tokens: crate::ui::theme::tokens(platform == PlatformKind::Windows, false),
            text_scale: scale,
            ..Theme::default()
        },
    )
}

pub(super) fn open_at(
    view: WindowView,
    platform: PlatformKind,
    scale: f32,
    size: (f32, f32),
    display: f32,
) -> TestWindow {
    let (mut w, _) = open_on(view, platform, scale, size);
    if display != 2. {
        w.scale_factor(display);
    }
    w
}

pub(super) fn wheel_at(w: &mut TestWindow, y: f32, dy: f32) {
    w.update(|w, cx| {
        w.dispatch_event(
            PlatformInput::Scroll(gpui::ScrollEvent {
                position: point(px(260.), px(y)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            }),
            cx,
        );
    });
    w.wait(Duration::from_millis(80));
}
