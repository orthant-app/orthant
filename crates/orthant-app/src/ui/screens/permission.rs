use super::press;
use crate::ui::{
    Glyph, Send, glyph,
    icons::{Icon, icon},
    main_button,
    text::text,
    theme::Theme,
};
use gpui::{App, Div, FontWeight, div, prelude::*, px};
use orthant_core::screens::{PermissionView, UiEvent};

pub(super) fn page(view: &PermissionView, send: &Send, cx: &App) -> Div {
    let t = Theme::get(cx).tokens;
    let (mark, ink) = if view.granted {
        (Icon::CheckCircle, 0xff34c759)
    } else {
        (Icon::More, t.label_tertiary)
    };
    let art = div()
        .debug_selector(|| "permission-art".into())
        .flex()
        .flex_wrap()
        .gap(px(7.))
        .children(
            [
                Glyph::LeftHalf,
                Glyph::TopRight,
                Glyph::BottomRight,
                Glyph::Maximize,
            ]
            .map(glyph),
        );
    div()
        .w_full()
        .min_h_full()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .px(px(24.))
        .py(px(12.))
        .child(
            div()
                .debug_selector(|| "permission-sheet".into())
                .w_full()
                .max_w(px(400.))
                .flex()
                .flex_col()
                .items_start()
                .child(art)
                .child(
                    div().mt(px(22.)).child(
                        text(view.title.clone(), 20.)
                            .read("permission-title")
                            .weight(FontWeight::SEMIBOLD),
                    ),
                )
                .child(
                    div().mt(px(10.)).child(
                        text(view.body.clone(), 12.5)
                            .read("permission-body")
                            .times(1.45)
                            .color(t.label_secondary),
                    ),
                )
                .child(div().mt(px(22.)).child(main_button(
                    "permission-open",
                    &view.button,
                    16.,
                    press(send, UiEvent::OpenAccessibility),
                )))
                .child(
                    div()
                        .mt(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(icon(mark, 15., ink))
                        .child(
                            text(view.status.clone(), 12.)
                                .read("permission-status")
                                .color(ink),
                        ),
                ),
        )
}
