mod a11y;
mod element;
pub(crate) mod model;

use crate::ui::{
    menu::{Menu, MenuEntry, MenuEvent, MenuKind},
    text::line_height,
    theme::{FocusRingStyle, Theme, color},
};
use gpui::{
    App, BoxShadow, ClipboardItem, Context, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Render,
    SharedString, Subscription, Window, anchored, deferred, div, prelude::*, px,
};
use model::{Edit, FieldModel, command};
use orthant_core::{identity::PlatformKind, strings::Strings};
use std::{cell::RefCell, rc::Rc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldEvent {
    Changed,
    Submit,
    Cancel,
}

type PendingEdit = Box<dyn FnOnce(&mut TextField, &mut Window, &mut Context<TextField>)>;

pub(crate) struct TextField {
    focus: FocusHandle,
    model: FieldModel,
    name: SharedString,
    strings: Strings,
    layout: Rc<RefCell<Option<element::Layout>>>,
    dragging: bool,
    menu: Option<(Point<Pixels>, Entity<Menu>, Subscription)>,
    pending: Option<Vec<PendingEdit>>,
    visibility: Option<Subscription>,
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn palette_shortcut(platform: PlatformKind, key: &gpui::Keystroke) -> bool {
    platform == PlatformKind::Mac
        && key.key == "space"
        && key.modifiers
            == gpui::Modifiers {
                control: true,
                platform: true,
                ..Default::default()
            }
}

impl TextField {
    pub fn new(
        text: &str,
        name: impl Into<SharedString>,
        strings: Strings,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            model: FieldModel::new(text),
            name: name.into(),
            strings,
            layout: Rc::default(),
            dragging: false,
            menu: None,
            pending: None,
            visibility: None,
        }
    }

    pub fn text(&self) -> &str {
        self.model.text()
    }

    fn anchor(&self) -> usize {
        let range = self.model.selection();
        if self.model.caret() == range.end {
            range.start
        } else {
            range.end
        }
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut FieldModel),
    ) {
        let old = self.text().to_owned();
        change(&mut self.model);
        if old != self.text() {
            cx.emit(FieldEvent::Changed);
        }
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    // Keep the handler and its mark alive until the platform has delivered its
    // final replacement. The window waits for this before hiding the HWND.
    pub(crate) fn leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<()>> {
        self.end_composition(window, cx);
        let Some(pending) = &mut self.pending else {
            self.menu = None;
            self.dragging = false;
            return None;
        };
        let (tx, rx) = async_channel::bounded(1);
        pending.push(Box::new(move |field, _, _| {
            field.menu = None;
            field.dragging = false;
            let _ = tx.try_send(());
        }));
        Some(rx)
    }

    fn after_composition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.end_composition(window, cx);
        if let Some(pending) = &mut self.pending {
            pending.push(Box::new(edit));
        } else {
            edit(self, window, cx);
        }
    }

    pub fn end_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.model.composing().is_none() {
            return;
        }
        self.pending = Some(Vec::new());
        cx.notify();
        let field = cx.entity();
        let finish = move |window: &mut Window, cx: &mut App| {
            // A foreground task runs outside the platform's frame callback.
            window
                .spawn(cx, async move |cx| {
                    #[cfg(target_os = "macos")]
                    element::discard_mark(cx);
                    let _ = cx.update(|window, cx| {
                        field.update(cx, |field, cx| field.finish(window, cx))
                    });
                })
                .detach();
        };
        if Theme::get(cx).platform == PlatformKind::Windows && window.is_visible() {
            // GPUI polls accepts_text_input after WM_PAINT, and completes
            // the composition synchronously when it gets false.
            self.visibility = Some(cx.observe_window_visibility(
                window,
                |field, visibility, window, cx| {
                    if !visibility.is_visible() {
                        // A minimized window stops getting frame callbacks.
                        field.finish(window, cx);
                    }
                },
            ));
            window.on_next_frame(finish);
        } else {
            finish(window, cx);
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visibility = None;
        let Some(pending) = self.pending.take() else {
            return;
        };
        self.unmark_text(window, cx);
        for edit in pending {
            edit(self, window, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let platform = Theme::get(cx).platform;
        if palette_shortcut(platform, &event.keystroke) {
            cx.stop_propagation();
            window.show_character_palette();
            return;
        }
        let Some(edit) = command(platform, &event.keystroke) else {
            return;
        };
        cx.stop_propagation();
        match edit {
            Edit::Submit | Edit::Cancel => {
                if self.model.composing().is_none() && self.pending.is_none() {
                    cx.emit(if edit == Edit::Submit {
                        FieldEvent::Submit
                    } else {
                        FieldEvent::Cancel
                    });
                }
            }
            _ => self.after_composition(window, cx, move |f, w, cx| f.perform(edit, w, cx)),
        }
    }

    fn perform(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let platform = Theme::get(cx).platform;
        match edit {
            Edit::Cut | Edit::Copy => {
                let range = self.model.selection();
                if !range.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.text()[range.clone()].to_owned(),
                    ));
                    if edit == Edit::Cut {
                        self.edit(window, cx, |m| m.insert(Some(range), ""));
                    }
                }
            }
            Edit::Paste => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
            }
            _ => self.edit(window, cx, |m| {
                m.apply(platform, &edit);
            }),
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The automatic focus on mouse down would take focus back from the menu.
        window.prevent_default();
        self.focus.focus(window, cx);
        let position = event.position;
        if event.button == MouseButton::Right {
            self.after_composition(window, cx, move |f, w, cx| f.open_menu(position, w, cx));
            return;
        }
        self.dragging = event.click_count == 1;
        let shift = event.modifiers.shift;
        let count = event.click_count;
        self.after_composition(window, cx, move |f, w, cx| {
            let Some(at) = f.index_at(position.x, count == 2, w, cx) else {
                return;
            };
            let anchor = if shift { f.anchor() } else { at };
            f.edit(w, cx, |m| match count {
                2 => m.select_word_at(at),
                3.. => m.select(0, m.text().len()),
                _ => m.select(anchor, at),
            });
        });
    }

    fn drag(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.after_composition(window, cx, move |f, w, cx| {
            if let Some(at) = f.index_at(x, false, w, cx) {
                let anchor = f.anchor();
                f.edit(w, cx, |m| m.select(anchor, at));
            }
        });
    }

    fn open_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.strings;
        let copy = if Theme::get(cx).platform == PlatformKind::Windows {
            s.menu_copy_windows()
        } else {
            s.menu_copy()
        };
        let selected = !self.model.selection().is_empty();
        let paste = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| !text.is_empty());
        let items = [
            (s.menu_cut(), selected, Edit::Cut),
            (copy, selected, Edit::Copy),
            (s.menu_paste(), paste, Edit::Paste),
            (
                s.menu_select_all(),
                !self.text().is_empty(),
                Edit::SelectAll,
            ),
        ];
        let entries = items
            .iter()
            .map(|(label, enabled, _)| MenuEntry {
                text: label.clone().into(),
                lang: None,
                chosen: false,
                enabled: *enabled,
            })
            .collect();
        let menu = cx.new(|cx| Menu::new(MenuKind::Commands, entries, None, cx));
        let subscription = cx.subscribe_in(&menu, window, move |field, _, event, window, cx| {
            field.menu = None;
            field.focus.focus(window, cx);
            if let MenuEvent::Pick(index) = *event {
                field.perform(items[index].2, window, cx);
            }
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);
        self.menu = Some((at, menu, subscription));
        cx.notify();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let line = px(line_height(12.5, 1.43, theme.text_scale));
        let stroke = |width, ink| BoxShadow::new(px(0.), px(0.), ink).spread_radius(px(width));
        let ring = match t.focus_ring {
            FocusRingStyle::Halo => vec![stroke(3., color(t.accent).opacity(0.5))],
            FocusRingStyle::DoubleStroke => vec![
                stroke(3., color(t.focus_outer)),
                stroke(1., color(t.focus_inner)),
            ],
        };
        let field = div()
            .id("field")
            .debug_selector(|| "field".into())
            .track_focus(&self.focus)
            .focus_visible(|style| style.shadow(ring))
            .cursor(gpui::CursorStyle::IBeam)
            .bg(color(t.content_background))
            .border_1()
            .border_color(color(t.keycap_border))
            .rounded(px(6.))
            .w(px(242.))
            .h(line + px(14.))
            .flex_shrink_0()
            .px(px(7.))
            .py(px(6.))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down_out(cx.listener(|field, _, window, cx| {
                if field.focus.is_focused(window) && field.model.composing().is_some() {
                    window.prevent_default();
                    field.after_composition(window, cx, |field, window, cx| {
                        if field.focus.is_focused(window) {
                            window.blur(cx);
                        }
                    });
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|f, _, _, _| f.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|f, _, _, _| f.dragging = false),
            )
            .child(
                div()
                    .w_full()
                    .h(line)
                    .overflow_hidden()
                    .child(self.line(cx)),
            )
            .when_some(self.menu.as_ref(), |field, (at, menu, _)| {
                field.child(
                    deferred(
                        anchored()
                            .position(*at)
                            .snap_to_window_with_margin(px(24.))
                            .child(menu.clone()),
                    )
                    .with_priority(1),
                )
            });
        self.accessible(field, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        testing::{Mouse, TestWindow},
        theme::Theme,
    };
    use gpui::{Bounds, ClipboardItem, MouseButton, MouseDownEvent, Pixels, PlatformInput, point};
    use orthant_core::{identity::PlatformKind, languages::Lang};
    use std::{cell::RefCell, ops::Range, rc::Rc, time::Duration};

    pub(super) fn open(text: &str) -> (TestWindow, Rc<RefCell<Vec<FieldEvent>>>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let text = text.to_owned();
        let view = TestWindow::open((420., 260.), move |window, cx| {
            let field = TextField::new(
                &text,
                "Name",
                Strings {
                    lang: Lang::En,
                    app: "OrthantDev",
                },
                cx,
            );
            field.focus.focus(window, cx);
            let entity = cx.entity();
            App::subscribe(cx, &entity, move |_, event, _| {
                sink.borrow_mut().push(*event)
            })
            .detach();
            field
        });
        (view, events)
    }

    pub(super) fn update<R>(
        view: &mut TestWindow,
        f: impl FnOnce(&mut TextField, &mut Window, &mut Context<TextField>) -> R,
    ) -> R {
        view.update(|window, cx| {
            window
                .root::<TextField>()
                .unwrap()
                .unwrap()
                .update(cx, |field, cx| f(field, window, cx))
        })
    }

    fn selection(view: &mut TestWindow) -> Range<usize> {
        update(view, |f, _, _| f.model.selection())
    }

    fn bounds(view: &mut TestWindow, range: Range<usize>) -> Bounds<Pixels> {
        update(view, |f, w, cx| {
            f.bounds_for_range(range, Bounds::default(), w, cx)
        })
        .expect("laid out range")
    }

    #[test]
    fn typing_is_drawn_and_reported() {
        let (mut view, events) = open("");
        view.type_text("ab字");
        assert_eq!(view.tree().find("TextInput", "Name").value, "ab字");
        assert!(bounds(&mut view, 0..3).size.width > px(0.));
        view.press("left right backspace");
        assert_eq!(view.tree().find("TextInput", "Name").value, "ab");
        assert_eq!(events.borrow().as_slice(), [FieldEvent::Changed; 4]);
    }

    #[test]
    fn the_caret_stays_in_view() {
        let (mut view, _) = open("");
        view.type_text(&"W".repeat(60));
        let [x, _, width, _] = view.bounds("field");
        assert_eq!(width, 242.);
        let (home, end) = if cfg!(target_os = "windows") {
            ("home", "end")
        } else {
            ("cmd-left", "cmd-right")
        };
        for (key, at) in [("", 60), (home, 0), (end, 60)] {
            if !key.is_empty() {
                view.press(key);
            }
            assert_eq!(selection(&mut view), at..at);
            let caret = bounds(&mut view, at..at);
            let left = f32::from(caret.left());
            assert!((x + 8. ..=x + width - 9.).contains(&left), "{key}: {left}");
            assert!(view.update(|w, _| w.painted_quads().iter().any(|quad| {
                let scale = w.scale_factor();
                (quad.bounds.origin.x.0 / scale - left).abs() < 1.
                    && quad.bounds.size.width.0 / scale <= 2.
                    && quad.bounds.size.height.0 / scale >= 17.
            })));
        }
    }

    #[test]
    fn the_mouse_selects() {
        let (mut view, _) = open("Wide word");
        view.click((8., 16.));
        assert_eq!(selection(&mut view), 0..0);
        let x = |v: &mut TestWindow, at| f32::from(bounds(v, at..at).left());
        let one = x(&mut view, 1);
        let four = x(&mut view, 4);
        view.mouse(Mouse::Down, (one - 0.5, 16.));
        assert_eq!(selection(&mut view), 1..1);
        view.mouse(Mouse::Move, (four + 0.5, 16.));
        assert_eq!(selection(&mut view), 1..4);
        view.mouse(Mouse::Move, (290., 16.));
        view.mouse(Mouse::Up, (290., 16.));
        assert_eq!(selection(&mut view), 1..9);
        let down = |view: &mut TestWindow, at, shift, count| {
            view.update(|window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(at), px(16.)),
                        modifiers: gpui::Modifiers {
                            shift,
                            ..Default::default()
                        },
                        click_count: count,
                        first_mouse: false,
                    }),
                    cx,
                );
            });
            view.mouse(Mouse::Up, (at, 16.));
        };
        down(&mut view, four, true, 1);
        assert_eq!(selection(&mut view), 1..4);
        let seven = x(&mut view, 7);
        down(&mut view, seven, false, 2);
        assert_eq!(selection(&mut view), 5..9);
        view.mouse(Mouse::Down, (seven, 16.));
        view.mouse(Mouse::Move, (-10., 16.));
        view.mouse(Mouse::Up, (-10., 16.));
        assert_eq!(selection(&mut view), 0..7);
    }

    #[test]
    fn composed_text_is_underlined_with_the_list_at_the_caret() {
        let (mut view, _) = open("left!");
        update(&mut view, |f, w, cx| {
            f.replace_and_mark_text_in_range(Some(4..4), "中ab", Some(2..2), w, cx)
        });
        assert_eq!(selection(&mut view), 8..8);
        let marked = bounds(&mut view, 4..7);
        let caret = bounds(&mut view, 6..6);
        assert!(caret.left() > marked.left() && caret.left() < marked.right());
        update(&mut view, |f, w, cx| {
            let mark = f.marked_text_range(w, cx);
            let selection = f.selected_text_range(false, w, cx).unwrap();
            let candidate = gpui::PlatformInputHandler::compute_ime_candidate_bounds(
                mark,
                &selection,
                |range| f.bounds_for_range(range, Bounds::default(), w, cx),
            );
            assert_eq!(candidate, Some(caret));
        });
        assert_eq!(caret.top(), px(7.));
        assert_eq!(caret.bottom(), px(25.));
        update(&mut view, |f, w, cx| {
            assert_eq!(f.marked_text_range(w, cx), Some(4..7));
            assert_eq!(f.character_index_for_point(caret.center(), w, cx), Some(6));
            let lines = w.painted_underlines();
            assert_eq!(lines.len(), 1);
            let line = lines[0].bounds;
            assert!((line.origin.x.0 / w.scale_factor() - f32::from(marked.left())).abs() < 1.);
            assert!(
                (line.size.width.0 / w.scale_factor() - f32::from(marked.size.width)).abs() < 1.
            );
            f.replace_and_mark_text_in_range(None, "😀a", Some(2..2), w, cx);
            assert_eq!(f.model.caret(), 8);
            assert!(f.bounds_for_range(4..4, Bounds::default(), w, cx).is_none());
            f.replace_text_in_range(None, "好", w, cx);
            assert_eq!(f.text(), "left好!");
        });
        assert!(view.update(|w, _| w.painted_underlines().is_empty()));
    }

    #[test]
    fn return_and_esc_belong_to_the_input_method() {
        let (mut view, events) = open("");
        update(&mut view, |f, w, cx| {
            f.replace_and_mark_text_in_range(None, "ni", None, w, cx)
        });
        view.press("enter escape");
        assert_eq!(events.borrow().as_slice(), [FieldEvent::Changed]);
        update(&mut view, |f, w, cx| f.unmark_text(w, cx));
        view.press("enter escape");
        assert_eq!(
            events.borrow().as_slice(),
            [FieldEvent::Changed, FieldEvent::Submit, FieldEvent::Cancel]
        );
    }

    #[test]
    fn the_input_method_finishes_before_a_move() {
        for mouse in [true, false] {
            let (mut view, _) = open("a");
            update(&mut view, |f, w, cx| {
                cx.set_global(Theme {
                    platform: PlatformKind::Windows,
                    ..Theme::default()
                });
                f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
            });
            if mouse {
                view.click((8., 16.));
            } else {
                view.press("left");
            }
            update(&mut view, |f, w, cx| {
                assert!(!f.accepts_text_input(w, cx));
                assert_eq!(f.marked_text_range(w, cx), Some(1..3));
                f.replace_text_in_range(None, "你", w, cx);
            });
            view.wait(Duration::from_millis(40));
            update(&mut view, |f, w, cx| {
                assert!(f.accepts_text_input(w, cx));
                assert_eq!(f.text(), "a你");
                assert_eq!(f.model.caret(), if mouse { 0 } else { 1 });
            });
        }
    }

    #[test]
    fn a_click_outside_finishes_the_mark_before_focus_leaves() {
        let (mut view, _) = open("a");
        update(&mut view, |f, w, cx| {
            cx.set_global(Theme {
                platform: PlatformKind::Windows,
                ..Theme::default()
            });
            f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
        });
        view.click((310., 80.));
        update(&mut view, |f, w, cx| {
            assert!(!f.accepts_text_input(w, cx));
            assert!(f.focus.is_focused(w));
            assert_eq!(f.marked_text_range(w, cx), Some(1..3));
            f.replace_text_in_range(None, "你", w, cx);
        });
        view.wait(Duration::from_millis(40));
        update(&mut view, |f, w, cx| {
            assert!(f.marked_text_range(w, cx).is_none());
            assert_eq!(f.text(), "a你");
        });
    }

    #[test]
    fn paste_waits_for_the_input_method() {
        let (mut view, _) = open("a");
        update(&mut view, |f, w, cx| {
            cx.set_global(Theme {
                platform: PlatformKind::Windows,
                ..Theme::default()
            });
            f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
            f.paste(ClipboardItem::new_string("x".into()), w, cx);
            assert!(!f.accepts_text_input(w, cx));
            assert_eq!(f.marked_text_range(w, cx), Some(1..3));
            f.replace_text_in_range(None, "你", w, cx);
        });
        view.wait(Duration::from_millis(40));
        assert_eq!(view.tree().find("TextInput", "Name").value, "a你x");
    }

    #[test]
    fn pasting_one_letter_has_its_own_undo_step() {
        let (mut view, _) = open("");
        view.type_text("a");
        view.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("x".into())));
        view.press(if cfg!(target_os = "windows") {
            "ctrl-v"
        } else {
            "cmd-v"
        });
        assert_eq!(view.tree().find("TextInput", "Name").value, "ax");
        view.press(if cfg!(target_os = "windows") {
            "ctrl-z"
        } else {
            "cmd-z"
        });
        assert_eq!(view.tree().find("TextInput", "Name").value, "a");
    }

    #[test]
    fn the_mac_character_palette_has_its_shortcut() {
        let mut key = gpui::Keystroke {
            key: "space".to_owned(),
            key_char: Some(" ".to_owned()),
            modifiers: gpui::Modifiers {
                control: true,
                platform: true,
                ..Default::default()
            },
        };
        assert!(palette_shortcut(PlatformKind::Mac, &key));
        assert!(!palette_shortcut(PlatformKind::Windows, &key));
        key.modifiers.control = false;
        assert!(!palette_shortcut(PlatformKind::Mac, &key));
    }

    #[test]
    fn right_click_gives_the_menu_the_keyboard() {
        let (mut view, events) = open("abc");
        view.mouse(Mouse::RightDown, (40., 16.));
        view.mouse(Mouse::Up, (40., 16.));
        assert!(update(&mut view, |f, w, cx| f
            .menu
            .as_ref()
            .unwrap()
            .1
            .focus_handle(cx)
            .is_focused(w)));
        view.click((70., 40.));
        assert_eq!(view.tree().all("MenuItem").len(), 4, "disabled pick");
        view.press("enter");
        assert_eq!(selection(&mut view), 0..3);
        assert!(view.tree().all("MenuItem").is_empty());
        view.mouse(Mouse::RightDown, (40., 16.));
        view.mouse(Mouse::Up, (40., 16.));
        view.press("escape");
        assert!(update(&mut view, |f, w, _| f.focus.is_focused(w)));
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn a_double_click_on_the_right_half_still_selects_the_word() {
        let (mut view, _) = open("Wide word");
        let end = bounds(&mut view, 4..4).left();
        view.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(end - px(1.), px(16.)),
                    modifiers: gpui::Modifiers::none(),
                    click_count: 2,
                    first_mouse: false,
                }),
                cx,
            );
        });
        assert_eq!(selection(&mut view), 0..4);
    }

    #[test]
    fn the_right_click_menu_offers_what_fits() {
        let (mut view, _) = open("abc");
        let show = |view: &mut TestWindow| {
            view.mouse(Mouse::RightDown, (40., 16.));
            view.mouse(Mouse::Up, (40., 16.));
            view.tree()
        };
        let tree = show(&mut view);
        let items = tree.all("MenuItem");
        assert_eq!(
            items.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(),
            ["Cut", "Copy", "Paste", "Select All"]
        );
        let enabled = |node: &&crate::ui::testing::Node| node.actions.iter().any(|a| a == "Click");
        assert_eq!(
            items.iter().map(enabled).collect::<Vec<_>>(),
            [false, false, false, true]
        );
        let pick = |view: &mut TestWindow, index: usize| {
            let [x, y, width, h] = view.bounds("menu");
            view.click((
                x + width / 2.,
                y + 5. + (h - 10.) * (index as f32 + 0.5) / 4.,
            ));
            assert!(view.tree().all("MenuItem").is_empty());
            assert!(update(view, |f, w, _| f.focus.is_focused(w)));
        };
        pick(&mut view, 3);
        assert_eq!(selection(&mut view), 0..3);
        let tree = show(&mut view);
        assert_eq!(
            tree.all("MenuItem").iter().map(enabled).collect::<Vec<_>>(),
            [true, true, false, true]
        );
        pick(&mut view, 1);
        assert_eq!(
            view.update(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some("abc")
        );
        show(&mut view);
        pick(&mut view, 0);
        assert_eq!(view.tree().find("TextInput", "Name").value, "");
        let tree = show(&mut view);
        assert!(enabled(&tree.all("MenuItem")[2]));
        pick(&mut view, 2);
        assert_eq!(view.tree().find("TextInput", "Name").value, "abc");
    }
}
