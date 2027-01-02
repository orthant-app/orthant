use super::{
    Send, control,
    icons::{Icon, icon},
    text::text,
    theme::{PlatformTokens, Theme, color},
    tooltip::{pointer_inside, track_pointer},
};
use gpui::{
    AccessibleAction, App, BoxShadow, IntoElement, MouseButton, MouseMoveEvent, PathBuilder,
    Pixels, RenderOnce, Role, Task, Window, accesskit, canvas, div, point, prelude::*, px,
};
use orthant_core::{
    identity::PlatformKind,
    screens::{Number, StepperView, UiEvent},
};
use std::{cell::Cell, rc::Rc, time::Duration};

const CAPTION: f32 = 58.;
const VALUE: f32 = 34.;
const ARROWS: f32 = 17.;
pub(super) const UNIT_GAP: f32 = 6.;

pub(super) fn width(scale: f32, window: &Window) -> Pixels {
    let snap = |points| window.pixel_snap(px(points));
    snap(CAPTION * scale) + snap(VALUE * scale) + snap(ARROWS) + 2. * snap(1.)
}

pub(crate) fn stepper(view: &StepperView, send: Send) -> impl IntoElement {
    Stepper(view.clone(), send)
}

#[derive(IntoElement)]
struct Stepper(StepperView, Send);

fn plain_number(text: &str, unit: Option<&str>) -> Option<f64> {
    let text = text.trim();
    let digits = unit
        .and_then(|unit| text.strip_suffix(unit))
        .unwrap_or(text)
        .trim_end();
    if digits.contains(['e', 'E']) {
        return None;
    }
    digits.parse::<f64>().ok().filter(|value| value.is_finite())
}

impl RenderOnce for Stepper {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self(view, send) = self;
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let scale = theme.text_scale;
        let number = view.number;
        let id = match number {
            Number::Columns => "columns",
            Number::Rows => "rows",
            Number::Gap => "gap",
        };
        let raise = view.enabled && view.value < view.max;
        let lower = view.enabled && view.value > view.min;
        let keys = send.clone();
        let mut field = control(
            id,
            Role::SpinButton,
            view.caption.clone(),
            Rc::new(|_, _| {}),
        )
        .enabled(view.enabled)
        .ring(6., 3.)
        .aria_value(match &view.unit {
            Some(unit) => format!("{} {unit}", view.value),
            None => view.value.to_string(),
        })
        .aria_numeric_value(view.value.into())
        .aria_min_numeric_value(view.min.into())
        .aria_max_numeric_value(view.max.into())
        .aria_numeric_value_step(1.)
        .node(|node| node.remove_action(AccessibleAction::Click))
        .on_key_down(move |event, _, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let up = match event.keystroke.key.as_str() {
                "up" => true,
                "down" => false,
                _ => return,
            };
            if (up && raise) || (!up && lower) {
                keys(UiEvent::Step { number, up }, cx);
            }
            cx.stop_propagation();
        });
        use AccessibleAction::{Decrement, Increment, SetValue};
        for (action, enabled) in [
            (Increment, raise),
            (Decrement, lower),
            (
                SetValue,
                view.enabled && theme.platform == PlatformKind::Windows,
            ),
        ] {
            if !enabled {
                continue;
            }
            let send = send.clone();
            let unit = view.unit.clone();
            let handler =
                move |data: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                    let event = match (action, data) {
                        (SetValue, Some(accesskit::ActionData::NumericValue(value))) => {
                            UiEvent::SetNumber {
                                number,
                                value: *value,
                            }
                        }
                        (SetValue, Some(accesskit::ActionData::Value(text))) => {
                            let Some(value) = plain_number(text, unit.as_deref()) else {
                                return;
                            };
                            UiEvent::SetNumber { number, value }
                        }
                        (Increment | Decrement, _) => UiEvent::Step {
                            number,
                            up: action == Increment,
                        },
                        _ => return,
                    };
                    send(event, cx);
                };
            #[cfg(test)]
            let handler = super::testing::listen(cx, view.caption.clone().into(), action, handler);
            field = field.on_a11y_action(action, handler);
        }

        let value = div()
            .w(px(VALUE * scale))
            .py(px(3.))
            .flex()
            .items_center()
            .justify_center()
            .child(text(view.value.to_string(), 12.5).tabular());
        #[cfg(test)]
        let value = super::fit::fixed_box(id, value);
        let arrow = |up, enabled| Arrow {
            up,
            enabled,
            number,
            send: send.clone(),
        };
        let box_face = div()
            .when(!view.enabled, |d| d.opacity(0.42))
            .cursor_default()
            .items_center()
            .flex()
            .rounded(px(6.))
            .border_1()
            .border_color(color(t.keycap_border))
            .bg(color(t.content_background))
            .shadow(vec![
                BoxShadow::new(px(0.), px(1.), color(t.keycap_shadow)).blur_radius(px(1.)),
            ])
            .child(value)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(ARROWS))
                    .h(px(24.))
                    .child(arrow(true, raise))
                    .child(arrow(false, lower))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |b, (), w, cx| {
                                // Two 11 point slots and a half-point line, centered.
                                let x = b.left() + px(0.5);
                                let y = b.center().y;
                                let mut side = PathBuilder::stroke(px(1.));
                                side.move_to(point(x, y - px(11.25)));
                                side.line_to(point(x, y + px(11.25)));
                                super::paint_path(w, cx, side, color(t.keycap_border));
                                let mut middle = PathBuilder::stroke(px(0.5));
                                middle.move_to(point(b.left(), y));
                                middle.line_to(point(b.right(), y));
                                super::paint_path(w, cx, middle, color(t.keycap_border));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            );
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(div().w(px(CAPTION * scale)).child(text(view.caption, 12.5)))
            .child(field.child(box_face))
            .when_some(view.unit, |d, unit| {
                d.child(
                    div()
                        .ml(px(UNIT_GAP))
                        .child(text(unit, 12.).color(t.label_secondary)),
                )
            })
    }
}

#[derive(IntoElement)]
struct Arrow {
    up: bool,
    enabled: bool,
    number: Number,
    send: Send,
}

fn arrow_ink(t: &PlatformTokens, live: bool) -> u32 {
    if live {
        t.label_primary
    } else {
        t.label_tertiary
    }
}

struct Hold {
    repeated: Rc<Cell<bool>>,
    _timer: Task<()>,
}

impl Hold {
    fn start(event: UiEvent, send: Send, w: &Window, cx: &App) -> Self {
        let repeated = Rc::new(Cell::new(false));
        let fired = repeated.clone();
        let mut timer = cx.background_executor().timer(Duration::from_millis(500));
        let task = w.spawn(cx, async move |cx| {
            loop {
                timer.await;
                let Ok(Some(next)) = cx.update(|w, cx| {
                    if !w.is_visible() || !pointer_inside(w, cx) {
                        return None;
                    }
                    fired.set(true);
                    send(event, cx);
                    Some(cx.background_executor().timer(Duration::from_millis(100)))
                }) else {
                    break;
                };
                timer = next;
            }
        });
        Self {
            repeated,
            _timer: task,
        }
    }
}

impl RenderOnce for Arrow {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let symbol = if self.up { Icon::Up } else { Icon::Down };
        let ink = arrow_ink(&Theme::get(cx).tokens, self.enabled);
        let glyph = icon(symbol, 15., ink).debug_selector(move || {
            if self.up {
                "up-arrow".into()
            } else {
                "down-arrow".into()
            }
        });
        #[cfg(test)]
        let glyph = {
            let mut glyph = glyph.into_any_element();
            let probe = cx.default_global::<super::testing::Probe>();
            probe.arrows[usize::from(!self.up)] = glyph
                .downcast_mut::<gpui::Svg>()
                .unwrap()
                .text_style()
                .color;
            glyph
        };
        let button = div()
            .flex_1()
            .flex()
            // The 15 point icon hangs below its slot.
            .items_start()
            .pt(px(if self.up { 1. } else { 0.5 }))
            .justify_center()
            .min_h(px(0.))
            .child(glyph);
        if !self.enabled {
            return button;
        }
        let id = if self.up { "raise" } else { "lower" };
        let hold = w.use_keyed_state(id, cx, |w, cx| {
            cx.observe_window_visibility(w, |state: &mut Option<Hold>, visibility, _, _| {
                if !visibility.is_visible() {
                    *state = None;
                }
            })
            .detach();
            cx.observe_window_activation(w, |state, w, _| {
                if !w.is_window_active() {
                    *state = None;
                }
            })
            .detach();
            None
        });
        let down = hold.clone();
        let up = hold.clone();
        let outside = hold.clone();
        let send = self.send;
        let repeat = send.clone();
        let event = UiEvent::Step {
            number: self.number,
            up: self.up,
        };
        button
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                super::tooltip::pointer_entered(w, cx);
                down.update(cx, |state, cx| {
                    *state = Some(Hold::start(event, repeat.clone(), w, cx))
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                if let Some(press) = up.update(cx, |state, _| state.take())
                    && !press.repeated.get()
                {
                    send(event, cx);
                }
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                outside.update(cx, |state, _| *state = None)
            })
            .child(
                canvas(
                    |bounds, w, _| bounds.intersect(&w.content_mask().bounds),
                    move |_, bounds, w, cx| {
                        // Scrolling can move the arrow out from under a still pointer.
                        if hold.read(cx).is_some() && !bounds.contains(&w.mouse_position()) {
                            hold.update(cx, |state, _| *state = None);
                        }
                        track_pointer(w);
                        let moving = hold.clone();
                        w.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase.capture()
                                && !bounds.contains(&event.position)
                                && moving.read(cx).is_some()
                            {
                                moving.update(cx, |state, _| *state = None);
                            }
                        });
                        w.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, _, cx| {
                            if phase.capture() {
                                hold.update(cx, |state, _| *state = None);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        fit,
        testing::{Events, Mouse, Probe, TestWindow, control_page, shapes},
        theme::Theme,
    };
    use gpui::{AccessibleAction::*, PlatformInput, WindowVisibility, accesskit::ActionData};
    use orthant_core::screens::{Number, UiEvent};
    use std::{cell::Cell, rc::Rc, time::Duration};

    const UP: (f32, f32) = (102., 6.);
    const DOWN: (f32, f32) = (102., 20.);
    const RAISE: UiEvent = UiEvent::Step {
        number: Number::Columns,
        up: true,
    };
    const LOWER: UiEvent = UiEvent::Step {
        number: Number::Columns,
        up: false,
    };

    fn columns() -> StepperView {
        StepperView {
            number: Number::Columns,
            caption: "Columns".into(),
            value: 6,
            min: 2,
            max: 12,
            enabled: true,
            unit: None,
        }
    }
    fn gap() -> StepperView {
        StepperView {
            number: Number::Gap,
            caption: "Size".into(),
            value: 8,
            min: 0,
            max: 64,
            enabled: true,
            unit: Some("pt".into()),
        }
    }
    fn page(view: StepperView) -> (TestWindow, Events) {
        control_page(0., move |send| stepper(&view, send).into_any_element())
    }

    #[test]
    fn the_arrows_sit_low_in_their_slots() {
        let (mut w, _) = page(columns());
        w.scale_factor(2.);
        // The 15 point SVGs start here. Their ink starts 5.5 and 6 points lower.
        assert_eq!(
            [w.bounds("up-arrow")[1], w.bounds("down-arrow")[1]],
            [2., 13.5]
        );
    }

    #[test]
    fn the_stepper_lines_are_centered_between_pixels() {
        let (mut w, _) = page(columns());
        w.scale_factor(2.);
        let paths = w.paths();
        assert_eq!(paths.len(), 2);
        let lines = paths
            .iter()
            .map(|p| {
                let b = p.bounds;
                [b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0]
            })
            .collect::<Vec<_>>();
        assert_eq!(lines, [[186., 3.5, 2., 45.], [186., 25.5, 34., 1.]]);
    }

    #[test]
    fn a_click_is_one_step() {
        for (at, event) in [(UP, RAISE), (DOWN, LOWER)] {
            for ms in [0, 499] {
                let (mut w, events) = page(columns());
                w.mouse(Mouse::Down, at);
                w.wait(Duration::from_millis(ms));
                assert!(events.borrow().is_empty());
                w.mouse(Mouse::Up, at);
                assert_eq!(*events.borrow(), [event]);
                w.mouse(Mouse::Down, at);
                w.mouse(Mouse::Up, (40., 10.));
                assert_eq!(*events.borrow(), [event]);
                assert_eq!(w.bounds("columns"), [58., 0., 53., 26.]);
            }
        }
    }

    #[test]
    fn holding_without_a_prior_move_repeats_down() {
        let (mut w, events) = page(columns());
        w.mouse(Mouse::Down, DOWN);
        w.wait(Duration::from_millis(500));
        assert_eq!(*events.borrow(), [LOWER]);
        w.mouse(Mouse::Up, DOWN);
        assert_eq!(*events.borrow(), [LOWER]);
    }

    #[test]
    fn the_number_uses_tabular_figures() {
        let (mut w, _) = page(columns());
        w.update(|_, cx| {
            assert!(
                cx.global::<Probe>().labels["6"].0[0]
                    .font
                    .features
                    .tag_value_list()
                    .contains(&("tnum".into(), 1))
            )
        });
    }

    #[test]
    fn scrolling_an_arrow_away_stops_the_hold() {
        use gpui::{ScrollDelta, ScrollEvent, point};
        let (mut w, events) = page(columns());
        w.mouse(Mouse::Down, UP);
        w.wait(Duration::from_millis(500));
        w.update(|w, cx| {
            w.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(UP.0), px(UP.1)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
                    ..Default::default()
                }),
                cx,
            );
        });
        w.wait(Duration::from_millis(250));
        assert!(w.bounds("columns")[1] < -26.);
        assert_eq!(*events.borrow(), [RAISE]);
    }

    #[test]
    fn holding_repeats() {
        for stop in ["release", "leave", "exit", "hide", "deactivate", "limit"] {
            let value = Rc::new(Cell::new(6));
            let current = value.clone();
            let (mut w, events) = control_page(0., move |send| {
                stepper(
                    &StepperView {
                        value: current.get(),
                        ..columns()
                    },
                    send,
                )
                .into_any_element()
            });
            w.mouse(Mouse::Move, UP);
            w.mouse(Mouse::Down, UP);
            for (ms, count) in [(499, 0), (1, 1), (99, 1), (1, 2), (100, 3)] {
                w.wait(Duration::from_millis(ms));
                assert_eq!(*events.borrow(), vec![RAISE; count], "{ms} {stop}");
            }
            match stop {
                "release" => w.mouse(Mouse::Up, UP),
                "leave" => {
                    w.mouse(Mouse::Move, DOWN);
                    w.mouse(Mouse::Move, UP);
                }
                "exit" => w.update(|w, cx| {
                    w.dispatch_event(PlatformInput::MouseExited(Default::default()), cx);
                }),
                "hide" => {
                    w.visibility(WindowVisibility::Hidden);
                    w.visibility(WindowVisibility::Visible);
                }
                "deactivate" => w.deactivate(),
                _ => {
                    value.set(12);
                    w.update(|w, _| w.refresh());
                }
            }
            w.wait(Duration::from_secs(1));
            if stop != "release" {
                w.mouse(Mouse::Up, UP);
            }
            assert_eq!(*events.borrow(), [RAISE; 3], "{stop}");
        }
    }

    #[test]
    fn holding_steps_the_current_number_until_the_limit() {
        let value = Rc::new(Cell::new(6));
        let current = value.clone();
        let (mut w, events) = control_page(0., move |send| {
            let current = current.clone();
            stepper(
                &StepperView {
                    value: current.get(),
                    ..columns()
                },
                Rc::new(move |event, cx| {
                    current.set(current.get() + 1);
                    send(event, cx);
                    cx.refresh_windows();
                }),
            )
            .into_any_element()
        });
        w.mouse(Mouse::Down, UP);
        for next in 7..=12 {
            w.wait(Duration::from_millis(if next == 7 { 500 } else { 100 }));
            assert_eq!(
                w.tree().find("SpinButton", "Columns").number,
                Some(next.into())
            );
        }
        w.wait(Duration::from_secs(1));
        w.mouse(Mouse::Up, UP);
        assert_eq!(*events.borrow(), [RAISE; 6]);
        assert_eq!(value.get(), 12);
    }

    #[test]
    fn only_the_arrow_at_its_limit_is_dimmed() {
        let t = Theme::default().tokens;
        let live = Some(color(t.label_primary));
        let dim = Some(color(t.label_tertiary));
        for (value, expected) in [(12, [dim, live]), (2, [live, dim])] {
            let (mut w, _) = page(StepperView { value, ..columns() });
            assert_eq!(w.update(|_, cx| cx.global::<Probe>().arrows), expected);
        }
    }

    #[test]
    fn only_pressable_arrows_get_the_hand_cursor() {
        for (value, up, down) in [(12, false, true), (2, true, false), (6, true, true)] {
            let (mut w, _) = page(StepperView { value, ..columns() });
            for (at, hand) in [((74., 12.), false), (UP, up), (DOWN, down)] {
                w.mouse(Mouse::Move, at);
                assert_eq!(
                    w.cursor() == Some(gpui::CursorStyle::PointingHand),
                    hand,
                    "{value} {at:?}"
                );
            }
        }
    }

    fn platform(w: &mut TestWindow, platform: PlatformKind) {
        w.update(|w, cx| {
            cx.global_mut::<Theme>().platform = platform;
            w.refresh();
        });
    }

    #[test]
    fn only_windows_offers_set_value() {
        let (mut w, _) = page(gap());
        for os in [PlatformKind::Mac, PlatformKind::Windows] {
            platform(&mut w, os);
            let tree = w.tree();
            let node = tree.find("SpinButton", "Size");
            assert_eq!(
                node.actions.contains(&"SetValue".into()),
                os == PlatformKind::Windows
            );
            assert!(node.actions.contains(&"Increment".into()));
            assert!(node.actions.contains(&"Decrement".into()));
        }
    }

    #[test]
    fn windows_accepts_plain_numbers_with_or_without_the_unit() {
        for view in [gap(), columns()] {
            let (mut w, events) = page(view.clone());
            platform(&mut w, PlatformKind::Windows);
            let mut expected = Vec::new();
            for (text, value) in [
                (" 7.625 ", 7.625),
                ("9", 9.),
                ("-0.5", -0.5),
                ("8 pt", 8.),
                ("6.125pt", 6.125),
            ] {
                w.reader(
                    &view.caption,
                    SetValue,
                    Some(ActionData::Value(text.into())),
                );
                if !text.ends_with("pt") || view.unit.is_some() {
                    expected.push(UiEvent::SetNumber {
                        number: view.number,
                        value,
                    });
                }
                assert_eq!(*events.borrow(), expected, "{text}");
            }
            for text in [
                "", "pt", "9 px", "3 pt pt", "2 3", "1e2", "NaN", "inf", "7.2.1", "pt 2",
            ] {
                w.reader(
                    &view.caption,
                    SetValue,
                    Some(ActionData::Value(text.into())),
                );
                assert_eq!(*events.borrow(), expected, "{text}");
            }
        }
    }

    #[test]
    fn up_and_down_step() {
        let (mut w, events) = page(columns());
        w.press("tab up up down");
        assert_eq!(*events.borrow(), [RAISE, RAISE, LOWER]);
        w.press("tab up down");
        assert_eq!(w.focus_label(), "Other");
        assert_eq!(events.borrow().len(), 3);
        for (value, blocked, event) in [(12, UP, LOWER), (2, DOWN, RAISE)] {
            let (mut w, events) = page(StepperView { value, ..columns() });
            w.click(blocked);
            w.press("up down");
            assert_eq!(*events.borrow(), [event]);
            let t = Theme::default().tokens;
            assert_eq!(arrow_ink(&t, false), t.label_tertiary);
            assert_eq!(arrow_ink(&t, true), t.label_primary);
        }
    }

    #[test]
    fn a_reader_gets_one_number() {
        for (mut view, caption, spoken) in [
            (columns(), "Columns", "Columns 6"),
            (gap(), "Size", "Size 8 pt"),
            (columns(), "列数", "列数 6"),
            (gap(), "大小", "大小 8 pt"),
        ] {
            view.caption = caption.into();
            let (mut w, events) = page(view.clone());
            let tree = w.tree();
            assert_eq!(tree.all("SpinButton").len(), 1);
            let node = tree.find("SpinButton", caption);
            assert_eq!(tree.texts().join(" "), format!("{spoken} Other"));
            assert_eq!(node.number, Some(view.value.into()));
            assert!(node.children.is_empty());
            assert!(!node.actions.iter().any(|a| a == "Click"));
            w.update(|_, cx| {
                let nodes = cx.global::<Probe>().nodes.borrow();
                let n = &nodes[caption];
                assert_eq!(
                    (
                        n.min_numeric_value(),
                        n.max_numeric_value(),
                        n.numeric_value_step()
                    ),
                    (Some(view.min.into()), Some(view.max.into()), Some(1.))
                );
            });
            for action in [Increment, Decrement] {
                assert!(node.actions.contains(&format!("{action:?}")));
                w.reader(caption, action, None);
            }
            platform(&mut w, PlatformKind::Windows);
            let tree = w.tree();
            let node = tree.find("SpinButton", caption);
            assert!(node.actions.contains(&"SetValue".into()));
            w.reader(caption, SetValue, Some(ActionData::NumericValue(7.625)));
            let number = view.number;
            assert_eq!(
                *events.borrow(),
                [
                    UiEvent::Step { number, up: true },
                    UiEvent::Step { number, up: false },
                    UiEvent::SetNumber {
                        number,
                        value: 7.625
                    }
                ]
            );
        }
    }

    #[test]
    fn gaps_off_dims_the_gap() {
        let (mut w, events) = page(StepperView {
            enabled: false,
            ..gap()
        });
        assert_eq!(w.tree().all("SpinButton").len(), 1);
        w.update(|w, cx| {
            let probe = cx.global::<Probe>();
            assert!(probe.labels.contains_key("8"));
            let nodes = probe.nodes.borrow();
            let n = &nodes["Size"];
            assert!(n.is_disabled());
            assert!(
                ![Focus, Click, Increment, Decrement, SetValue]
                    .iter()
                    .any(|a| n.supports_action(*a))
            );
            assert!(
                shapes(w)
                    .iter()
                    .any(|q| (q.background.as_solid().unwrap().a - 0.42).abs() < 0.01)
            );
        });
        w.click(UP);
        w.press("tab up down");
        assert_eq!(w.focus_label(), "Other");
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn arrow_presses_at_the_edge_stay_put() {
        for (top, event) in [(191., RAISE), (177., LOWER)] {
            let (mut w, events) =
                control_page(top, |send| stepper(&columns(), send).into_any_element());
            w.mouse(Mouse::Down, (102., 197.));
            w.wait(Duration::from_millis(80));
            w.mouse(Mouse::Up, (102., 197.));
            assert_eq!(*events.borrow(), [event]);
            assert_eq!(w.bounds("columns")[1], top);
        }
    }

    #[test]
    fn the_value_box_has_padding_around_the_drawn_line() {
        let (mut w, _) = page(columns());
        w.scale_factor(1.25);
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 1.5;
            w.refresh();
        });
        let height = w.bounds("columns")[3];
        // One 34-pixel text line, two 4-pixel insets and two 1-pixel borders.
        assert!((height - 44. / 1.25).abs() < 0.01, "{height}");
    }

    #[test]
    fn large_numbers_fit_the_field() {
        let (mut w, _) = page(StepperView { value: 64, ..gap() });
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 2.25;
            w.refresh();
        });
        assert!(w.update(|_, cx| cx.global::<Probe>().labels.contains_key("64")));
        assert_eq!(fit::problems(&mut w), Vec::<String>::new());
    }
}
