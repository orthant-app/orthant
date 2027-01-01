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
use std::{cell::RefCell, ops::Range, rc::Rc, time::Duration};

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
    drag_word: Option<Range<usize>>,
    menu: Option<(Point<Pixels>, Entity<Menu>, Subscription)>,
    pending: Option<Vec<PendingEdit>>,
    completion: u64,
    deadline: Option<gpui::Task<()>>,
    blink: Option<gpui::Task<()>>,
    caret_on: bool,
    observing: bool,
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
            drag_word: None,
            menu: None,
            pending: None,
            completion: 0,
            deadline: None,
            blink: None,
            caret_on: false,
            observing: false,
        }
    }

    pub fn text(&self) -> &str {
        self.model.text()
    }

    fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.observing {
            return;
        }
        self.observing = true;
        cx.observe_window_visibility(window, |field, visibility, window, cx| {
            if !visibility.is_visible() {
                // A minimized window stops getting frame callbacks.
                field.finish(field.completion, window, cx);
                field.blink = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |field, _, cx| {
            field.blink = None;
            cx.notify();
        })
        .detach();
        cx.on_blur(&self.focus, window, |field, _, _| field.blink = None)
            .detach();
    }

    fn has_keyboard(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && window.is_window_active() && window.is_visible()
    }

    fn update_caret(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.has_keyboard(window) || !self.model.selection().is_empty() {
            self.blink = None;
            self.caret_on = false;
        } else if self.blink.is_none() {
            self.caret_on = true;
            self.blink = Some(cx.spawn(async move |field, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    if field
                        .update(cx, |field, cx| {
                            field.caret_on = !field.caret_on;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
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
        if self.menu.is_some() {
            return;
        }
        let old = self.text().to_owned();
        change(&mut self.model);
        self.blink = None;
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
            self.blink = None;
            self.dragging = false;
            return None;
        };
        let (tx, rx) = async_channel::bounded(1);
        pending.push(Box::new(move |field, _, _| {
            field.menu = None;
            field.blink = None;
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
        let completion = self.completion;
        let timer = cx.background_executor().timer(Duration::from_millis(250));
        self.deadline = Some(cx.spawn_in(window, async move |field, cx| {
            timer.await;
            let _ = field.update_in(cx, |field, window, cx| field.finish(completion, window, cx));
        }));
        cx.notify();
        let field = cx.entity();
        let finish = move |window: &mut Window, cx: &mut App| {
            // A foreground task runs outside the platform's frame callback.
            window
                .spawn(cx, async move |cx| {
                    #[cfg(target_os = "macos")]
                    if cx
                        .update(|_, cx| field.read(cx).completion == completion)
                        .unwrap_or(false)
                    {
                        element::discard_mark(cx);
                    }
                    let _ = cx.update(|window, cx| {
                        field.update(cx, |field, cx| field.finish(completion, window, cx))
                    });
                })
                .detach();
        };
        if Theme::get(cx).platform == PlatformKind::Windows && window.is_visible() {
            // GPUI polls accepts_text_input after WM_PAINT, and completes
            // the composition synchronously when it gets false.
            window.on_next_frame(finish);
        } else {
            finish(window, cx);
        }
    }

    fn finish(&mut self, completion: u64, window: &mut Window, cx: &mut Context<Self>) {
        // The frame may arrive after its deadline, even during the next mark.
        if completion != self.completion {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        self.completion += 1;
        self.deadline = None;
        self.unmark_text(window, cx);
        for edit in pending {
            edit(self, window, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let platform = Theme::get(cx).platform;
        if self.menu.is_some() {
            return;
        }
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
            _ => self.command(edit, window, cx),
        }
    }

    fn command(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_none() {
            self.after_composition(window, cx, move |f, w, cx| f.perform(edit, w, cx));
        }
    }

    fn perform(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return;
        }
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

    fn outside_press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus.is_focused(window) || self.model.composing().is_none() {
            return;
        }
        self.end_composition(window, cx);
        if !window.visual_viewport_bounds().contains(&event.position) {
            window.prevent_default();
            return;
        }
        // Let the press choose its normal focus target, but keep the input
        // handler installed for the frame which completes the composition.
        cx.defer_in(window, |field, window, cx| {
            if field.focus.is_focused(window) {
                return;
            }
            let target = window.focused(cx);
            field.focus.focus(window, cx);
            field.after_composition(window, cx, move |field, window, cx| {
                if field.focus.is_focused(window) {
                    if let Some(target) = target {
                        target.focus(window, cx);
                    } else {
                        window.blur(cx);
                    }
                }
            });
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The automatic focus on mouse down would take focus back from the menu.
        window.prevent_default();
        let focused = self.focus.is_focused(window);
        self.focus.focus(window, cx);
        let position = event.position;
        if event.button == MouseButton::Right {
            self.after_composition(window, cx, move |f, w, cx| {
                f.secondary_click(position, focused, w, cx);
            });
            return;
        }
        let shift = event.modifiers.shift;
        let count = event.click_count;
        self.dragging = count <= 2;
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
            // Moves queued behind the same mark may run after mouse-up.
            f.drag_word = (count == 2).then(|| f.model.selection());
        });
    }

    fn secondary_click(
        &mut self,
        position: Point<Pixels>,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(at) = self.index_at(position.x, false, window, cx) {
            let selection = self.model.selection();
            let on_selection = (selection.start..=selection.end).contains(&at);
            match Theme::get(cx).platform {
                PlatformKind::Mac if !focused || !on_selection => {
                    let word = self.index_at(position.x, true, window, cx).unwrap();
                    self.edit(window, cx, |m| {
                        if word == m.text().len() {
                            m.select(word, word);
                        } else {
                            m.select_word_at(word);
                        }
                    });
                }
                PlatformKind::Windows if !focused => self.edit(window, cx, |m| m.select(at, at)),
                _ => {}
            }
        }
        self.open_menu(position, window, cx);
    }

    fn drag(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        self.after_composition(window, cx, move |f, w, cx| {
            let Some(at) = f.index_at(x, f.drag_word.is_some(), w, cx) else {
                return;
            };
            if let Some(first) = f.drag_word.clone() {
                f.edit(w, cx, |m| {
                    m.select_word_at(at);
                    let last = m.selection();
                    if last.start < first.start {
                        m.select(first.end, last.start);
                    } else {
                        m.select(first.start, last.end);
                    }
                });
            } else {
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
        self.observe_window(window, cx);
        self.update_caret(window, cx);
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let line = window.pixel_snap(px(line_height(12.5, 1.43, theme.text_scale)));
        let inset = px(6.);
        let height = line + 2. * (window.pixel_snap(inset) + window.pixel_snap(px(1.)));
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
            .h(height)
            .flex_shrink_0()
            .px(px(7.))
            .py(inset)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down_out(cx.listener(Self::outside_press))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|f, _, _, _| f.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|f, _, _, _| f.dragging = false),
            )
            .child(div().w_full().h(line).child(self.line(cx)))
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
        #[cfg(target_os = "macos")]
        let field = field.when(self.menu.is_none(), |field| {
            use crate::platform::mac::menu::FieldEdit;
            field.on_action(cx.listener(|field, edit: &FieldEdit, window, cx| {
                field.command(edit.0, window, cx);
            }))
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
    use std::{
        cell::{Cell, RefCell},
        ops::Range,
        rc::Rc,
        time::Duration,
    };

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
    fn the_edit_box_fits_its_drawn_line_and_insets() {
        let (mut w, _) = open("Text");
        w.scale_factor(1.25);
        let height = w.bounds("field")[3];
        // One 22-pixel line, two 7-pixel insets and two 1-pixel borders.
        assert!((height - 38. / 1.25).abs() < 0.01, "{height}");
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

    #[test]
    fn the_open_menu_blocks_keys_and_direct_edits() {
        let (mut view, events) = open("abc");
        update(&mut view, |f, w, cx| {
            f.set_selected_text_range(0..3, w, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("x".into()));
        });
        view.mouse(Mouse::RightDown, (12., 16.));
        view.mouse(Mouse::Up, (12., 16.));
        view.press("backspace left cmd-v ctrl-v");
        assert_eq!(selection(&mut view), 0..3);
        update(&mut view, |f, w, cx| {
            f.perform(Edit::Cut, w, cx);
            assert_eq!(f.text(), "abc");
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("x")
            );
            f.paste(ClipboardItem::new_string("y".into()), w, cx);
            f.set_selected_text_range(0..0, w, cx);
            f.replace_text_in_range(None, "z", w, cx);
            f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
            assert!(!f.accepts_text_input(w, cx));
            assert_eq!(f.text(), "abc");
            assert_eq!(f.model.selection(), 0..3);
            assert!(f.model.composing().is_none());
        });
        assert!(events.borrow().is_empty());
        view.press("enter");
        assert_eq!(view.tree().find("TextInput", "Name").value, "");
    }

    #[test]
    fn right_click_uses_the_platform_and_the_previous_focus() {
        for platform in [PlatformKind::Mac, PlatformKind::Windows] {
            for focused in [true, false] {
                for at in [2, 7] {
                    let (mut view, _) = open("wide word");
                    update(&mut view, |f, w, cx| {
                        cx.set_global(Theme {
                            platform,
                            ..Theme::default()
                        });
                        f.set_selected_text_range(1..3, w, cx);
                        if !focused {
                            w.blur(cx);
                        }
                    });
                    let x = f32::from(bounds(&mut view, at..at).left());
                    view.mouse(Mouse::RightDown, (x, 16.));
                    let expected = match platform {
                        PlatformKind::Windows if !focused => at..at,
                        PlatformKind::Windows => 1..3,
                        PlatformKind::Mac if at == 7 => 5..9,
                        PlatformKind::Mac if !focused => 0..4,
                        PlatformKind::Mac => 1..3,
                    };
                    assert_eq!(
                        selection(&mut view),
                        expected,
                        "{platform:?} {focused} {at}"
                    );
                    for item in &view.tree().all("MenuItem")[..2] {
                        assert_eq!(
                            item.actions.iter().any(|a| a == "Click"),
                            !expected.is_empty()
                        );
                    }
                }
            }
        }
    }

    fn double_click_drag(view: &mut TestWindow, indices: &[usize]) {
        let start = bounds(view, 5..5).left() + px(0.5);
        view.update(|w, cx| {
            w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(start, px(16.)),
                    modifiers: gpui::Modifiers::none(),
                    click_count: 2,
                    first_mouse: false,
                }),
                cx,
            )
        });
        for &i in indices {
            drag_to(view, i);
        }
    }

    fn drag_to(view: &mut TestWindow, i: usize) {
        let at = bounds(view, i..i).left() + px(0.5);
        view.update(|w, cx| {
            w.dispatch_event(
                PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: point(at, px(16.)),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            )
        });
    }

    #[test]
    fn a_double_click_drag_keeps_the_initial_word() {
        let (mut view, _) = open("one two three");
        double_click_drag(&mut view, &[9]);
        assert_eq!(selection(&mut view), 4..13);
        drag_to(&mut view, 1);
        assert_eq!(selection(&mut view), 0..7);
        drag_to(&mut view, 5);
        assert_eq!(selection(&mut view), 4..7);
    }

    #[test]
    fn a_word_drag_released_before_the_frame_still_selects_whole_words() {
        let (mut view, _) = open("one two ");
        update(&mut view, |f, w, cx| {
            cx.set_global(Theme {
                platform: PlatformKind::Windows,
                ..Theme::default()
            });
            f.replace_and_mark_text_in_range(None, "three", None, w, cx);
        });
        double_click_drag(&mut view, &[1, 9]);
        view.mouse(Mouse::Up, (80., 16.));
        view.wait(Duration::from_millis(16));
        assert_eq!(selection(&mut view), 4..13);
    }

    fn composing() -> TestWindow {
        let (mut view, _) = open("a");
        update(&mut view, |f, w, cx| {
            cx.set_global(Theme {
                platform: PlatformKind::Windows,
                ..Theme::default()
            });
            f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
        });
        view
    }

    #[test]
    fn a_paste_finishes_without_a_frame() {
        let mut view = composing();
        update(&mut view, |f, w, cx| {
            f.paste(ClipboardItem::new_string("x".into()), w, cx)
        });
        view.elapse_without_frame(249);
        assert_eq!(view.tree().find("TextInput", "Name").value, "ani");
        view.elapse_without_frame(1);
        assert_eq!(view.tree().find("TextInput", "Name").value, "anix");
        update(&mut view, |f, w, cx| {
            assert!(f.accepts_text_input(w, cx));
            assert!(f.marked_text_range(w, cx).is_none());
        });
        view.type_text("a");
        assert_eq!(view.tree().find("TextInput", "Name").value, "anixa");
    }

    #[test]
    fn an_old_frame_cannot_finish_a_new_composition() {
        let mut view = composing();
        update(&mut view, TextField::end_composition);
        view.elapse_without_frame(250);
        view.update(|w, cx| {
            // Deliver the old frame, but hold its foreground task until the
            // second composition is waiting for its own frame.
            w.simulate_next_frame(cx);
            w.root::<TextField>().unwrap().unwrap().update(cx, |f, cx| {
                f.replace_and_mark_text_in_range(None, "hao", None, w, cx);
                f.end_composition(w, cx);
            });
        });
        update(&mut view, |f, w, cx| {
            assert_eq!(f.marked_text_range(w, cx), Some(3..6));
            assert!(!f.accepts_text_input(w, cx));
        });
        view.wait(Duration::from_millis(16));
        assert_eq!(view.tree().find("TextInput", "Name").value, "anihao");
        assert!(update(&mut view, |f, w, cx| f.accepts_text_input(w, cx)));
    }

    #[test]
    fn a_title_bar_press_finishes_the_mark_and_keeps_focus() {
        let mut view = composing();
        view.click((60., -12.));
        view.wait(Duration::from_millis(40));
        update(&mut view, |f, w, cx| {
            assert!(f.marked_text_range(w, cx).is_none());
            assert!(f.focus.is_focused(w));
        });
    }

    fn caret_visible(view: &mut TestWindow) -> bool {
        view.update(|w, cx| {
            let accent = color(Theme::get(cx).tokens.accent);
            w.painted_quads()
                .iter()
                .any(|q| q.background.as_solid() == Some(accent))
        })
    }

    #[test]
    fn caret_blinks_and_restarts_after_typing_and_motion() {
        let (mut view, _) = open("");
        for action in ["initial", "type", "left"] {
            match action {
                "type" => view.type_text("abc"),
                "left" => view.press("left"),
                _ => {}
            }
            assert!(caret_visible(&mut view), "{action}");
            view.wait(Duration::from_millis(499));
            assert!(caret_visible(&mut view), "{action}");
            view.wait(Duration::from_millis(1));
            assert!(!caret_visible(&mut view), "{action}");
            view.wait(Duration::from_millis(499));
            assert!(!caret_visible(&mut view), "{action}");
        }
        view.wait(Duration::from_millis(1));
        assert!(caret_visible(&mut view));
    }

    #[test]
    fn an_inactive_window_has_no_caret() {
        let (mut view, _) = open("abc");
        assert!(caret_visible(&mut view));
        view.deactivate();
        assert!(!caret_visible(&mut view));
        assert!(update(&mut view, |f, _, _| f.blink.is_none()));
        view.update(|w, _| w.activate_window());
        assert!(caret_visible(&mut view));
    }

    #[test]
    fn only_a_visible_focused_caret_has_a_timer() {
        let (mut view, _) = open("abc");
        let running = |view: &mut TestWindow| update(view, |f, _, _| f.blink.is_some());
        assert!(running(&mut view));
        update(&mut view, |f, w, cx| f.set_selected_text_range(0..2, w, cx));
        assert!(!running(&mut view));
        view.press("left");
        assert!(running(&mut view));
        view.update(|w, cx| w.blur(cx));
        assert!(!caret_visible(&mut view));
        assert!(!running(&mut view));
        update(&mut view, |f, w, cx| f.focus.focus(w, cx));
        assert!(running(&mut view));
        view.visibility(gpui::WindowVisibility::Hidden);
        assert!(!running(&mut view));
        view.wait(Duration::from_secs(10));
        assert!(!running(&mut view));
        // The test clock retains cancelled deadlines until they elapse.
        let executor = view.update(|_, cx| cx.background_executor().clone());
        assert!(
            !executor
                .dispatcher()
                .as_test()
                .unwrap()
                .advance_clock_to_next_timer()
        );
        view.visibility(gpui::WindowVisibility::Visible);
        assert!(running(&mut view));
        assert!(caret_visible(&mut view));
    }

    // GPUI's test window ignores the place given to the input method. But GPUI
    // asks the last input handler of the frame for it, so this view paints one
    // behind the field. It follows the focus wherever that is.
    struct Asked {
        field: Entity<TextField>,
        elsewhere: FocusHandle,
        times: Rc<Cell<usize>>,
    }

    impl Render for Asked {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let times = self.times.clone();
            div()
                .track_focus(&self.elsewhere)
                .child(self.field.clone())
                .child(gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        let focus = window.focused(cx).expect("something has the focus");
                        window.handle_input(&focus, Counter(times), cx);
                    },
                ))
        }
    }

    struct Counter(Rc<Cell<usize>>);

    impl gpui::InputHandler for Counter {
        fn selected_text_range(
            &mut self,
            _: bool,
            _: &mut Window,
            _: &mut App,
        ) -> Option<gpui::UTF16Selection> {
            Some(gpui::UTF16Selection {
                range: 0..0,
                reversed: false,
            })
        }

        fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
            None
        }

        fn text_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<String> {
            None
        }

        fn replace_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: &mut Window,
            _: &mut App,
        ) {
        }

        fn replace_and_mark_text_in_range(
            &mut self,
            _: Option<Range<usize>>,
            _: &str,
            _: Option<Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) {
        }

        fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}

        fn bounds_for_range(
            &mut self,
            _: Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<Bounds<Pixels>> {
            self.0.set(self.0.get() + 1);
            None
        }

        fn character_index_for_point(
            &mut self,
            _: Point<Pixels>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<usize> {
            None
        }
    }

    fn open_asked(platform: PlatformKind) -> TestWindow {
        TestWindow::open((420., 260.), move |window, cx| {
            cx.set_global(Theme {
                platform,
                ..Theme::default()
            });
            let strings = Strings {
                lang: Lang::En,
                app: "OrthantDev",
            };
            let field = cx.new(|cx| TextField::new("abc", "Name", strings, cx));
            field.focus_handle(cx).focus(window, cx);
            Asked {
                field,
                elsewhere: cx.focus_handle(),
                times: Rc::default(),
            }
        })
    }

    fn with_asked<R>(
        view: &mut TestWindow,
        f: impl FnOnce(&mut Asked, &mut Window, &mut Context<Asked>) -> R,
    ) -> R {
        view.update(|window, cx| {
            window
                .root::<Asked>()
                .unwrap()
                .unwrap()
                .update(cx, |asked, cx| f(asked, window, cx))
        })
    }

    // Draws the field once and delivers the frame after it, also to a hidden
    // window, where a real one would come later.
    fn times_asked(view: &mut TestWindow) -> usize {
        view.update(|window, cx| window.simulate_next_frame(cx));
        with_asked(view, |asked, _, cx| {
            asked.times.set(0);
            asked.field.update(cx, |_, cx| cx.notify());
        });
        view.update(|window, cx| window.simulate_next_frame(cx));
        with_asked(view, |asked, _, _| asked.times.get())
    }

    #[test]
    fn windows_is_told_the_caret_with_nothing_composed() {
        let mut view = open_asked(PlatformKind::Windows);
        assert_eq!(times_asked(&mut view), 1);
        // Also while the caret is blinked off or hidden by a selection.
        view.wait(Duration::from_millis(500));
        assert_eq!(times_asked(&mut view), 1);
        with_asked(&mut view, |asked, window, cx| {
            asked.field.update(cx, |field, cx| {
                field.set_selected_text_range(0..2, window, cx);
            });
        });
        assert_eq!(times_asked(&mut view), 1);
    }

    #[test]
    fn the_mac_is_told_the_caret_only_while_composing() {
        let mut view = open_asked(PlatformKind::Mac);
        assert_eq!(times_asked(&mut view), 0);
    }

    #[test]
    fn a_composition_is_told_the_caret_on_both_platforms() {
        for platform in [PlatformKind::Mac, PlatformKind::Windows] {
            let mut view = open_asked(platform);
            with_asked(&mut view, |asked, window, cx| {
                asked.field.update(cx, |field, cx| {
                    field.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                });
            });
            assert_eq!(times_asked(&mut view), 1, "{platform:?}");
        }
    }

    #[test]
    fn windows_is_not_told_the_caret_without_the_keyboard() {
        for way in ["blurred", "inactive", "hidden"] {
            let mut view = open_asked(PlatformKind::Windows);
            match way {
                "blurred" => with_asked(&mut view, |asked, window, cx| {
                    asked.elsewhere.focus(window, cx);
                }),
                "inactive" => view.deactivate(),
                _ => view.visibility(gpui::WindowVisibility::Hidden),
            }
            assert_eq!(times_asked(&mut view), 0, "{way}");
            match way {
                "blurred" => with_asked(&mut view, |asked, window, cx| {
                    asked.field.focus_handle(cx).focus(window, cx);
                }),
                "inactive" => view.update(|window, _| window.activate_window()),
                _ => view.visibility(gpui::WindowVisibility::Visible),
            }
            assert_eq!(times_asked(&mut view), 1, "{way}: back");
        }
    }

    #[test]
    fn caret_shape_and_clipping_follow_the_platform() {
        for platform in [PlatformKind::Mac, PlatformKind::Windows] {
            let (mut view, _) = open("");
            view.update(|_, cx| {
                cx.set_global(Theme {
                    platform,
                    ..Theme::default()
                })
            });
            view.type_text("Wide");
            for overflow in [false, true] {
                if overflow {
                    view.type_text(&"W".repeat(60));
                }
                let end = if overflow { 64 } else { 4 };
                let right = f32::from(bounds(&mut view, 0..end).right());
                view.update(|w, cx| {
                    let s = w.scale_factor();
                    let accent = color(Theme::get(cx).tokens.accent);
                    // GPUI splits a rounded quad into masked strips.
                    let quads = w.painted_quads();
                    let parts = quads
                        .iter()
                        .filter(|q| q.background.as_solid() == Some(accent));
                    let q = parts
                        .clone()
                        .max_by(|a, b| {
                            a.corner_radii
                                .top_left
                                .0
                                .total_cmp(&b.corner_radii.top_left.0)
                        })
                        .unwrap();
                    assert_eq!(q.bounds.size.width.0, 2. * s);
                    let (offset, y, height, radius) = match platform {
                        PlatformKind::Mac => (-2., 6., 20., 2.),
                        PlatformKind::Windows => (0., 7., 18., 0.),
                    };
                    assert_eq!(q.bounds.origin.x.0, (right * s + offset).round());
                    assert_eq!(q.bounds.origin.y.0, y * s);
                    assert_eq!(q.bounds.size.height.0, height * s);
                    assert_eq!(q.corner_radii.top_left.0, radius * s);
                    let clip = parts
                        .map(|q| q.content_mask.bounds)
                        .reduce(|a, b| a.union(&b))
                        .unwrap();
                    if overflow {
                        assert_eq!(clip.origin.y.0, 7. * s);
                        assert_eq!(clip.size.height.0, 18. * s);
                    } else {
                        assert!(clip.origin.y.0 <= y * s);
                        assert!(
                            clip.bottom().0 >= (y + height) * s,
                            "{platform:?} {clip:?}, scale {s}"
                        );
                    }
                });
            }
        }
    }

    #[test]
    fn the_selection_uses_forty_percent_accent() {
        let (mut view, _) = open("abc");
        update(&mut view, |f, w, cx| f.set_selected_text_range(0..2, w, cx));
        view.update(|w, cx| {
            let ink = color(Theme::get(cx).tokens.accent).opacity(0.4);
            assert!(
                w.painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(ink))
            );
        });
        assert!(!caret_visible(&mut view));
    }

    #[test]
    fn moving_left_in_scrolled_text_keeps_the_mac_caret_visible() {
        let (mut view, _) = open("");
        view.update(|_, cx| {
            cx.set_global(Theme {
                platform: PlatformKind::Mac,
                ..Theme::default()
            })
        });
        view.type_text(&"W".repeat(60));
        for _ in 0..30 {
            view.press("left");
            view.update(|w, cx| {
                let accent = color(Theme::get(cx).tokens.accent);
                let x = w
                    .painted_quads()
                    .into_iter()
                    .find(|q| q.background.as_solid() == Some(accent))
                    .map(|q| q.bounds.origin.x.0);
                assert!(x.is_some_and(|x| x >= 8. * w.scale_factor()), "{x:?}");
            });
        }
    }
}
