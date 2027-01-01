use super::{
    ScrollArea,
    icons::{Icon, icon},
    text::{line_height, text},
    theme::{Theme, color},
    tooltip::{pointer_inside, track_pointer},
};
use gpui::{
    AccessibleAction, App, Bounds, BoxShadow, Context, EventEmitter, FocusHandle, Focusable,
    IntoElement, KeyDownEvent, Pixels, Render, Role, SharedString, Size, Window, div, prelude::*,
    px,
};
use orthant_core::languages::Lang;

pub(crate) enum MenuKind {
    Commands,
    Choices,
}

pub(crate) struct MenuEntry {
    pub text: SharedString,
    pub lang: Option<Lang>,
    pub chosen: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuEvent {
    Pick(usize),
    Close,
    AnchorMoved,
}

#[derive(Clone, Copy, PartialEq)]
enum Highlight {
    Focus,
    Pointer(Pixels),
    Hidden,
}

pub(crate) struct Menu {
    focus: FocusHandle,
    kind: MenuKind,
    entries: Vec<MenuEntry>,
    width: Option<f32>,
    active: Option<usize>,
    highlight: Highlight,
    pane: Option<gpui::Entity<ScrollArea>>,
    reveal: Option<usize>,
    anchor: Option<(Bounds<Pixels>, Size<Pixels>)>,
}

impl Menu {
    pub fn new(
        kind: MenuKind,
        entries: Vec<MenuEntry>,
        width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Self {
        let active = entries
            .iter()
            .position(|e| e.enabled && e.chosen)
            .or_else(|| entries.iter().position(|e| e.enabled));
        Self {
            focus: cx.focus_handle(),
            kind,
            entries,
            width,
            active,
            highlight: Highlight::Focus,
            pane: None,
            reveal: None,
            anchor: None,
        }
    }

    pub fn row_height(scale: f32) -> f32 {
        line_height(12.5, 1.43, scale).max(24.)
    }

    pub fn scrollable(mut self, cx: &mut Context<Self>) -> Self {
        self.pane = Some(cx.new(|cx| ScrollArea::new("menu-scroll", cx)));
        self.reveal = self.active;
        self
    }

    pub(super) fn anchor_moved(&mut self, button: Bounds<Pixels>, viewport: Size<Pixels>) -> bool {
        *self.anchor.get_or_insert((button, viewport)) != (button, viewport)
    }

    fn offset(&self, cx: &App) -> Pixels {
        self.pane
            .as_ref()
            .map_or(px(0.), |pane| pane.read(cx).offset())
    }

    fn pick(&self, index: usize, cx: &mut Context<Self>) {
        if self.entries[index].enabled {
            cx.emit(MenuEvent::Pick(index));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                if let Some(current) = self.active {
                    let count = self.entries.len();
                    let step = if event.keystroke.key == "up" {
                        count - 1
                    } else {
                        1
                    };
                    self.active = (1..=count)
                        .map(|n| (current + n * step) % count)
                        .find(|&i| self.entries[i].enabled);
                    if self.pane.is_some() {
                        self.reveal = self.active;
                    }
                    self.highlight = Highlight::Focus;
                    cx.notify();
                }
            }
            "space" | "enter" => {
                if let Some(i) = self.active {
                    self.pick(i, cx);
                }
            }
            "escape" => cx.emit(MenuEvent::Close),
            _ => {}
        }
        cx.stop_propagation();
    }
}

impl EventEmitter<MenuEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let (role, row_role) = match self.kind {
            MenuKind::Commands => (Role::Menu, Role::MenuItem),
            MenuKind::Choices => (Role::MenuListPopup, Role::MenuListOption),
        };
        let choices = matches!(self.kind, MenuKind::Choices);
        // Exit and scrolling can end hover without moving keyboard focus.
        if let Highlight::Pointer(offset) = self.highlight
            && (!pointer_inside(window, cx) || self.offset(cx) != offset)
        {
            self.highlight = Highlight::Hidden;
        }
        let reveal = self.reveal.take();
        let menu = div()
            .id("menu")
            .debug_selector(|| "menu".into())
            .track_focus(&self.focus)
            .role(role)
            .occlude()
            .when(self.pane.is_some(), |m| m.size_full())
            .when(self.pane.is_none(), |m| {
                m.w(px(self.width.unwrap_or(150. * theme.text_scale)))
            })
            .flex()
            .flex_col()
            .bg(color(t.content_background))
            .rounded(px(8.))
            .border_1()
            .border_color(color(t.keycap_border))
            .p(px(4.))
            .shadow(vec![
                BoxShadow::new(px(0.), px(3.), color(0x40000000)).blur_radius(px(6.)),
            ])
            .on_key_down(cx.listener(Self::key))
            .on_key_up(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|menu, event: &gpui::MouseDownEvent, _, cx| {
                // The opening button would reopen on release after a redraw.
                if matches!(menu.kind, MenuKind::Commands)
                    || menu
                        .anchor
                        .is_some_and(|(button, _)| button.contains(&event.position))
                {
                    cx.stop_propagation();
                }
                cx.emit(MenuEvent::Close);
            }));
        let mut rows = Vec::new();
        if choices {
            rows.push(
                gpui::canvas(|_, _, _| (), |_, _, w, _| track_pointer(w))
                    .absolute()
                    .into_any_element(),
            );
        }
        for (i, entry) in self.entries.iter().enumerate() {
            let active = Some(i) == self.active;
            let highlighted = active && self.highlight != Highlight::Hidden;
            let ink = if highlighted {
                t.on_accent
            } else {
                t.label_primary
            };
            let lang = entry.lang.or(choices.then_some(theme.lang));
            #[cfg(test)]
            let nodes = cx
                .try_global::<super::testing::Probe>()
                .map(|p| p.nodes.clone());
            let enabled = entry.enabled;
            let mut row = div()
                .id(("menu-item", i))
                .role(row_role)
                .aria_label(entry.text.clone())
                .flex()
                .items_center()
                .px(px(6.))
                .rounded(px(4.))
                .min_h(px(Self::row_height(theme.text_scale)))
                .when(highlighted, |row| row.bg(color(t.accent)))
                .when(active, |row| row.aria_active_descendant())
                .when(reveal == Some(i), |row| {
                    row.child(
                        gpui::canvas(|bounds, w, _| w.request_autoscroll(bounds), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                })
                .when(!enabled, |row| row.opacity(0.42))
                .a11y_synthetic_children(move |builder| {
                    let node = builder.parent_node();
                    if choices {
                        node.clear_children();
                    }
                    if let Some(lang) = lang {
                        node.set_language(lang.tag());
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
                });
            if choices {
                row = row.aria_selected(entry.chosen).gap(px(6.)).child(
                    div()
                        .w(px(14.))
                        .flex_shrink_0()
                        .when(entry.chosen, |row| row.child(icon(Icon::Check, 13., ink))),
                );
            }
            if enabled {
                let menu = cx.entity();
                let pick =
                    move |_: Option<&gpui::accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                        menu.update(cx, |menu, cx| menu.pick(i, cx));
                    };
                #[cfg(test)]
                let pick =
                    super::testing::listen(cx, entry.text.clone(), AccessibleAction::Click, pick);
                row = row
                    .on_mouse_move(cx.listener(move |menu, _, _, cx| {
                        let highlight = if choices {
                            Highlight::Pointer(menu.offset(cx))
                        } else {
                            Highlight::Focus
                        };
                        if menu.active != Some(i) || menu.highlight != highlight {
                            menu.active = Some(i);
                            menu.highlight = highlight;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |menu, _, _, cx| menu.pick(i, cx)))
                    .on_a11y_action(AccessibleAction::Click, pick);
                if choices {
                    let menu = cx.entity();
                    row = row.on_a11y_action(AccessibleAction::ScrollIntoView, move |_, _, cx| {
                        menu.update(cx, |menu, cx| {
                            menu.reveal = Some(i);
                            cx.notify();
                        });
                    });
                }
            }
            let label = text(entry.text.clone(), 12.5)
                .lang(lang.unwrap_or(theme.lang))
                .color(ink);
            rows.push(
                row.child(if choices { label.one_line() } else { label })
                    .into_any_element(),
            );
        }
        if let Some(pane) = &self.pane {
            let content = div().flex().flex_col().w_full().children(rows);
            menu.child(ScrollArea::show(pane, content.into_any_element()))
        } else {
            menu.children(rows)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn the_menu_works_by_keyboard() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let output = events.clone();
        let mut view = TestWindow::open((300., 300.), move |window, cx| {
            let entries = (0..4)
                .map(|i| MenuEntry {
                    text: i.to_string().into(),
                    lang: Some(Lang::En),
                    chosen: i == 1,
                    enabled: i % 2 == 1,
                })
                .collect();
            let menu = Menu::new(MenuKind::Choices, entries, Some(150.), cx);
            menu.focus.focus(window, cx);
            cx.subscribe_self(move |_, event, _| output.borrow_mut().push(*event))
                .detach();
            menu
        });
        view.press("down enter up space escape");
        assert_eq!(
            events.borrow().as_slice(),
            [MenuEvent::Pick(3), MenuEvent::Pick(1), MenuEvent::Close]
        );
        let tree = view.tree();
        assert_eq!(tree.find("MenuListOption", "1").selected, Some(true));
        assert_eq!(tree.find("MenuListOption", "3").selected, Some(false));
        view.click((280., 280.));
        assert_eq!(
            events.borrow().as_slice(),
            [
                MenuEvent::Pick(3),
                MenuEvent::Pick(1),
                MenuEvent::Close,
                MenuEvent::Close
            ]
        );
    }

    #[test]
    fn a_command_menu_consumes_an_outside_press() {
        let mut view = TestWindow::open((300., 300.), |window, cx| {
            let menu = Menu::new(MenuKind::Commands, vec![], Some(150.), cx);
            menu.focus.focus(window, cx);
            menu
        });
        let result = view.update(|w, cx| {
            w.dispatch_event(
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    position: gpui::point(px(280.), px(280.)),
                    ..Default::default()
                }),
                cx,
            )
        });
        assert!(!result.propagate);
    }

    #[test]
    fn unused_keys_stop_at_the_menu() {
        let mut view = TestWindow::open((200., 120.), |window, cx| {
            let menu = Menu::new(MenuKind::Choices, vec![], None, cx);
            menu.focus.focus(window, cx);
            menu
        });
        for key in ["left", "backspace", "cmd-v", "ctrl-v", "a"] {
            let result = view.update(|w, cx| {
                let keystroke = gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
                w.dispatch_event(
                    gpui::PlatformInput::KeyDown(KeyDownEvent {
                        keystroke,
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                )
            });
            assert!(!result.propagate, "{key} escaped the menu");
            let release = view.update(|w, cx| {
                let keystroke = gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
                w.dispatch_event(
                    gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
                    cx,
                )
            });
            assert!(!release.propagate, "{key} release escaped the menu");
        }
    }
}
