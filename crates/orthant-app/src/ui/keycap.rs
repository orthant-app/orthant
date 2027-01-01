use super::{
    icons::{Icon, icon},
    text::{line_height, text},
    theme::{Theme, color},
    tooltip,
};
use gpui::{App, BoxShadow, IntoElement, RenderOnce, Role, Window, div, prelude::*, px};
use orthant_core::screens::ChordView;

pub(crate) fn keycaps(chord: &ChordView) -> impl IntoElement {
    Keys(chord.clone())
}

#[derive(IntoElement)]
struct Keys(ChordView);

impl RenderOnce for Keys {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        let t = theme.tokens;
        let chord = self.0;
        if chord.keys.is_empty() {
            return text(chord.name, 12.)
                .read("unset-chord")
                .color(t.label_tertiary)
                .into_any_element();
        }
        let mut row = div()
            .id(gpui::SharedString::from(format!("chord-{}", chord.name)))
            .flex()
            .items_center()
            .flex_wrap()
            .role(Role::Label)
            .aria_value(chord.name)
            .a11y_synthetic_children(|builder| builder.parent_node().clear_children());
        if let Some(warning) = chord.warning {
            let sign = div()
                .debug_selector(|| "chord-warning".into())
                .size(px(15.))
                .child(icon(Icon::Warning, 15., t.warning));
            row = row
                .aria_description(warning.clone())
                .child(tooltip(warning, sign.into_any_element()))
                .child(div().w(px(5.)));
        }
        for (i, key) in chord.keys.into_iter().enumerate() {
            let cap = div()
                .debug_selector(move || format!("key-{i}"))
                .flex_shrink_0()
                .min_w(px(21.))
                .px(px(5.))
                .h(px(line_height(11.5, 1.25, theme.text_scale) + 7.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(color(t.keycap_fill))
                .border_1()
                .border_color(color(t.keycap_border))
                .shadow(vec![BoxShadow::new(px(0.), px(1.), color(t.keycap_shadow))])
                .child(text(key, 11.5).times(1.25).keycap().centered());
            #[cfg(test)]
            let cap = super::fit::fixed_box("keycap", cap);
            row = row.child(div().flex_shrink_0().pl(px(3.)).child(cap));
        }
        row.into_any_element()
    }
}
