pub(crate) mod icons;
pub(crate) mod menu;
pub(crate) mod text;
pub(crate) mod text_field;
pub(crate) mod theme;

#[cfg(test)]
pub(crate) mod testing;

mod buttons;
mod control;
#[cfg(test)]
pub(crate) mod fit;
mod glyph;
mod keycap;
mod popup;
mod preview;
pub(crate) mod screens;
mod scroll;
mod stepper;
mod tabs;
mod tooltip;

// Unlike quads, paths preserve fractional edges at every display scale.
fn paint_path(w: &mut gpui::Window, _cx: &mut gpui::App, path: gpui::PathBuilder, ink: gpui::Hsla) {
    let path = path.build().unwrap();
    #[cfg(test)]
    if _cx.has_global::<testing::Paths>() {
        let painted =
            gpui::PaintedPath::new(path.clone(), w.scale_factor(), w.content_mask(), ink.into());
        painted.append_to(
            &mut _cx.global_mut::<testing::Paths>().0,
            &mut vec![],
            &mut vec![],
        );
    }
    w.paint_path(path, ink);
}

// Used by the settings and first-launch screens.
#[allow(unused_imports)]
pub(crate) use {
    buttons::{checkbox, link, main_button, push_button},
    control::{Control, Press, Send, control, traverse},
    glyph::{Glyph, glyph},
    keycap::keycaps,
    popup::language_list,
    preview::grid_preview,
    scroll::ScrollArea,
    stepper::stepper,
    tabs::tab_bar,
    tooltip::tooltip,
};
