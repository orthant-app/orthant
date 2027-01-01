use super::{panel, press};
use crate::ui::{Glyph, Send, glyph, keycap::ReadyKeys, main_button, text::text, theme::Theme};
use gpui::{App, Div, FontWeight, Pixels, Window, div, prelude::*, px};
use orthant_core::{
    identity::PlatformKind,
    screens::{CardView, ReadyView, UiEvent},
};

const HORIZONTAL: f32 = 34.;
const CARD_GAP: f32 = 12.;
const CARD_INSET: f32 = 17.;
const CHORD_GAP: f32 = 8.;

pub(super) fn page(view: &ReadyView, send: &Send, window: &Window, cx: &App) -> Div {
    let t = Theme::get(cx).tokens;
    let snap = |points| window.pixel_snap(px(points));
    let width = window
        .pixel_snap((window.viewport_size().width - 2. * snap(HORIZONTAL) - snap(CARD_GAP)) / 2.);
    div()
        .w_full()
        .min_h_full()
        .flex()
        .flex_col()
        .px(px(HORIZONTAL))
        .pt(px(34.))
        .pb(px(22.))
        .child(
            text(view.title.clone(), 19.)
                .read("ready-title")
                .centered()
                .weight(FontWeight::SEMIBOLD),
        )
        .child(
            div().mt(px(5.)).child(
                text(view.subtitle.clone(), 12.5)
                    .read("ready-subtitle")
                    .color(t.label_secondary)
                    .centered(),
            ),
        )
        .child(
            div()
                .mt(px(24.))
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .gap(px(CARD_GAP))
                        .child(card(
                            &view.grid,
                            "ready-grid",
                            &[Glyph::Grid],
                            width,
                            window,
                            cx,
                        ))
                        .child(card(
                            &view.direct,
                            "ready-direct",
                            &[Glyph::LeftHalf, Glyph::RightHalf, Glyph::LeftTwoThirds],
                            width,
                            window,
                            cx,
                        )),
                ),
        )
        .child(div().mt(px(20.)).flex().justify_end().child(main_button(
            "ready-done",
            &view.done,
            20.,
            press(send, UiEvent::Done),
        )))
}

fn card(
    view: &CardView,
    id: &'static str,
    shapes: &[Glyph],
    width: Pixels,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let t = Theme::get(cx).tokens;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w(width)
        .min_w(px(0.))
        .flex()
        .flex_col()
        .pt(px(CARD_INSET))
        .px(px(CARD_INSET))
        .pb(px(15.))
        .child(panel(10., t.content_background, 1., t.separator))
        .child(
            div()
                .h(px(34.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .children(shapes.iter().copied().map(glyph)),
        )
        .child(div().mt(px(12.)).child(chords(
            view,
            f32::from(width - 2. * window.pixel_snap(px(CARD_INSET))),
            id,
            window,
            cx,
        )))
        .child(
            div().mt(px(10.)).child(
                text(view.caption.clone(), 11.5)
                    .read("caption")
                    .times(1.45)
                    .color(t.label_secondary)
                    .centered(),
            ),
        )
}

fn chords(view: &CardView, width: f32, id: &str, window: &Window, cx: &App) -> Div {
    let keys: Vec<_> = view
        .chords
        .iter()
        .map(|chord| ReadyKeys::new(chord, window, cx))
        .collect();
    let row = |gap| div().flex().items_center().justify_center().gap(px(gap));
    if Theme::get(cx).platform == PlatformKind::Mac {
        let width_at = |scale| {
            let gap = window.pixel_snap(px(CHORD_GAP * scale));
            let total = keys
                .iter()
                .map(|keys| keys.width_at(scale, window, cx))
                .sum::<f32>()
                + keys.len().saturating_sub(1) as f32 * f32::from(gap);
            f32::from(window.pixel_snap(px(total)))
        };
        let scale = fit_scale(width, width_at);
        return row(CHORD_GAP * scale).children(
            keys.into_iter()
                .enumerate()
                .map(|(i, keys)| keys.draw(scale, id, i, window, cx)),
        );
    }

    row(CHORD_GAP)
        .flex_wrap()
        .gap_y(px(6.))
        .children(keys.into_iter().enumerate().map(|(i, keys)| {
            let scale = fit_scale(width, |scale| {
                f32::from(window.pixel_snap(px(keys.width_at(scale, window, cx))))
            });
            keys.draw(scale, id, i, window, cx)
        }))
}

fn fit_scale(width: f32, width_at: impl Fn(f32) -> f32) -> f32 {
    let mut high = (width / width_at(1.)).min(1.);
    if high == 1. || width_at(high) <= width {
        return high;
    }
    // Scaling a sum of lengths can round differently from scaling each length.
    let mut low = 0.;
    for _ in 0..12 {
        let scale = (low + high) / 2.;
        if width_at(scale) <= width {
            low = scale;
        } else {
            high = scale;
        }
    }
    low
}
