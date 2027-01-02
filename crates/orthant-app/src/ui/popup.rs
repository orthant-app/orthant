use super::{
    Press, Send, control,
    icons::{Icon, icon},
    menu::{Menu, MenuEntry, MenuEvent, MenuKind},
    text::text,
    theme::{Theme, color},
};
use gpui::{
    AccessibleAction, App, AvailableSpace, BoxShadow, Context, Entity, FocusHandle, Focusable,
    IntoElement, RenderOnce, Role, Subscription, Window, canvas, div, point, prelude::*, px, size,
};
use orthant_core::screens::{LanguageEntry, UiEvent};
use std::{cell::Cell, rc::Rc};

pub(crate) fn language_list(name: &str, entries: &[LanguageEntry], send: Send) -> impl IntoElement {
    popup(name, entries, Some(send))
}

fn popup(name: &str, entries: &[LanguageEntry], send: Option<Send>) -> impl IntoElement {
    Popup {
        name: name.to_owned(),
        entries: entries.to_vec(),
        send,
    }
}

#[derive(IntoElement)]
struct Popup {
    name: String,
    entries: Vec<LanguageEntry>,
    send: Option<Send>,
}

struct State {
    focus: FocusHandle,
    restoring: Cell<bool>,
    menu: Option<(Entity<Menu>, Subscription)>,
}

impl State {
    fn close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    fn open(
        &mut self,
        entries: &[LanguageEntry],
        send: Send,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.is_some() {
            return;
        }
        let items = entries
            .iter()
            .map(|e| MenuEntry {
                text: e.text.clone().into(),
                lang: e.choice,
                chosen: e.chosen,
                enabled: true,
            })
            .collect();
        let menu = cx.new(|cx| Menu::new(MenuKind::Choices, items, None, cx).scrollable(cx));
        let entries = entries.to_vec();
        let previous = w.focused(cx);
        let subscription = cx.subscribe_in(&menu, w, move |state, menu, event, w, cx| {
            state.menu = None;
            // An outside press may already have focused the next control.
            if *event == MenuEvent::AnchorMoved {
                if let Some(focus) = &previous {
                    state.restoring.set(*focus == state.focus);
                    focus.focus(w, cx);
                }
            } else if menu.focus_handle(cx).is_focused(w) || state.focus.within_focused(w, cx) {
                state.focus.focus(w, cx);
            }
            cx.notify();
            if let MenuEvent::Pick(i) = *event
                && !entries[i].chosen
            {
                send(UiEvent::PickLanguage(entries[i].choice), cx);
            }
        });
        menu.focus_handle(cx).focus(w, cx);
        self.menu = Some((menu, subscription));
        cx.notify();
    }
}

impl RenderOnce for Popup {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let state = w.use_keyed_state("language-popup", cx, |w, cx| {
            cx.observe_window_visibility(w, |state: &mut State, v, w, cx| {
                if !v.is_visible() {
                    state.close(w, cx);
                }
            })
            .detach();
            State {
                focus: cx.focus_handle().tab_stop(true),
                restoring: Cell::new(false),
                menu: None,
            }
        });
        let focus = state.read(cx).focus.clone();
        let restoring = state.read(cx).restoring.replace(false)
            && focus.is_focused(w)
            && w.last_input_was_keyboard();
        let menu = state.read(cx).menu.as_ref().map(|(m, _)| m.clone());
        let expanded = menu.is_some();
        let selected = self.entries.iter().find(|e| e.chosen);
        let shown = selected.map(|e| e.text.clone()).unwrap_or_default();
        let lang = selected.and_then(|e| e.choice).unwrap_or(theme.lang);
        let named = !self.name.is_empty();
        let name = if named { self.name } else { shown.clone() };
        let enabled = self.send.is_some();
        let count = self.entries.len();
        let toggle: Press = Rc::new(move |w, cx| {
            if let Some(send) = &self.send {
                state.update(cx, |state, cx| {
                    if expanded {
                        state.close(w, cx);
                    } else {
                        state.open(&self.entries, send.clone(), w, cx);
                    }
                });
            }
        });
        let mut button = control("language", Role::ComboBox, name.clone(), toggle.clone())
            .focus_handle(focus)
            .enabled(enabled)
            .ring(6., 3.)
            .when(named, |b| b.aria_value(shown.clone()))
            .aria_expanded(expanded);
        if enabled {
            let action = if expanded {
                AccessibleAction::Collapse
            } else {
                AccessibleAction::Expand
            };
            let handler = move |_: Option<&gpui::accesskit::ActionData>,
                                w: &mut Window,
                                cx: &mut App| toggle(w, cx);
            #[cfg(test)]
            let handler = super::testing::listen(cx, name.into(), action, handler);
            button = button.on_a11y_action(action, handler);
        }
        let width = (150. * theme.text_scale).min(f32::from(w.viewport_size().width));
        let face = div()
            .w(px(width))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(6.))
            .py(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(t.keycap_border))
            .bg(color(t.content_background))
            .when(!enabled, |d| d.opacity(0.42))
            .shadow(vec![
                BoxShadow::new(px(0.), px(1.), color(t.keycap_shadow)).blur_radius(px(1.)),
            ])
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(text(shown, 12.5).lang(lang).one_line()),
            )
            .child(icon(Icon::Unfold, 14., t.label_secondary));
        div()
            .w(px(width))
            .flex_shrink_0()
            .child(button.child(face))
            .when(restoring, |wrapper| {
                // Discard Control's keyboard reveal on the frame that restores focus.
                wrapper.child(canvas(|_, w, _| w.take_autoscroll(), |_, _, _, _| {}).absolute())
            })
            .when_some(menu, |wrapper, menu| {
                wrapper.child(overlay(menu, count, theme.text_scale))
            })
    }
}

// Lay out against the window, outside the scrolling page's clip.
fn overlay(menu: Entity<Menu>, count: usize, scale: f32) -> impl IntoElement {
    canvas(
        move |button, w, cx| {
            let viewport = w.viewport_size();
            if menu.update(cx, |menu, _| menu.anchor_moved(button, w)) {
                w.defer(cx, move |_, cx| {
                    menu.update(cx, |_, cx| cx.emit(MenuEvent::AnchorMoved));
                });
                return;
            }
            let wanted = Menu::choices_height(count, scale, w);
            let gap = w.pixel_snap(px(4.));
            let below = viewport.height - button.bottom() - gap;
            let above = button.top() - gap;
            let flip = below < wanted && above > below;
            // A reader can open a button scrolled off the page.
            let height = wanted
                .min(viewport.height)
                .min(above.max(below))
                .max(px(0.));
            let width = button.size.width.min(viewport.width);
            let x = button.left().clamp(px(0.), viewport.width - width);
            let y = if flip {
                above - height
            } else {
                button.bottom() + gap
            };
            let y = y.clamp(px(0.), viewport.height - height);
            let list = div().w(width).h(height).child(menu);
            #[cfg(test)]
            let list = super::fit::overlay(list);
            let mut list = list.into_any_element();
            list.layout_as_root(
                size(
                    AvailableSpace::Definite(width),
                    AvailableSpace::Definite(height),
                ),
                w,
                cx,
            );
            w.defer_draw(list, point(x, y), 2, None);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        fit, push_button,
        testing::{Events, Mouse, Probe, TestWindow, control_page, shapes},
        theme::{Theme, color},
    };
    use gpui::{AccessibleAction::*, PlatformInput};
    use orthant_core::{
        languages::Lang::{self, *},
        screens::{Tab, UiEvent::PickLanguage},
    };
    use std::time::Duration;
    const BUTTON: (f32, f32) = (10., 15.);
    const WORDS: [&str; 4] = ["System", "English", "简体中文", "繁體中文"];

    fn entries(selected: Option<Lang>) -> Vec<LanguageEntry> {
        [None, Some(En), Some(ZhHans), Some(ZhHant)]
            .into_iter()
            .zip(WORDS)
            .map(|(choice, text)| LanguageEntry {
                choice,
                text: text.into(),
                chosen: choice == selected,
            })
            .collect()
    }
    fn page(selected: Option<Lang>) -> (TestWindow, Events) {
        control_page(0., move |send| {
            language_list("Language", &entries(selected), send).into_any_element()
        })
    }
    fn open(w: &mut TestWindow) {
        w.click(BUTTON);
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
    }
    fn closed(w: &mut TestWindow) {
        assert!(w.tree().all("MenuListOption").is_empty());
        assert_eq!(w.focus_label(), "Language");
    }
    fn pick(w: &mut TestWindow, index: usize) {
        let [x, y, _, _] = w.bounds("menu");
        w.click((x + 24., y + 17. + 24. * index as f32));
    }
    fn fallback(w: &mut TestWindow, word: &str) -> Option<String> {
        w.update(|_, cx| {
            let labels = &cx.global::<Probe>().labels;
            assert!(labels.contains_key(word), "{word} missing");
            let runs = &labels[word].0;
            assert_eq!(runs.len(), 1);
            runs[0]
                .font
                .fallbacks
                .as_ref()
                .map(|f| f.fallback_list()[0].to_string())
        })
    }
    const SC: &str = if cfg!(windows) {
        "Microsoft YaHei UI"
    } else {
        "PingFang SC"
    };
    const TC: &str = if cfg!(windows) {
        "Microsoft JhengHei UI"
    } else {
        "PingFang TC"
    };

    #[test]
    fn only_the_selection_is_drawn() {
        let (mut w, _) = page(Some(ZhHans));
        w.update(|_, cx| {
            let labels = &cx.global::<Probe>().labels;
            assert_eq!(
                WORDS.map(|word| labels.contains_key(word)),
                [false, false, true, false]
            );
        });
        assert!(w.tree().all("MenuListOption").is_empty());
        assert_eq!(w.bounds("language"), [0., 0., 150., 30.]);
    }

    #[test]
    fn each_open_entry_uses_its_own_font() {
        let (mut w, _) = page(Some(En));
        open(&mut w);
        assert_eq!(
            WORDS.map(|s| fallback(&mut w, s)),
            [None, None, Some(SC.into()), Some(TC.into())]
        );
    }

    #[test]
    fn the_button_uses_the_selected_font() {
        let (mut w, _) = page(Some(ZhHant));
        assert_eq!(fallback(&mut w, "繁體中文").as_deref(), Some(TC));
        let (mut w, _) = page(None);
        assert_eq!(fallback(&mut w, "System"), None);
    }

    #[test]
    fn untagged_words_keep_the_app_font() {
        let (mut w, _) = control_page(0., |send| {
            let mut items = entries(Some(ZhHans));
            for item in &mut items {
                item.choice = None;
            }
            language_list("Language", &items, send).into_any_element()
        });
        assert_eq!(fallback(&mut w, "简体中文"), None);
        open(&mut w);
        assert_eq!(fallback(&mut w, "繁體中文"), None);
    }

    #[test]
    fn system_is_an_entry() {
        let (mut w, _) = page(None);
        assert!(w.update(|_, cx| cx.global::<Probe>().labels.contains_key("System")));
    }

    #[test]
    fn a_tap_opens_in_order() {
        let (mut w, _) = page(Some(En));
        w.click(BUTTON);
        let tree = w.tree();
        assert_eq!(
            tree.all("MenuListOption")
                .iter()
                .map(|n| n.label.as_str())
                .collect::<Vec<_>>(),
            WORDS
        );
        let [x, y, width, _] = w.bounds("menu");
        assert_eq!((x, y), (0., 34.));
        assert!(width >= 150.);
        let tops =
            WORDS.map(|s| w.update(|_, cx| cx.global::<Probe>().labels[s].1.bounds().origin.y));
        assert!(tops.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn a_second_tap_closes() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        w.click(BUTTON);
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn picking_reports_once_and_closes() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        pick(&mut w, 3);
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHant))]);
        closed(&mut w);
    }

    #[test]
    fn picking_system_reports_none() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        pick(&mut w, 0);
        assert_eq!(*events.borrow(), [PickLanguage(None)]);
    }

    #[test]
    fn picking_the_chosen_entry_sends_nothing() {
        let (mut w, events) = page(Some(ZhHant));
        open(&mut w);
        pick(&mut w, 3);
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    fn disabled() -> TestWindow {
        control_page(0., |_| {
            popup("Language", &entries(Some(En)), None).into_any_element()
        })
        .0
    }

    #[test]
    fn no_callback_no_menu_or_focus() {
        let mut w = disabled();
        assert_eq!(w.tree().all("ComboBox").len(), 1);
        w.click(BUTTON);
        w.press("tab");
        assert!(w.tree().all("MenuListOption").is_empty());
        assert_eq!(w.focus_label(), "Other");
    }

    #[test]
    fn tab_space_arrows_and_return() {
        let (mut w, events) = page(Some(En));
        w.press("tab");
        closed(&mut w);
        for (key, word) in [
            ("space", "English"),
            ("down", "简体中文"),
            ("down", "繁體中文"),
            ("up", "简体中文"),
        ] {
            w.press(key);
            assert_eq!(w.tree().all("MenuListOption").len(), 4);
            assert_eq!(w.focus_label(), word);
            assert!(events.borrow().is_empty());
        }
        w.press("enter");
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHans))]);
        closed(&mut w);
    }

    #[test]
    fn return_opens_on_system() {
        let (mut w, _) = page(None);
        w.press("tab enter");
        assert_eq!(w.focus_label(), "System");
    }

    #[test]
    fn space_picks_the_focused_entry() {
        let (mut w, events) = page(Some(En));
        w.press("tab space up space");
        assert_eq!(*events.borrow(), [PickLanguage(None)]);
    }

    #[test]
    fn escape_returns_focus_without_picking() {
        let (mut w, events) = page(Some(En));
        w.press("tab space down");
        assert_eq!(w.focus_label(), "简体中文");
        w.press("escape");
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn reopen_after_picking() {
        let (mut w, events) = page(Some(En));
        for _ in 0..2 {
            open(&mut w);
            pick(&mut w, 0);
        }
        assert_eq!(*events.borrow(), [PickLanguage(None); 2]);
    }

    #[test]
    fn the_list_opens_for_each_reader() {
        let (mut w, events) = page(Some(ZhHans));
        let tree = w.tree();
        assert_eq!(tree.all("ComboBox").len(), 1);
        let n = tree.find("ComboBox", "Language");
        assert_eq!(n.value, "简体中文");
        assert_eq!(n.expanded, Some(false));
        assert!(n.children.is_empty());
        assert!(w.update(|_, cx| !cx.global::<Probe>().nodes.borrow()["Language"].is_disabled()));
        for action in [Click, Expand] {
            assert!(n.actions.contains(&format!("{action:?}")));
            w.reader("Language", action, None);
            let tree = w.tree();
            let open = tree.find("ComboBox", "Language");
            assert_eq!(open.expanded, Some(true));
            assert!(open.actions.contains(&"Collapse".into()));
            assert_eq!(tree.all("MenuListOption").len(), 4);
            w.reader("Language", Collapse, None);
            closed(&mut w);
        }
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn an_unnamed_button_reads_the_choice() {
        let (mut w, _) = control_page(0., |send| {
            language_list("", &entries(Some(En)), send).into_any_element()
        });
        assert_eq!(w.tree().texts(), ["English", "Other"]);
        assert!(
            w.tree()
                .find("ComboBox", "English")
                .actions
                .contains(&"Click".into())
        );
    }

    #[test]
    fn a_reader_can_pick_an_entry() {
        let (mut w, events) = page(Some(En));
        assert_eq!(w.tree().all("ComboBox").len(), 1);
        w.reader("Language", Click, None);
        let tree = w.tree();
        assert_eq!(tree.all("MenuListOption").len(), 4);
        let n = tree.find("MenuListOption", "繁體中文");
        assert!(n.actions.contains(&"Click".into()));
        assert!(w.update(|_, cx| !cx.global::<Probe>().nodes.borrow()["繁體中文"].is_disabled()));
        w.reader("繁體中文", Click, None);
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHant))]);
        closed(&mut w);
    }

    #[test]
    fn each_entry_carries_its_language() {
        let (mut w, _) = page(Some(En));
        open(&mut w);
        let tree = w.tree();
        for (i, word) in WORDS.iter().enumerate() {
            let n = tree.find("MenuListOption", word);
            assert_eq!(n.selected, Some(i == 1));
            assert!(n.children.is_empty());
            w.update(|_, cx| {
                let nodes = cx.global::<Probe>().nodes.borrow();
                assert_eq!(
                    nodes[*word].language(),
                    Some(["en", "en", "zh-Hans", "zh-Hant"][i])
                );
            });
        }
    }

    #[test]
    fn no_callback_disables_reader_actions() {
        let mut w = disabled();
        let tree = w.tree();
        assert_eq!(tree.all("ComboBox").len(), 1);
        assert!(w.update(|_, cx| cx.global::<Probe>().nodes.borrow()["Language"].is_disabled()));
        assert!(
            !tree
                .find("ComboBox", "Language")
                .actions
                .iter()
                .any(|a| matches!(a.as_str(), "Click" | "Expand" | "Collapse" | "Focus"))
        );
    }

    #[test]
    fn the_list_stays_inside_the_window() {
        let (mut w, _) = control_page(170., |send| {
            language_list("Language", &entries(Some(ZhHant)), send).into_any_element()
        });
        w.click((10., 190.));
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
        let [_, y, _, h] = w.bounds("menu");
        assert!(y >= 0. && y + h <= 166.);
        w.press("escape");
        let (mut w, _) = page(Some(ZhHant));
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 2.25;
            w.refresh();
        });
        open(&mut w);
        w.wait(Duration::from_millis(80));
        let [x, y, width, height] = w.bounds("menu");
        assert!(y >= 56. && y + height <= 200. && x >= 0. && x + width <= 360.);
        let top = |w: &mut TestWindow| {
            w.update(|_, cx| f32::from(cx.global::<Probe>().labels["System"].1.bounds().top()))
        };
        let before = top(&mut w);
        assert!(before < y);
        w.press("down");
        w.wait(Duration::from_millis(80));
        assert!(top(&mut w) >= y);
        assert_eq!(fit::problems(&mut w), Vec::<String>::new());
    }

    #[test]
    fn the_menu_reserves_the_drawn_height_of_its_rows() {
        let (mut w, _) = page(Some(En));
        w.scale_factor(1.25);
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 1.5;
            w.refresh();
        });
        open(&mut w);
        let [_, _, _, height] = w.bounds("menu");
        // Four 34-pixel rows, two 5-pixel insets and two 1-pixel borders.
        assert!((height - 148. / 1.25).abs() < 0.01, "{height}");
    }

    #[test]
    fn an_offscreen_reader_press_keeps_the_menu_in_the_window() {
        let (mut w, _) = control_page(370., |send| {
            language_list("Language", &entries(None), send).into_any_element()
        });
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 2.25;
            w.refresh();
        });
        w.resize((360., 140.));
        w.reader("Language", Expand, None);
        w.wait(Duration::from_millis(80));
        assert_eq!(w.focus_label(), WORDS[0]);
        let [_, top, _, height] = w.bounds("menu");
        assert!(top >= 0. && height > 0. && top + height <= 140.);
        w.reader("Language", Collapse, None);
        closed(&mut w);
    }

    fn reveal_and_open(action: AccessibleAction) {
        let (mut w, events) = control_page(370., |send| {
            language_list("Language", &entries(Some(En)), send).into_any_element()
        });
        assert_eq!(w.bounds("language")[1], 370.);
        w.reader_actions("Language", &[(ScrollIntoView, None), (action, None)]);
        w.wait(Duration::from_millis(80));
        assert!(w.bounds("language")[1] <= 170.);
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
        assert_eq!(w.focus_label(), WORDS[1]);
        let [_, y, _, height] = w.bounds("menu");
        assert_eq!(y + height + 4., w.bounds("language")[1]);

        wheel(&mut w, (250., 90.), 60.);
        assert!(w.tree().all("MenuListOption").is_empty());
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn a_reader_can_reveal_and_expand_before_the_next_frame() {
        reveal_and_open(Expand);
    }

    #[test]
    fn a_reader_can_reveal_and_click_before_the_next_frame() {
        reveal_and_open(Click);
    }

    #[test]
    fn a_reader_can_reveal_and_open_on_the_last_entry_at_large_scale() {
        let (mut w, _) = control_page(370., |send| {
            language_list("Language", &entries(Some(ZhHant)), send).into_any_element()
        });
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 2.25;
            w.refresh();
        });
        w.reader_actions("Language", &[(ScrollIntoView, None), (Expand, None)]);
        w.wait(Duration::from_millis(80));
        assert_eq!(w.focus_label(), WORDS[3]);
        let [_, y, _, height] = w.bounds("menu");
        let bottom =
            w.update(|_, cx| f32::from(cx.global::<Probe>().labels[WORDS[3]].1.bounds().bottom()));
        assert!(
            bottom <= y + height,
            "focused row ends at {bottom}, menu ends at {}",
            y + height
        );
    }

    #[test]
    fn the_menu_can_cover_page_text() {
        let (mut w, _) = page(Some(En));
        open(&mut w);
        assert_eq!(fit::problems(&mut w), Vec::<String>::new());
        w.click((300., 170.));
        closed(&mut w);
    }

    #[test]
    fn long_choices_end_in_an_ellipsis() {
        let long = "Wide ".repeat(50);
        let name = long.clone();
        let (mut w, _) = control_page(0., move |send| {
            let mut items = entries(None);
            items[0].text = name.clone();
            items[1].text = "Long entry ".repeat(50);
            language_list("Language", &items, send).into_any_element()
        });
        assert!(w.update(|_, cx| cx.global::<Probe>().labels.contains_key(long.as_str())));
        assert!(w.update(|_, cx| {
            cx.global::<Probe>().labels[long.as_str()]
                .1
                .text()
                .ends_with('…')
        }));
        assert_eq!(w.tree().find("ComboBox", "Language").value, long);
        open(&mut w);
        assert!(
            fit::problems(&mut w)
                .iter()
                .any(|s| s.contains("cut off") && s.contains("Long entry"))
        );
    }

    #[test]
    fn a_press_at_the_edge_stays_put() {
        let (mut w, _) = control_page(178., |send| {
            language_list("Language", &entries(None), send).into_any_element()
        });
        w.mouse(Mouse::Down, (10., 197.));
        w.wait(Duration::from_millis(80));
        w.mouse(Mouse::Up, (10., 197.));
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
        assert_eq!(w.bounds("language")[1], 178.);
    }

    fn hover_last() -> (TestWindow, Events) {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        w.mouse(Mouse::Move, (22., 125.));
        (w, events)
    }

    #[test]
    fn return_picks_the_highlighted_entry() {
        let (mut w, events) = hover_last();
        w.press("enter");
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHant))]);
        closed(&mut w);
    }

    #[test]
    fn space_picks_the_highlighted_entry() {
        let (mut w, events) = hover_last();
        w.press("space");
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHant))]);
        closed(&mut w);
    }

    #[test]
    fn up_starts_at_the_highlighted_entry() {
        let (mut w, _) = hover_last();
        w.press("up");
        assert_eq!(w.focus_label(), WORDS[2]);
    }

    #[test]
    fn down_starts_at_the_highlighted_entry() {
        let (mut w, _) = hover_last();
        w.press("down");
        assert_eq!(w.focus_label(), WORDS[0]);
    }

    #[test]
    fn a_reader_follows_the_highlight() {
        let (mut w, _) = hover_last();
        assert_eq!(w.focus_label(), WORDS[3]);
        assert_eq!(
            w.tree().find("MenuListOption", "English").selected,
            Some(true)
        );
    }

    #[test]
    fn leaving_the_list_keeps_entry_focus() {
        let (mut w, _) = hover_last();
        w.mouse(Mouse::Move, (240., 120.));
        assert_eq!(w.focus_label(), WORDS[3]);
        w.press("up");
        assert_eq!(w.focus_label(), WORDS[2]);
    }

    #[test]
    fn leaving_the_window_keeps_entry_focus() {
        let (mut w, events) = hover_last();
        w.update(|w, cx| {
            w.dispatch_event(PlatformInput::MouseExited(Default::default()), cx);
        });
        assert_eq!(w.focus_label(), WORDS[3]);
        w.press("enter");
        assert_eq!(*events.borrow(), [PickLanguage(Some(ZhHant))]);
    }

    fn wheel(w: &mut TestWindow, at: (f32, f32), dy: f32) {
        w.update(|w, cx| {
            w.dispatch_event(
                PlatformInput::Scroll(gpui::ScrollEvent {
                    position: point(px(at.0), px(at.1)),
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                    ..Default::default()
                }),
                cx,
            );
        });
        w.wait(Duration::from_millis(80));
    }

    #[test]
    fn scrolling_the_page_closes_the_list() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        wheel(&mut w, (250., 90.), -150.);
        assert!(w.bounds("language")[1] < -30.);
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn keyboard_open_then_wheel_returns_focus_without_undoing_the_scroll() {
        let (mut w, events) = page(Some(En));
        w.press("tab space");
        assert_eq!(w.focus_label(), WORDS[1]);
        wheel(&mut w, (250., 90.), -150.);
        closed(&mut w);
        assert_eq!(w.bounds("language")[1], -150.);
        assert!(events.borrow().is_empty());

        w.press("tab");
        w.wait(Duration::from_millis(80));
        assert_eq!(w.focus_label(), "Other");
        assert!(w.bounds("other")[1] >= 0.);
        w.press("shift-tab");
        w.wait(Duration::from_millis(80));
        closed(&mut w);
        assert_eq!(w.bounds("language")[1], 0.);
    }

    #[test]
    fn resizing_closes_the_list() {
        let (mut w, events) = page(Some(En));
        w.press("tab space");
        assert_eq!(w.focus_label(), WORDS[1]);
        w.resize((400., 200.));
        w.wait(Duration::from_millis(80));
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn resize_restores_focus_from_before_a_reader_expanded_the_list() {
        let (mut w, _) = page(Some(En));
        w.press("tab tab");
        assert_eq!(w.focus_label(), "Other");
        w.reader("Language", Expand, None);
        assert_eq!(w.focus_label(), WORDS[1]);
        w.resize((360., 190.));
        w.wait(Duration::from_millis(80));
        assert_eq!(w.focus_label(), "Other");
        assert!(w.tree().all("MenuListOption").is_empty());
    }

    #[test]
    fn revealing_the_button_by_keyboard_keeps_the_list_open() {
        let (mut w, _) = control_page(370., |send| {
            language_list("Language", &entries(Some(En)), send).into_any_element()
        });
        w.press("tab space");
        w.wait(Duration::from_millis(80));
        assert!(w.bounds("language")[1] <= 170.);
        assert_eq!(w.focus_label(), WORDS[1]);
        w.press("escape");
        closed(&mut w);
    }

    #[test]
    fn wheel_inside_the_list_keeps_the_focused_entry_highlighted() {
        let (mut w, events) = page(Some(En));
        w.resize((360., 152.));
        w.update(|w, cx| {
            cx.global_mut::<Theme>().text_scale = 2.25;
            w.refresh();
        });
        open(&mut w);
        w.wait(Duration::from_millis(80));
        let top = |w: &mut TestWindow| {
            w.update(|_, cx| f32::from(cx.global::<Probe>().labels["System"].1.bounds().top()))
        };
        let before = top(&mut w);
        let at = (24., before + 10.);
        w.mouse(Mouse::Move, at);
        w.wait(Duration::from_millis(80));
        assert_eq!(top(&mut w), before, "hover scrolled the list");
        let accent_tops = |w: &mut TestWindow| {
            w.update(|w, cx| {
                let mut rows = w
                    .painted_quads()
                    .iter()
                    .filter(|q| {
                        q.background.as_solid() == Some(color(Theme::get(cx).tokens.accent))
                    })
                    .map(|q| q.bounds.top().0 / w.scale_factor())
                    .collect::<Vec<_>>();
                rows.dedup();
                rows
            })
        };
        assert_eq!(accent_tops(&mut w), [top(&mut w)]);
        wheel(&mut w, at, -30.);
        assert!(top(&mut w) < before - 20.);
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
        assert_eq!(w.bounds("language")[1], 0.);
        assert_eq!(w.focus_label(), WORDS[0]);
        assert_eq!(
            accent_tops(&mut w),
            [top(&mut w)],
            "the clipped row lost its accent"
        );
        wheel(&mut w, at, -60.);
        assert!(top(&mut w) + 40. < w.bounds("menu")[1]);
        assert_eq!(w.focus_label(), WORDS[0]);
        assert!(
            accent_tops(&mut w).is_empty(),
            "another row took the accent"
        );
        wheel(&mut w, at, 60.);
        assert_eq!(
            accent_tops(&mut w),
            [top(&mut w)],
            "the row came back without its accent"
        );
        let scrolled = top(&mut w);
        w.mouse(Mouse::Move, (24., 64.));
        w.wait(Duration::from_millis(80));
        assert_eq!(top(&mut w), scrolled, "hover revealed a clipped entry");
        assert_eq!(w.focus_label(), WORDS[0]);
        assert_eq!(accent_tops(&mut w), [top(&mut w)]);
        w.press("enter");
        assert_eq!(*events.borrow(), [PickLanguage(None)]);
    }

    #[test]
    fn an_outside_press_reaches_the_other_control() {
        let (mut w, events) = control_page(0., |send| {
            div()
                .flex()
                .child(language_list("Language", &entries(Some(En)), send.clone()))
                .child(push_button(
                    "next",
                    "Next",
                    Rc::new(move |_, cx| send(UiEvent::Tab(Tab::About), cx)),
                ))
                .into_any_element()
        });
        open(&mut w);
        w.mouse(Mouse::Down, (165., 15.));
        w.wait(Duration::from_millis(80));
        w.mouse(Mouse::Up, (165., 15.));
        assert_eq!(*events.borrow(), [UiEvent::Tab(Tab::About)]);
        assert!(w.tree().all("MenuListOption").is_empty());
        assert_eq!(w.focus_label(), "Next");
    }

    #[test]
    fn a_press_over_the_hidden_half_of_the_button_reaches_the_control_above() {
        use crate::ui::ScrollArea;

        struct Page {
            pane: Entity<ScrollArea>,
            send: Send,
        }
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let send = self.send.clone();
                let content = div().h(px(400.)).child(language_list(
                    "Language",
                    &entries(Some(En)),
                    send.clone(),
                ));
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(push_button(
                        "next",
                        "Next",
                        Rc::new(move |_, cx| send(UiEvent::Tab(Tab::About), cx)),
                    ))
                    .child(ScrollArea::show(&self.pane, content.into_any_element()))
            }
        }
        let events = Events::default();
        let out = events.clone();
        let mut w = TestWindow::open((360., 200.), move |_, cx| Page {
            pane: cx.new(|cx| ScrollArea::new("page", cx)),
            send: Rc::new(move |event, _| out.borrow_mut().push(event)),
        });
        wheel(&mut w, (250., 90.), -15.);
        assert_eq!(w.bounds("language")[1], 15.);
        w.click((10., 38.));
        assert_eq!(w.tree().all("MenuListOption").len(), 4);
        w.mouse(Mouse::Down, (10., 22.));
        w.wait(Duration::from_millis(80));
        w.mouse(Mouse::Up, (10., 22.));
        assert_eq!(*events.borrow(), [UiEvent::Tab(Tab::About)]);
        assert!(w.tree().all("MenuListOption").is_empty());
        assert_eq!(w.focus_label(), "Next");
        assert_eq!(
            w.update(|w, cx| {
                let page = w.root::<Page>().flatten().unwrap();
                page.read(cx).pane.read(cx).offset()
            }),
            px(-15.)
        );
    }

    #[test]
    fn a_second_press_with_frames_only_closes() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        w.mouse(Mouse::Down, BUTTON);
        w.wait(Duration::from_millis(80));
        w.mouse(Mouse::Up, BUTTON);
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn hiding_the_window_closes_the_list() {
        let (mut w, events) = page(Some(En));
        open(&mut w);
        w.visibility(gpui::WindowVisibility::Hidden);
        w.visibility(gpui::WindowVisibility::Visible);
        closed(&mut w);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn leaving_the_window_keeps_the_focused_entry_highlighted() {
        for exit in [true, false] {
            let (mut w, _) = page(Some(En));
            open(&mut w);
            let highlighted = |w: &mut TestWindow| {
                w.update(|w, cx| {
                    shapes(w).iter().any(|q| {
                        q.background.as_solid() == Some(color(Theme::get(cx).tokens.accent))
                            && q.bounds.top().0 > 100.
                    })
                })
            };
            w.mouse(Mouse::Move, (22., 125.));
            assert!(highlighted(&mut w));
            if exit {
                w.update(|w, cx| {
                    w.dispatch_event(PlatformInput::MouseExited(Default::default()), cx);
                });
            } else {
                w.deactivate();
                w.update(|w, _| w.refresh());
            }
            assert!(highlighted(&mut w), "lost accent on exit={exit}");
        }
    }
}
