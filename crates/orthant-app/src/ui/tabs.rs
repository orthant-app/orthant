use super::{
    Send, control,
    icons::{Icon, icon},
    text::text,
    theme::{Theme, color},
};
use gpui::{App, FontWeight, IntoElement, RenderOnce, Role, Window, div, prelude::*, px};
use orthant_core::screens::{Tab, TabView, UiEvent};
use std::rc::Rc;

pub(crate) fn tab_bar(tabs: &[TabView], send: Send) -> impl IntoElement {
    Tabs(tabs.to_vec(), send)
}

#[derive(IntoElement)]
struct Tabs(Vec<TabView>, Send);

impl RenderOnce for Tabs {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::get(cx).tokens;
        let mut bar = div()
            .id("tabs")
            .debug_selector(|| "tabs".into())
            .role(Role::TabList)
            .flex()
            .p(px(2.))
            .rounded(px(8.))
            .bg(color(t.row_highlight))
            .border_1()
            .border_color(color(t.separator));
        let count = self.0.len();
        for (i, view) in self.0.into_iter().enumerate() {
            let (id, symbol) = match view.tab {
                Tab::General => ("general", Icon::Tune),
                Tab::About => ("about", Icon::Info),
            };
            let selected = view.selected;
            let send = self.1.clone();
            let tab = control(
                id,
                Role::Tab,
                view.name,
                Rc::new(move |_, cx| send(UiEvent::Tab(view.tab), cx)),
            )
            .ring(6., 2.)
            .aria_selected(selected)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "left" if i > 0 => window.focus_prev(cx),
                    "right" if i + 1 < count => window.focus_next(cx),
                    _ => return,
                }
                cx.stop_propagation();
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .debug_selector(move || format!("{id}-face"))
                    .mx(px(1.))
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(5.))
                    .border_1()
                    .border_color(color(if selected { t.separator } else { 0 }))
                    .rounded(px(6.))
                    .when(selected, |d| d.bg(color(t.content_background)))
                    .child(icon(
                        symbol,
                        13.,
                        if selected {
                            t.label_primary
                        } else {
                            t.label_secondary
                        },
                    ))
                    .child(text(view.text, 12.5).weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })),
            );
            bar = bar.child(tab);
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            .pt(px(14.))
            .pb(px(6.))
            .flex_shrink_0()
            .child(bar)
    }
}
