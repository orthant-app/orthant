use crate::ui::{text::text, theme::Theme};
use gpui::{
    App, Div, FontWeight, Image, ImageFormat, IntoElement, RenderImage, div, img, prelude::*, px,
};
use orthant_core::screens::AboutView;
use std::sync::{Arc, OnceLock};

pub(super) const ICON: &[u8] = include_bytes!("../../../assets/app_icon.png");

const ICON_SIZE: u32 = 64;

pub(super) fn icon(cx: &App, scale: f32) -> Arc<RenderImage> {
    static LEVELS: OnceLock<Vec<Arc<RenderImage>>> = OnceLock::new();
    let levels = LEVELS.get_or_init(|| {
        let decode = |bytes| {
            Image::from_bytes(ImageFormat::Png, bytes)
                .to_image_data(cx.svg_renderer())
                .expect("embedded app icon")
        };
        let original = decode(ICON.to_vec());
        let mut side = original.size(0).width.0 as u32;
        let mut pixels = original.as_bytes(0).unwrap().to_vec();
        // GPUI exposes BGRA bytes, but takes encoded images as input.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let mut levels = vec![original];
        while side >= 2 * ICON_SIZE {
            pixels = halve(&pixels, side as usize);
            side /= 2;
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, side, side);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_compression(png::Compression::NoCompression);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
            levels.push(decode(bytes));
        }
        levels
    });
    levels
        .iter()
        .find(|image| (image.size(0).width.0 as f32) < 2. * ICON_SIZE as f32 * scale)
        .unwrap_or_else(|| levels.last().unwrap())
        .clone()
}

pub(super) fn halve(pixels: &[u8], side: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(side * side);
    for rows in pixels.as_chunks::<4>().0.chunks_exact(2 * side) {
        let (top, bottom) = rows.split_at(side);
        for (a, b) in top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0) {
            let mut alpha = 0u32;
            let mut rgb = [0u32; 3];
            for pixel in a.iter().chain(b) {
                let weight = u32::from(pixel[3]);
                alpha += weight;
                for i in 0..3 {
                    rgb[i] += u32::from(pixel[i]) * weight;
                }
            }
            out.extend(rgb.map(|sum| ((sum + alpha / 2) / alpha.max(1)) as u8));
            out.push(((alpha + 2) / 4) as u8);
        }
    }
    out
}

pub(super) fn pane(
    view: &AboutView,
    icon: Arc<RenderImage>,
    notice: Option<Div>,
    cx: &App,
) -> impl IntoElement {
    let secondary = Theme::get(cx).tokens.label_secondary;
    let details = div()
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .px(px(24.))
        .py(px(28.))
        .child(
            div()
                .debug_selector(|| "app-icon".into())
                .size(px(ICON_SIZE as f32))
                .flex_shrink_0()
                .child(img(icon).size_full()),
        )
        .child(
            div().mt(px(12.)).child(
                text(view.name.clone(), 22.)
                    .read("app-name")
                    .weight(FontWeight::SEMIBOLD),
            ),
        )
        .when_some(view.version.clone(), |d, version| {
            d.child(
                div().mt(px(4.)).child(
                    text(version, 13.)
                        .read("version")
                        .color(secondary)
                        .centered(),
                ),
            )
        })
        .child(
            div().mt(px(16.)).child(
                text(view.tagline.clone(), 12.)
                    .read("tagline")
                    .color(secondary)
                    .centered(),
            ),
        );
    if let Some(notice) = notice {
        div()
            .w_full()
            .min_h_full()
            .flex()
            .flex_col()
            .child(notice)
            .child(details.flex_1())
    } else {
        details.min_h_full()
    }
}
