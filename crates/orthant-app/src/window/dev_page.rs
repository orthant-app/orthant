//! The recording can identify a page even from one corner.
use crate::ui::{text_field::TextField, theme::Theme};
use gpui::{App, Entity, IntoElement, Role, div, prelude::*, px, rgb};
use orthant_core::{identity::AppIdentity, strings::Strings};

pub(super) fn field(cx: &mut App) -> Entity<TextField> {
    let strings = Strings {
        lang: Theme::get(cx).lang,
        app: AppIdentity::dev().display_name,
    };
    cx.new(|cx| TextField::new("", strings.region_sheet_name(), strings, cx))
}

pub(super) fn page(index: u8, field: Option<&Entity<TextField>>) -> impl IntoElement {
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
        .flex()
        .items_center()
        .justify_center()
        .when(index == 0, |page| {
            page.child(field.expect("page A owns the field").clone())
        })
        .child(corner().top(inset).left(inset))
        .child(corner().top(inset).right(inset))
        .child(corner().bottom(inset).left(inset))
        .child(corner().bottom(inset).right(inset))
}
