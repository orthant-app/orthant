use super::{
    icons::{Icon, icon},
    text::{line_height, measured_width, text},
    theme::{Theme, color},
    tooltip,
};
use gpui::{
    AnyElement, App, BoxShadow, IntoElement, RenderOnce, Role, Window, div, prelude::*, px,
};
use orthant_core::screens::ChordView;

pub(super) const UNSET_LABEL: &str = "unset-chord";

const SIZE: f32 = 11.5;
const HEIGHT: f32 = 1.25;
const MIN_WIDTH: f32 = 21.;
const PAD: f32 = 5.;
const EDGE: f32 = 1.;
const BEFORE_KEY: f32 = 3.;
const BEFORE_WARNING: f32 = 5.;
const READY_WARNING: f32 = 14.;

pub(crate) fn keycaps(chord: &ChordView) -> impl IntoElement {
    Keys(chord.clone())
}

// At full size the ready card uses the same caps as General. Measure that
// row once, then scale its cap boxes, ink and gaps by the same factor.
pub(super) struct ReadyKeys<'a> {
    chord: &'a ChordView,
    widths: Vec<f32>,
}

impl<'a> ReadyKeys<'a> {
    pub fn new(chord: &'a ChordView, w: &Window, cx: &App) -> Self {
        let widths: Vec<_> = chord
            .keys
            .iter()
            .map(|key| {
                let ink = text(key.clone(), SIZE)
                    .keycap()
                    .metrics(None, w, cx)
                    .last_width;
                (f32::from(ink).ceil() + 2. * (PAD + EDGE)).max(MIN_WIDTH)
            })
            .collect();
        Self { chord, widths }
    }

    pub fn width_at(&self, scale: f32, window: &Window, cx: &App) -> f32 {
        if self.widths.is_empty() {
            return f32::from(measured_width(
                text(self.chord.name.clone(), 12.)
                    .scaled(scale)
                    .metrics(None, window, cx)
                    .last_width,
                window,
            ));
        }
        let snap = |points| f32::from(window.pixel_snap(px(points * scale)));
        self.widths
            .iter()
            .map(|&width| snap(width) + snap(BEFORE_KEY))
            .sum::<f32>()
            + if self.chord.warning.is_some() {
                snap(READY_WARNING) + snap(BEFORE_WARNING)
            } else {
                0.
            }
    }

    pub fn draw(self, scale: f32, id: &str, index: usize, window: &Window, cx: &App) -> AnyElement {
        let name = format!("{id}-chord-{index}");
        div()
            .id(gpui::SharedString::from(name.clone()))
            .debug_selector(move || name)
            .flex_shrink_0()
            .child(draw(
                self.chord.clone(),
                Some(Fitted {
                    card: id,
                    index,
                    scale,
                    widths: &self.widths,
                }),
                window,
                cx,
            ))
            .into_any_element()
    }
}

#[derive(IntoElement)]
struct Keys(ChordView);

impl RenderOnce for Keys {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        draw(self.0, None, window, cx)
    }
}

struct Fitted<'a> {
    card: &'a str,
    index: usize,
    scale: f32,
    widths: &'a [f32],
}

fn draw(chord: ChordView, fitted: Option<Fitted<'_>>, window: &Window, cx: &App) -> AnyElement {
    let theme = Theme::get(cx);
    let t = theme.tokens;
    let scale = fitted.as_ref().map_or(1., |f| f.scale);
    if chord.keys.is_empty() {
        return text(chord.name, 12.)
            .read(UNSET_LABEL)
            .color(t.label_tertiary)
            .scaled(scale)
            .into_any_element();
    }
    let mut row = div()
        .id(gpui::SharedString::from(format!("chord-{}", chord.name)))
        .flex()
        .items_center()
        .when(fitted.is_none(), |d| d.flex_wrap())
        .role(Role::Label)
        .aria_value(chord.name)
        .a11y_synthetic_children(|builder| builder.parent_node().clear_children());
    if let Some(warning) = chord.warning {
        let (id, side) = match &fitted {
            Some(f) => (
                format!("{}-warning-{}", f.card, f.index),
                READY_WARNING * scale,
            ),
            None => ("chord-warning".into(), 15.),
        };
        let sign = div()
            .debug_selector(move || id)
            .size(px(side))
            .flex_shrink_0()
            .child(icon(Icon::Warning, side, t.warning));
        row = row
            .aria_description(warning.clone())
            .child(tooltip(warning, sign.into_any_element()))
            .child(div().flex_shrink_0().w(px(BEFORE_WARNING * scale)));
    }
    let mut caps = div().flex();
    if let Some(f) = &fitted {
        let name = format!("{}-keys-{}", f.card, f.index);
        caps = caps.debug_selector(move || name).flex_shrink_0();
    }
    let height = window.pixel_snap(px(line_height(SIZE, HEIGHT, theme.text_scale) * scale))
        + window.pixel_snap(px(7. * scale));
    for (i, key) in chord.keys.into_iter().enumerate() {
        let mut cap = div()
            .debug_selector(move || format!("key-{i}"))
            .flex_shrink_0()
            .min_w(px(MIN_WIDTH * scale))
            .px(px(PAD * scale))
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5. * scale))
            .bg(color(t.keycap_fill))
            .border_color(color(t.keycap_border))
            .shadow(vec![BoxShadow::new(
                px(0.),
                px(scale),
                color(t.keycap_shadow),
            )])
            .when_some(fitted.as_ref(), |d, f| d.w(px(f.widths[i] * scale)))
            .child(
                text(key, SIZE)
                    .times(HEIGHT)
                    .keycap()
                    .centered()
                    .scaled(scale),
            );
        let stroke = Some(px(EDGE * scale).into());
        cap.style().border_widths = gpui::EdgesRefinement {
            top: stroke,
            right: stroke,
            bottom: stroke,
            left: stroke,
        };
        #[cfg(test)]
        let cap = super::fit::fixed_box("keycap", cap);
        let key = div().flex_shrink_0().pl(px(BEFORE_KEY * scale)).child(cap);
        if fitted.is_some() {
            caps = caps.child(key);
        } else {
            row = row.child(key);
        }
    }
    row.when(fitted.is_some(), |d| d.child(caps))
        .into_any_element()
}
