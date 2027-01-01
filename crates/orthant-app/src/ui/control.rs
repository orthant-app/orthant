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
    focus: Option<FocusHandle>,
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
        focus: None,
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
    // A pop-up needs the button's handle to return focus after dismissal.
    pub(super) fn focus_handle(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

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
            focus: self
                .focus
                .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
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
                    .insert((self.name.clone(), action), Rc::downgrade(&handler));
            }
            let handler = move |_: Option<&accesskit::ActionData>, w: &mut Window, cx: &mut App| {
                handler(w, cx)
            };
            #[cfg(test)]
            let handler = super::testing::listen(cx, self.name.clone(), action, handler);
            body = body.on_a11y_action(action, handler);
        }
        #[cfg(test)]
        let disabled = cx.has_global::<tests::Readers>().then(|| {
            let flag = Rc::new(Cell::new(false));
            cx.global_mut::<tests::Readers>()
                .disabled
                .insert(self.name.clone(), flag.clone());
            flag
        });
        #[cfg(test)]
        let nodes = cx
            .try_global::<super::testing::Probe>()
            .map(|p| p.nodes.clone());
        let body = body
            .a11y_synthetic_children(move |builder| {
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
                if let (Some(nodes), Some(label)) = (nodes, node.label()) {
                    nodes
                        .borrow_mut()
                        .insert(label.to_owned().into(), node.clone());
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
                        let state = state.read(cx);
                        let focused = enabled && state.focus.is_focused(w);
                        let was_focused = state.focused.replace(focused);
                        let keyboard_focus = focused && w.last_input_was_keyboard();
                        if state.reveal.replace(false) || (keyboard_focus && !was_focused) {
                            w.request_autoscroll(bounds.dilate(px(self.inset + 1.5)));
                        }
                        keyboard_focus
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
            );
        #[cfg(test)]
        let body = super::fit::control(self.name, body);
        body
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
    // Only the installed listener should keep the callback alive.
    type Reader = std::rc::Weak<dyn Fn(&mut Window, &mut App)>;
    #[derive(Default)]
    pub(super) struct Readers {
        pub handlers: HashMap<(SharedString, AccessibleAction), Reader>,
        pub disabled: HashMap<SharedString, Rc<Cell<bool>>>,
    }
    impl Global for Readers {}

    fn reader(w: &mut TestWindow, label: &str, action: AccessibleAction) {
        w.update(|window, cx| {
            let handler = cx.global::<Readers>().handlers[&(label.to_owned().into(), action)]
                .upgrade()
                .expect("listener dropped its callback");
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
            let root = crate::window::root_focus(window, cx);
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
            "Done" => main_button("button", label, 20., press).into_any_element(),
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

    fn click_near_edge(top: f32) {
        let (count, press) = counter();
        let mut w = page(move |panes| {
            ScrollArea::show(
                &panes[0],
                div()
                    .w_full()
                    .h(px(400.))
                    .child(div().absolute().top(px(top)).child(push_button(
                        "edge",
                        "Edge",
                        press.clone(),
                    )))
                    .into_any_element(),
            )
        });
        assert_eq!(w.bounds("edge")[1], top);
        w.mouse(Mouse::Down, (10., 157.));
        w.wait(Duration::from_millis(80));
        w.mouse(Mouse::Up, (10., 157.));
        assert_eq!(count.get(), 1, "button at {top}");
        assert_eq!(w.bounds("edge")[1], top);
    }

    #[test]
    fn a_click_at_the_edge_stays_put() {
        click_near_edge(129.);
    }

    #[test]
    fn a_click_on_a_partly_visible_button_stays_put() {
        click_near_edge(140.);
    }

    fn lose_control(remove: bool) {
        let change = Rc::new(Cell::new(false));
        let changed = change.clone();
        let (first, a) = counter();
        let (second, b) = counter();
        let mut w = page(move |_| {
            div()
                .flex()
                .flex_col()
                .when(!remove || !changed.get(), |d| {
                    d.child(
                        control("first", Role::Button, "First", a.clone())
                            .enabled(!changed.get())
                            .child(div().size(px(30.))),
                    )
                })
                .child(push_button("second", "Second", b.clone()))
                .into_any_element()
        });
        w.press("tab tab space shift-tab enter");
        assert_eq!(
            (first.get(), second.get()),
            (1, 1),
            "ordinary focus transfer"
        );
        change.set(true);
        w.update(|w, _| w.refresh());
        w.wait(Duration::from_millis(32));
        w.press("tab space enter");
        assert_eq!((first.get(), second.get()), (1, 3), "after losing focus");
    }

    #[test]
    fn the_keyboard_survives_removing_the_focused_button() {
        lose_control(true);
    }

    #[test]
    fn the_keyboard_survives_disabling_the_focused_button() {
        lose_control(false);
    }

    fn main_sizes(scale: f32) -> [(f32, f32); 2] {
        let mut w = page(|_| {
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(main_button("done", "Continue", 16., counter().1))
                .child(main_button("other", "Continue", 20., counter().1))
                .into_any_element()
        });
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = scale;
            w.refresh();
        });
        ["done", "other"].map(|id| {
            let [_, _, width, height] = w.bounds(id);
            (width, height)
        })
    }

    #[test]
    fn main_button_padding_is_independent_of_the_id() {
        let [permission, ready] = main_sizes(1.);
        assert_eq!(ready.0 - permission.0, 8.);
    }

    #[test]
    fn large_text_keeps_both_main_buttons_padded() {
        for (scale, expected) in [(1.5, [40., 36.]), (2.25, [54., 50.])] {
            assert_eq!(main_sizes(scale).map(|size| size.1), expected);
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

    // With no mouse listener, only on_a11y_action can add Click before
    // we remove it from the disabled node. Only a live run can verify
    // delivery from the platform through GPUI to the registered listener.
    #[test]
    fn a_disabled_control_registers_its_own_reader_click() {
        let registered = Rc::new(Cell::new(false));
        let seen = registered.clone();
        let mut w = page(move |_| {
            let seen = seen.clone();
            control("off", Role::Button, "Off", counter().1)
                .enabled(false)
                .node(move |node| seen.set(node.supports_action(AccessibleAction::Click)))
                .child(div().size(px(30.)))
                .into_any_element()
        });
        assert!(registered.get(), "no reader Click listener");
        assert!(
            !w.tree()
                .find("Button", "Off")
                .actions
                .contains(&"Click".into())
        );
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

    fn tabs() -> (TestWindow, Rc<RefCell<Vec<UiEvent>>>) {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let out = sent.clone();
        let w = page(move |_| {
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
        (w, sent)
    }

    #[test]
    fn tab_margins_take_clicks_and_the_ring_surrounds_them() {
        let (mut w, sent) = tabs();
        w.update(|w, cx| {
            cx.global_mut::<Theme>().tokens = MAC_LIGHT;
            w.refresh();
        });
        w.press("tab");
        let [x, y, width, _] = w.bounds("general");
        let [next, _, _, _] = w.bounds("about");
        let middle = (x + width + next) / 2.;
        w.click((middle - 0.5, y + 10.));
        w.click((middle + 0.5, y + 10.));
        assert_eq!(
            *sent.borrow(),
            [UiEvent::Tab(Tab::General), UiEvent::Tab(Tab::About)]
        );
        assert_eq!(x + width, next);
        w.press("left");
        let ring = w.update(|w, _| {
            crate::ui::testing::shapes(w)
                .into_iter()
                .find(|q| q.border_color == color(MAC_LIGHT.accent).alpha(0.5))
                .unwrap()
                .bounds
        });
        assert_eq!((ring.origin.x.0, ring.right().0), (x - 3.5, middle + 3.5));
    }

    #[test]
    fn tabs_keep_1_2_0s_keys() {
        let (mut w, sent) = tabs();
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

    fn bar(w: &mut TestWindow) -> Option<gpui::Quad> {
        w.update(|w, _| {
            crate::ui::testing::shapes(w)
                .into_iter()
                .find(|q| q.bounds.size.width.0 == 8.)
        })
    }

    #[test]
    fn leaving_the_window_releases_the_bar() {
        check_bar_exit(mouse_exit);
    }

    fn mouse_exit(w: &mut TestWindow) {
        w.update(|w, cx| {
            w.dispatch_event(PlatformInput::MouseExited(Default::default()), cx);
        });
    }

    // GPUI's test platform has no hover callback driver. On Mac the
    // window's active flag is also its hover flag.
    #[cfg(target_os = "macos")]
    fn lose_window_hover(w: &mut TestWindow) {
        let position = w.update(|w, _| w.mouse_position());
        w.deactivate();
        w.update(|w, _| {
            assert!(!w.is_window_hovered());
        });
        // Activation resets the test pointer to zero. Restore the cached
        // position without a move or an exit, as on a Windows redraw.
        w.mouse(Mouse::Up, (position.x.into(), position.y.into()));
        w.update(|w, _| w.refresh());
    }

    fn redraw_without_moving(w: &mut TestWindow) {
        if !w.update(|w, _| w.is_window_active()) {
            let position = w.update(|w, _| w.mouse_position());
            w.update(|w, _| w.activate_window());
            w.mouse(Mouse::Up, (position.x.into(), position.y.into()));
        }
        w.update(|w, _| w.refresh());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn losing_window_hover_releases_the_bar_without_an_exit_event() {
        check_bar_exit(lose_window_hover);
    }

    fn check_bar_exit(leave: fn(&mut TestWindow)) {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.mouse(Mouse::Move, (314., 40.));
        w.wait(Duration::from_millis(1000));
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.50);
        leave(&mut w);
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.10);
        redraw_without_moving(&mut w);
        w.wait(Duration::from_millis(599));
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.10);
        w.wait(Duration::from_millis(320));
        assert!(bar(&mut w).is_none());
        w.update(|w, _| w.refresh());
        assert!(bar(&mut w).is_none());
        w.mouse(Mouse::Move, (314., 40.));
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.50);
    }

    #[test]
    fn leaving_the_window_during_a_drag_keeps_the_bar_until_release() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.mouse(Mouse::Down, (314., 40.));
        mouse_exit(&mut w);
        let before = w.bounds("last")[1];
        w.mouse(Mouse::Move, (330., 80.));
        w.wait(Duration::from_millis(1000));
        assert!(w.bounds("last")[1] < before);
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.60);
        w.mouse(Mouse::Up, (330., 80.));
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_none());
    }

    #[test]
    fn hover_holds_the_bar_then_starts_a_fresh_wait() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.mouse(Mouse::Move, (314., 40.));
        w.wait(Duration::from_millis(1100));
        assert!(bar(&mut w).is_some(), "lost the hovered thumb");
        w.mouse(Mouse::Move, (250., 40.));
        w.wait(Duration::from_millis(599));
        assert_eq!(bar(&mut w).unwrap().background.as_solid().unwrap().a, 0.10);
        w.wait(Duration::from_millis(151));
        let alpha = bar(&mut w).unwrap().background.as_solid().unwrap().a;
        assert!((alpha - 0.05).abs() < 0.006, "{alpha}");
        w.wait(Duration::from_millis(170));
        assert!(bar(&mut w).is_none());
    }

    #[test]
    fn the_whole_strip_recovers_and_holds_the_bar() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_none());
        w.mouse(Mouse::Move, (314., 145.));
        assert!(bar(&mut w).is_some(), "below the thumb");
        for x in [309., 319.] {
            w.mouse(Mouse::Move, (x, 145.));
            w.wait(Duration::from_millis(1000));
            assert!(bar(&mut w).is_some(), "track margin at {x}");
            assert_eq!(w.update(|w, cx| w.simulate_next_frame(cx)), 0);
        }
        w.mouse(Mouse::Move, (280., 145.));
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_none());
    }

    #[test]
    fn a_faded_bar_has_extra_room_for_hover() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.wait(Duration::from_millis(1000));
        w.mouse(Mouse::Move, (289., 145.));
        assert!(bar(&mut w).is_none());
        w.mouse(Mouse::Move, (291., 145.));
        assert!(bar(&mut w).is_some(), "within 24 points of the thumb axis");
    }

    fn under_bar() -> (TestWindow, Rc<Cell<usize>>) {
        let (count, press) = counter();
        let mut w = page(move |panes| {
            ScrollArea::show(
                &panes[0],
                div()
                    .w_full()
                    .h(px(640.))
                    .child(
                        div().absolute().right(px(0.)).top(px(120.)).child(
                            control("edge", Role::Button, "Edge", press.clone())
                                .hover(|s| s.bg(color(0xFF112233)))
                                .child(div().w(px(40.)).h(px(160.))),
                        ),
                    )
                    .into_any_element(),
            )
        });
        wheel(&mut w);
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_none());
        (w, count)
    }

    #[test]
    fn a_faded_thumb_passes_clicks_through() {
        let (mut w, count) = under_bar();
        w.click((314., 40.));
        assert_eq!(count.get(), 1, "the hidden thumb took the click");
    }

    #[test]
    fn only_the_visible_thumb_blocks_hover_and_clicks() {
        let (mut w, count) = under_bar();
        let hovered = |w: &mut TestWindow| {
            w.update(|w, _| {
                w.painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(color(0xFF112233)))
            })
        };
        w.mouse(Mouse::Move, (314., 140.));
        assert!(bar(&mut w).is_some(), "track under the pointer");
        assert!(hovered(&mut w));
        w.click((314., 140.));
        assert_eq!(count.get(), 1);
        w.mouse(Mouse::Move, (314., 40.));
        assert!(!hovered(&mut w));
        w.click((314., 40.));
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn the_pointer_can_recover_a_faded_bar() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_none());
        w.mouse(Mouse::Move, (314., 40.));
        assert!(bar(&mut w).is_some(), "thumb did not return");
        let before = w.bounds("last")[1];
        w.mouse(Mouse::Down, (314., 40.));
        w.mouse(Mouse::Move, (314., 70.));
        w.mouse(Mouse::Up, (314., 70.));
        assert!(w.bounds("last")[1] < before);
    }

    #[test]
    fn the_thumb_reaches_both_ends_of_the_track() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.mouse(Mouse::Down, (314., 40.));
        w.mouse(Mouse::Move, (314., 0.));
        assert_eq!(bar(&mut w).unwrap().bounds.origin.y.0, 0.);
        w.mouse(Mouse::Move, (314., 159.));
        assert_eq!(bar(&mut w).unwrap().bounds.bottom().0, 160.);
        w.mouse(Mouse::Up, (314., 159.));
    }

    #[test]
    fn waiting_for_the_fade_requests_no_frames() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        assert_eq!(w.update(|w, cx| w.simulate_next_frame(cx)), 0);
    }

    #[test]
    fn holding_the_thumb_still_requests_no_frames() {
        let mut w = scrolling(counter().1, counter().1);
        wheel(&mut w);
        w.mouse(Mouse::Down, (314., 40.));
        w.wait(Duration::from_millis(32));
        assert_eq!(w.update(|w, cx| w.simulate_next_frame(cx)), 0);
        w.wait(Duration::from_millis(1000));
        assert!(bar(&mut w).is_some());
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
                bar(&mut w).is_some(),
                "reduced motion skips the fade but keeps the wait"
            );
            w.wait(Duration::from_millis(560));
            assert!(bar(&mut w).is_some());
            w.wait(Duration::from_millis(18));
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
    fn leaving_the_window_hides_the_tooltip() {
        check_tooltip_exit(mouse_exit);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn losing_window_hover_hides_the_tooltip_without_an_exit_event() {
        check_tooltip_exit(lose_window_hover);
    }

    fn check_tooltip_exit(leave: fn(&mut TestWindow)) {
        let mut w = page(|_| tooltip("Open settings", button("Link", counter().1)));
        let visible = |w: &mut TestWindow| {
            w.update(|w, _| {
                crate::ui::testing::shapes(w)
                    .iter()
                    .any(|q| q.background.as_solid() == Some(color(0xFF616161).alpha(0.9)))
            })
        };
        w.mouse(Mouse::Move, (5., 5.));
        assert!(visible(&mut w));
        leave(&mut w);
        assert!(!visible(&mut w));
        redraw_without_moving(&mut w);
        assert!(!visible(&mut w));
        w.mouse(Mouse::Move, (5., 5.));
        assert!(visible(&mut w));
    }

    #[test]
    fn a_tooltip_shows_at_once() {
        for (x, y) in [(100., 40.), (270., 120.), (0., 97.)] {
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
                b.origin.x.0 >= 10.
                    && b.origin.y.0 >= 10.
                    && b.right().0 <= 310.
                    && b.bottom().0 <= 150.,
                "{b:?}"
            );
            assert_eq!(b.size.height.0, 25.);
            if y == 40. {
                assert_eq!(b.origin.y.0, 73.);
            } else {
                assert_eq!(b.origin.y.0, y + 9. - 24. - 25.);
            }
            assert_eq!(w.tree().find("Button", "Link").description, "Open settings");
            w.mouse(Mouse::Move, (300., 5.));
            assert!(bubble(&mut w).is_none());
        }
    }
}
