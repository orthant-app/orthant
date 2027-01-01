use crate::ui::{text::text, theme::Theme};
use gpui::{
    App, FontWeight, Image, ImageFormat, IntoElement, RenderImage, div, img, prelude::*, px,
};
use orthant_core::screens::AboutView;
use std::sync::{Arc, OnceLock};

pub(super) const ICON: &[u8] = include_bytes!("../../../assets/app_icon.png");

pub(super) fn icon(cx: &App) -> Arc<RenderImage> {
    static DECODED: OnceLock<Arc<RenderImage>> = OnceLock::new();
    DECODED
        .get_or_init(|| {
            Image::from_bytes(ImageFormat::Png, ICON.to_vec())
                .to_image_data(cx.svg_renderer())
                .expect("embedded app icon")
        })
        .clone()
}

pub(super) fn pane(view: &AboutView, icon: Arc<RenderImage>, cx: &App) -> impl IntoElement {
    let secondary = Theme::get(cx).tokens.label_secondary;
    div()
        .w_full()
        .min_h_full()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .px(px(24.))
        .py(px(28.))
        .child(
            div()
                .debug_selector(|| "app-icon".into())
                .size(px(64.))
                .flex_shrink_0()
                .child(img(icon).size_full()),
        )
        .child(
            div()
                .mt(px(12.))
                .child(text(view.name.clone(), 22.).weight(FontWeight::SEMIBOLD)),
        )
        .when_some(view.version.clone(), |d, version| {
            d.child(
                div()
                    .mt(px(4.))
                    .child(text(version, 13.).color(secondary).centered()),
            )
        })
        .child(
            div()
                .mt(px(16.))
                .child(text(view.tagline.clone(), 12.).color(secondary).centered()),
        )
}
