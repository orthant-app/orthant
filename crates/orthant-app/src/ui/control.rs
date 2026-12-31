use super::theme::{FocusRingStyle, PlatformTokens, Theme, color};
use gpui::{
    AccessibleAction, AnyElement, App, BorderStyle, Div, ElementId, FocusHandle, Hsla,
    Interactivity, IntoElement, KeyDownEvent, RenderOnce, Role, SharedString, Window, accesskit,
    canvas, div, outline, prelude::*, px,
};
use orthant_core::screens::UiEvent;
use std::{cell::Cell, rc::Rc};

pub(crate) type Press = Rc<dyn Fn(&mut Window, &mut App)>;
#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
pub(crate) type Send = Rc<dyn Fn(UiEvent, &mut App)>;

type Customize = Box<dyn FnOnce(&mut accesskit::Node)>;

#[derive(IntoElement)]
pub(crate) struct Control {
    id: ElementId,
    body: Div,
    name: SharedString,
    press: Press,
    enabled: bool,
    radius: f32,
    inset: f32,
    hint: Option<SharedString>,
    node: Option<Customize>,
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
pub(crate) fn control(
    id: impl Into<ElementId>,
    role: Role,
    name: impl Into<SharedString>,
    press: Press,
) -> Control {
    Control {
        id: id.into(),
        body: div(),
        name: name.into(),
        press,
        enabled: true,
        radius: 7.,
        inset: 3.,
        hint: None,
        node: None,
    }
    .role(role)
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
impl Control {
    pub fn hint(mut self, words: impl Into<SharedString>) -> Self {
        self.hint = Some(words.into());
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn ring(mut self, radius: f32, inset: f32) -> Self {
        self.radius = radius;
        self.inset = inset;
        self
    }
    pub fn node(mut self, f: impl Fn(&mut accesskit::Node) + 'static) -> Self {
        self.node = Some(Box::new(f));
        self
    }
}

impl ParentElement for Control {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(children);
    }
}

impl InteractiveElement for Control {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.body.interactivity()
    }
}

impl StatefulInteractiveElement for Control {}

struct State {
    focus: FocusHandle,
    focused: Cell<bool>,
    reveal: Cell<bool>,
}

impl RenderOnce for Control {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| State {
            focus: cx.focus_handle().tab_stop(true),
            focused: Cell::new(false),
            reveal: Cell::new(false),
        });
        let enabled = self.enabled;
        let focus = &state.read(cx).focus;
        let mut body = self.body.id(self.id.clone()).aria_label(self.name.clone());
        let hint = match (self.hint, super::tooltip::hint(cx)) {
            (Some(hint), Some(tip)) if hint != tip => Some(format!("{hint} {tip}").into()),
            (hint, tip) => hint.or(tip),
        };
        if let Some(hint) = hint {
            body = body.aria_description(hint);
        }
        let click = self.press;
        if enabled {
            let press = click.clone();
            // GPUI also delivers Space and Enter here, once on key-up.
            body = body
                .track_focus(focus)
                .cursor_pointer()
                .on_click(move |_, w, cx| press(w, cx));
        }
        // Even disabled controls consume Click. Otherwise GPUI presses the
        // element currently at the centre of the off-screen rectangle.
        let click: Press = Rc::new(move |w, cx| {
            if enabled {
                click(w, cx)
            }
        });
        let target = state.clone();
        let reveal: Press = Rc::new(move |w, cx| {
            target.read(cx).reveal.set(true);
            w.refresh();
        });
        for (action, handler) in [
            (AccessibleAction::Click, click),
            (AccessibleAction::ScrollIntoView, reveal),
        ] {
            #[cfg(test)]
            if cx.has_global::<tests::Readers>() {
                cx.global_mut::<tests::Readers>()
                    .handlers
                    .insert((self.name.clone(), action), handler.clone());
            }
            body = body.on_a11y_action(action, move |_, w, cx| handler(w, cx));
        }
        #[cfg(test)]
        let disabled = cx.has_global::<tests::Readers>().then(|| {
            let flag = Rc::new(Cell::new(false));
            cx.global_mut::<tests::Readers>()
                .disabled
                .insert(self.name.clone(), flag.clone());
            flag
        });
        body.a11y_synthetic_children(move |builder| {
            let node = builder.parent_node();
            node.clear_children();
            if let Some(customize) = self.node {
                customize(node);
            }
            if !enabled {
                node.set_disabled();
                node.remove_action(AccessibleAction::Click);
            }
            #[cfg(test)]
            if let Some(flag) = disabled {
                flag.set(node.is_disabled());
            }
        })
        .debug_selector(move || self.id.to_string())
        .child(
            canvas(
                move |bounds, w, cx| {
                    #[cfg(test)]
                    super::fit::control(self.name, bounds, w, cx);
                    let state = state.read(cx);
                    let focused = enabled && state.focus.is_focused(w);
                    let was_focused = state.focused.replace(focused);
                    if state.reveal.replace(false) || (focused && !was_focused) {
                        w.request_autoscroll(bounds.dilate(px(self.inset + 1.5)));
                    }
                    focused && w.last_input_was_keyboard()
                },
                move |bounds, visible, w, cx| {
                    if visible {
                        for (out, radius, width, ink) in
                            strokes(&Theme::get(cx).tokens, self.radius, self.inset)
                        {
                            // GPUI strokes inside its rectangle. Flutter centres the stroke.
                            w.paint_quad(
                                outline(
                                    bounds.dilate(px(out + width / 2.)),
                                    ink,
                                    BorderStyle::Solid,
                                )
                                .corner_radii(px(radius + width / 2.))
                                .border_widths(px(width)),
                            );
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

pub(crate) fn traverse(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    let key = &event.keystroke;
    if key.key == "tab" && key.modifiers.number_of_modifiers() == u8::from(key.modifiers.shift) {
        if key.modifiers.shift {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        cx.stop_propagation();
    }
}

fn strokes(t: &PlatformTokens, radius: f32, inset: f32) -> Vec<(f32, f32, f32, Hsla)> {
    let stroke = |out: f32, width, ink| (out, (radius + out).max(0.), width, ink);
    match t.focus_ring {
        FocusRingStyle::Halo => vec![stroke(inset, 3., color(t.accent).alpha(0.5))],
        FocusRingStyle::DoubleStroke => vec![
            stroke(inset - 1., 2., color(t.focus_outer)),
            stroke(inset - 2.5, 1., color(t.focus_inner)),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        ScrollArea, checkbox, link, main_button, push_button, tab_bar,
        testing::{Mouse, TestWindow},
        theme::{MAC_LIGHT, Theme, WINDOWS_LIGHT, color, tokens},
        tooltip,
    };
    use gpui::{
        AccessibleAction, Context, Entity, FocusHandle, Global, Keystroke, PlatformInput, Render,
        ScrollDelta, ScrollEvent, point, px,
    };
    use orthant_core::screens::{CheckView, Tab, TabView};
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        time::Duration,
    };

    // GPUI's test platform can't dispatch reader actions and its JSON omits disabled.
    #[derive(Default)]
    pub(super) struct Readers {
        pub handlers: HashMap<(SharedString, AccessibleAction), Press>,
        pub disabled: HashMap<SharedString, Rc<Cell<bool>>>,
    }
    impl Global for Readers {}

    fn reader(w: &mut TestWindow, label: &str, action: AccessibleAction) {
        w.update(|window, cx| {
            let handler =
                cx.global::<Readers>().handlers[&(label.to_owned().into(), action)].clone();
            handler(window, cx);
        });
    }

    struct Page<F> {
        root: FocusHandle,
        draw: F,
        panes: [Entity<ScrollArea>; 2],
    }
    impl<F: Fn(&[Entity<ScrollArea>; 2]) -> AnyElement + 'static> Render for Page<F> {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.root)
                .on_key_down(traverse)
                .flex()
                .flex_col()
                .items_start()
                .child((self.draw)(&self.panes))
        }
    }
    fn page(draw: impl Fn(&[Entity<ScrollArea>; 2]) -> AnyElement + 'static) -> TestWindow {
        TestWindow::open((320., 160.), |window, cx| {
            let root = cx.focus_handle();
            root.focus(window, cx);
            cx.set_global(Readers::default());
            Page {
                root,
                draw,
                panes: ["general", "about"].map(|id| cx.new(|cx| ScrollArea::new(id, cx))),
            }
        })
    }

    fn counter() -> (Rc<Cell<usize>>, Press) {
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        (count, Rc::new(move |_, _| seen.set(seen.get() + 1)))
    }
    const CONTROLS: [&str; 4] = ["Reset", "Done", "Link", "Leave gaps"];
    fn button(label: &'static str, press: Press) -> AnyElement {
        match label {
            "Reset" => push_button("button", label, press).into_any_element(),
            "Done" => main_button("button", label, press).into_any_element(),
            "Link" => link("button", label, press).into_any_element(),
            _ => checkbox(
                "button",
                &CheckView {
                    label: label.into(),
                    on: false,
                },
                press,
            )
            .into_any_element(),
        }
    }
    fn sample(label: &'static str) -> (TestWindow, Rc<Cell<usize>>) {
        let (count, press) = counter();
        (
            page(move |_| {
                div()
                    .p(px(10.))
                    .child(button(label, press.clone()))
                    .into_any_element()
            }),
            count,
        )
    }

    #[test]
    fn a_press_counts_on_release_inside() {
        for label in CONTROLS {
            let (mut w, count) = sample(label);
            w.mouse(Mouse::Down, (15., 15.));
            assert_eq!(count.get(), 0);
            w.mouse(Mouse::Up, (15., 15.));
            assert_eq!(count.get(), 1, "{label}");
            w.mouse(Mouse::Down, (15., 15.));
            w.mouse(Mouse::Move, (300., 150.));
            w.mouse(Mouse::Up, (300., 150.));
            assert_eq!(count.get(), 1, "{label}");
        }
    }

    #[test]
    fn space_and_return_press_once() {
        for label in CONTROLS {
            let (mut w, count) = sample(label);
            w.press("tab");
            for (i, key) in ["space", "enter"].into_iter().enumerate() {
                for held in [false, true, true] {
                    w.update(|w, cx| {
                        let keystroke =
                            Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
                        w.dispatch_event(
                            PlatformInput::KeyDown(KeyDownEvent {
                                keystroke,
                                is_held: held,
                                prefer_character_input: false,
                            }),
                            cx,
                        );
                    });
                    assert_eq!(count.get(), i);
                }
                w.update(|w, cx| {
                    let keystroke = Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
                    w.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
                });
                assert_eq!(count.get(), i + 1, "{label} {key}");
            }
        }
    }

    fn scrolling(first: Press, last: Press) -> TestWindow {
        page(move |panes| {
            ScrollArea::show(
                &panes[0],
                div()
                    .w_full()
                    .h(px(640.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .justify_between()
                    .child(push_button("first", "First", first.clone()))
                    .child(div().debug_selector(|| "last".into()).child(push_button(
                        "last",
                        "Last",
                        last.clone(),
                    )))
                    .into_any_element(),
            )
        })
    }

    #[test]
    fn a_reader_presses_the_control_itself() {
        let (first, a) = counter();
        let (last, b) = counter();
        let mut w = scrolling(a, b);
        assert!(w.bounds("last")[1] > 160.);
        assert!(
            w.tree()
                .all("Button")
                .iter()
                .any(|n| n.label == "Last" && n.actions.contains(&"Click".into()))
        );
        reader(&mut w, "Last", AccessibleAction::Click);
        assert_eq!((first.get(), last.get()), (0, 1));
        assert!(w.bounds("last")[1] > 160.);
    }

    #[test]
    fn a_disabled_control_ignores_everything() {
        let (dead, a) = counter();
        let (live, b) = counter();
        let mut w = page(move |_| {
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    control("off", Role::Button, "Off", a.clone())
                        .enabled(false)
                        .child(div().size(px(30.))),
                )
                .child(push_button("on", "On", b.clone()))
                .into_any_element()
        });
        w.click((10., 10.));
        w.press("space enter tab space");
        assert_eq!((dead.get(), live.get()), (0, 1));
        let tree = w.tree();
        let node = tree.find("Button", "Off");
        assert!(!node.actions.iter().any(|a| a == "Click" || a == "Focus"));
        assert!(w.update(|_, cx| cx.global::<Readers>().disabled["Off"].get()));
        reader(&mut w, "Off", AccessibleAction::Click);
        assert_eq!((dead.get(), live.get()), (0, 1));
    }

    #[test]
    fn the_ring_shows_only_for_the_keyboard() {
        for label in CONTROLS {
            for windows in [false, true] {
                let (mut w, _) = sample(label);
                let t = tokens(windows, false);
                w.update(|w, cx| {
                    cx.set_global(Theme {
                        tokens: t,
                        ..Theme::default()
                    });
                    w.refresh();
                });
                let rings = |w: &mut TestWindow| {
                    w.update(|w, _| {
                        crate::ui::testing::shapes(w)
                            .iter()
                            .filter(|q| {
                                let c = q.border_color;
                                if windows {
                                    c == color(t.focus_outer) || c == color(t.focus_inner)
                                } else {
                                    c == color(t.accent).alpha(0.5)
                                }
                            })
                            .count()
                    })
                };
                assert_eq!(rings(&mut w), 0);
                w.press("tab");
                assert_eq!(rings(&mut w), if windows { 2 } else { 1 }, "{label}");
                w.click((15., 15.));
                assert_eq!(rings(&mut w), 0);
            }
        }
    }

    #[test]
    fn the_ring_is_1_2_0s() {
        assert_eq!(
            strokes(&MAC_LIGHT, 6., 3.),
            [(3., 9., 3., color(0xFF007AFF).alpha(0.5))]
        );
        assert_eq!(
            strokes(&WINDOWS_LIGHT, 6., 3.),
            [
                (2., 8., 2., color(0xE4000000)),
                (0.5, 6.5, 1., color(0xB3FFFFFF))
            ]
        );
        assert_eq!(
            strokes(&WINDOWS_LIGHT, 0., 2.)[1],
            (-0.5, 0., 1., color(0xB3FFFFFF))
        );
    }

    #[test]
    fn what_has_the_focus_scrolls_into_view() {
        let (first, a) = counter();
        let (last, b) = counter();
        let mut w = scrolling(a, b);
        assert!(w.bounds("last")[1] > 160.);
        w.press("tab tab");
        w.wait(Duration::from_millis(32));
        let [_, y, _, h] = w.bounds("last");
        assert!(y >= 0. && y + h <= 160., "{y}+{h}");
        assert!(
            w.tree()
                .find("Button", "First")
                .actions
                .contains(&"ScrollIntoView".into())
        );
        reader(&mut w, "First", AccessibleAction::ScrollIntoView);
        w.wait(Duration::from_millis(32));
        assert!(w.bounds("last")[1] > 160.);
        w.press("enter");
        assert_eq!((first.get(), last.get()), (0, 1));
        w.press("shift-tab enter");
        assert_eq!((first.get(), last.get()), (1, 1));
        w.wait(Duration::from_millis(32));
        assert!(w.bounds("last")[1] > 160.);
    }

    #[test]
    fn a_control_has_one_name() {
        let mut w = page(|_| {
            control("composite", Role::Button, "Whole", counter().1)
                .hint("Hint")
                .child(gpui::text!("Child"))
                .into_any_element()
        });
        assert_eq!(w.tree().texts(), ["Whole", "Hint"]);
        for label in CONTROLS {
            let (mut w, count) = sample(label);
            let tree = w.tree();
            assert_eq!(tree.texts(), [label]);
            let node = tree.find(
                if label == "Leave gaps" {
                    "CheckBox"
                } else {
                    "Button"
                },
                label,
            );
            assert!(node.actions.contains(&"Click".into()));
            reader(&mut w, label, AccessibleAction::Click);
            assert_eq!(count.get(), 1);
        }
    }

    #[test]
    fn the_checkbox_label_counts() {
        for on in [false, true] {
            let (count, press) = counter();
            let mut w = page(move |_| {
                checkbox(
                    "gaps",
                    &CheckView {
                        label: "Leave gaps".into(),
                        on,
                    },
                    press.clone(),
                )
                .into_any_element()
            });
            w.click((50., 10.));
            assert_eq!(count.get(), 1);
            let tree = w.tree();
            assert_eq!(
                tree.find("CheckBox", "Leave gaps").toggled.as_deref(),
                Some(if on { "True" } else { "False" })
            );
        }
    }

    #[test]
    fn tabs_keep_1_2_0s_keys() {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let out = sent.clone();
        let mut w = page(move |_| {
            let out = out.clone();
            let tabs = [
                TabView {
                    tab: Tab::General,
                    text: "General".into(),
                    name: "General tab".into(),
                    selected: true,
                },
                TabView {
                    tab: Tab::About,
                    text: "About".into(),
                    name: "About tab".into(),
                    selected: false,
                },
            ];
            tab_bar(&tabs, Rc::new(move |event, _| out.borrow_mut().push(event))).into_any_element()
        });
        w.press("tab right");
        assert!(sent.borrow().is_empty());
        w.press("space left enter tab enter");
        assert_eq!(
            *sent.borrow(),
            [
                UiEvent::Tab(Tab::About),
                UiEvent::Tab(Tab::General),
                UiEvent::Tab(Tab::About)
            ]
        );
        let tree = w.tree();
        let bar = tree.all("TabList")[0];
        assert_eq!(bar.texts(), ["General tab", "About tab"]);
        for (name, selected) in [("General tab", true), ("About tab", false)] {
            let node = bar.find("Tab", name);
            assert_eq!(node.selected, Some(selected));
            assert!(node.actions.contains(&"Click".into()));
        }
        reader(&mut w, "General tab", AccessibleAction::Click);
        assert_eq!(sent.borrow()[3], UiEvent::Tab(Tab::General));
        let [x, y, _, height] = w.bounds("about");
        assert_eq!((y, height), (17., 30.));
        w.click((x + 10., y + 10.));
        assert_eq!(sent.borrow()[4], UiEvent::Tab(Tab::About));
    }

    fn wheel(w: &mut TestWindow) {
        w.mouse(Mouse::Move, (20., 20.));
        w.update(|w, cx| {
            w.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(20.), px(20.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
                    ..Default::default()
                }),
                cx,
            );
        });
        w.wait(Duration::from_millis(32));
    }

    #[test]
    fn each_pane_keeps_its_place() {
        let pane = Rc::new(Cell::new(0));
        let which = pane.clone();
        let mut w = page(move |panes| {
            ScrollArea::show(
                &panes[which.get()],
                div()
                    .debug_selector(|| "body".into())
                    .w_full()
                    .h(px(640.))
                    .into_any_element(),
            )
        });
        wheel(&mut w);
        let top = w.bounds("body")[1];
        assert!(top < 0.);
        pane.set(1);
        w.update(|w, _| w.refresh());
        assert_eq!(w.bounds("body")[1], 0.);
        pane.set(0);
        w.update(|w, _| w.refresh());
        assert_eq!(w.bounds("body")[1], top);
    }

    #[test]
    fn the_scroll_bar_comes_and_goes() {
        for dark in [false, true] {
            let mut w = scrolling(counter().1, counter().1);
            w.update(|w, cx| {
                cx.set_global(Theme {
                    dark,
                    ..Theme::default()
                });
                w.refresh();
            });
            let bar = |w: &mut TestWindow| {
                w.update(|w, _| {
                    crate::ui::testing::shapes(w)
                        .into_iter()
                        .find(|q| q.bounds.size.width.0 == 8.)
                })
            };
            assert!(bar(&mut w).is_none());
            wheel(&mut w);
            assert!(bar(&mut w).is_some());
            let q = bar(&mut w).unwrap();
            assert_eq!((q.bounds.origin.x.0, q.bounds.size.height.0), (310., 48.));
            let ink = color(if dark { 0xFFE6E0E9 } else { 0xFF1D1B20 });
            let alpha = if dark { 0.30 } else { 0.10 };
            assert_eq!(q.background.as_solid(), Some(ink.alpha(alpha)));
            let y = q.bounds.origin.y.0 + 10.;
            w.mouse(Mouse::Move, (314., y));
            assert_eq!(
                bar(&mut w).unwrap().background.as_solid(),
                Some(ink.alpha(if dark { 0.65 } else { 0.50 }))
            );
            w.mouse(Mouse::Down, (314., y));
            assert_eq!(
                bar(&mut w).unwrap().background.as_solid(),
                Some(ink.alpha(if dark { 0.75 } else { 0.60 }))
            );
            let before = w.bounds("last")[1];
            w.mouse(Mouse::Move, (290., y + 30.));
            w.mouse(Mouse::Up, (290., y + 30.));
            w.wait(Duration::from_millis(32));
            assert!(w.bounds("last")[1] < before);
            w.wait(Duration::from_millis(540));
            assert_eq!(
                bar(&mut w).unwrap().background.as_solid(),
                Some(ink.alpha(alpha))
            );
            w.wait(Duration::from_millis(180));
            let fading = bar(&mut w).unwrap().background.as_solid().unwrap().a;
            assert!(fading > 0. && fading < alpha);
            w.wait(Duration::from_millis(200));
            assert!(bar(&mut w).is_none());
            w.update(|w, cx| {
                cx.set_global(Theme {
                    reduce_motion: true,
                    ..Theme::default()
                });
                w.refresh();
            });
            wheel(&mut w);
            assert!(
                bar(&mut w).is_none(),
                "reduced motion should hide the bar as soon as scrolling stops"
            );
            w.wait(Duration::from_millis(610));
            assert!(bar(&mut w).is_none());
        }
    }

    #[test]
    fn tooltip_words_join_an_existing_hint_only_on_the_wrapped_control() {
        let mut w = page(|_| {
            div()
                .child(tooltip(
                    "More help",
                    control("one", Role::Button, "One", counter().1)
                        .hint("Hint")
                        .child(div().size(px(30.)))
                        .into_any_element(),
                ))
                .child(button("Reset", counter().1))
                .into_any_element()
        });
        let tree = w.tree();
        assert_eq!(tree.find("Button", "One").description, "Hint More help");
        assert!(tree.find("Button", "Reset").description.is_empty());
    }

    #[test]
    fn a_tooltip_shows_at_once() {
        for (x, y) in [(100., 40.), (270., 120.)] {
            let mut w = page(move |_| {
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .child(tooltip("Open settings", button("Link", counter().1)))
                    .into_any_element()
            });
            let bubble = |w: &mut TestWindow| {
                w.update(|w, _| {
                    crate::ui::testing::shapes(w)
                        .into_iter()
                        .find(|q| q.background.as_solid() == Some(color(0xFF616161).alpha(0.9)))
                })
            };
            assert!(bubble(&mut w).is_none());
            w.mouse(Mouse::Move, (x + 5., y + 5.));
            assert!(bubble(&mut w).is_some());
            let b = bubble(&mut w).unwrap().bounds;
            assert!(
                b.origin.x.0 >= 0.
                    && b.origin.y.0 >= 0.
                    && b.right().0 <= 320.
                    && b.bottom().0 <= 160.
            );
            assert_eq!(b.size.height.0, 25.);
            if y == 40. {
                assert_eq!(b.origin.y.0, 73.);
            }
            assert_eq!(w.tree().find("Button", "Link").description, "Open settings");
            w.mouse(Mouse::Move, (300., 5.));
            assert!(bubble(&mut w).is_none());
        }
    }
}
