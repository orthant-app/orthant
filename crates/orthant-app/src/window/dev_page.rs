//! The recording can identify a page even from one corner.
use gpui::{IntoElement, Role, div, prelude::*, px, rgb};

pub(super) fn page(index: u8) -> impl IntoElement {
    let (label, background, marker) = if index == 0 {
        ("Page A", 0x19324d, 0x00e5b0)
    } else {
        ("Page B", 0xf4dfba, 0xc12264)
    };
    let corner = || div().absolute().size(px(8.)).bg(rgb(marker));
    // Clear the rounded corners of the window.
    let inset = px(12.);
    div()
        .id("dev-page")
        .role(Role::Group)
        .aria_label(label)
        .size_full()
        .bg(rgb(background))
        .child(corner().top(inset).left(inset))
        .child(corner().top(inset).right(inset))
        .child(corner().bottom(inset).left(inset))
        .child(corner().bottom(inset).right(inset))
}
