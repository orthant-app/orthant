use super::{panel, press};
use crate::ui::{Glyph, Send, glyph, keycap::ReadyKeys, main_button, text::text, theme::Theme};
use gpui::{App, Div, FontWeight, Window, div, prelude::*, px};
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
    let width = (f32::from(window.viewport_size().width) - 2. * HORIZONTAL - CARD_GAP) / 2.;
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
    width: f32,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let t = Theme::get(cx).tokens;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w(px(width))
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
        .child(
            div()
                .mt(px(12.))
                .child(chords(view, width - 2. * CARD_INSET, id, window, cx)),
        )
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
        let natural = keys.iter().map(ReadyKeys::width).sum::<f32>()
            + keys.len().saturating_sub(1) as f32 * CHORD_GAP;
        let scale = (width / natural).min(1.);
        return row(CHORD_GAP * scale).children(
            keys.into_iter()
                .enumerate()
                .map(|(i, keys)| keys.draw(scale, id, i, cx)),
        );
    }

    let mut lines = div().flex().flex_col().gap(px(6.));
    let mut line = row(CHORD_GAP);
    let mut used = 0.;
    for (i, keys) in keys.into_iter().enumerate() {
        let span = keys.width().min(width);
        if used > 0. && used + CHORD_GAP + span > width {
            lines = lines.child(line);
            line = row(CHORD_GAP);
            used = 0.;
        }
        used += span + if used > 0. { CHORD_GAP } else { 0. };
        let scale = (width / keys.width()).min(1.);
        line = line.child(keys.draw(scale, id, i, cx));
    }
    lines.child(line)
}
