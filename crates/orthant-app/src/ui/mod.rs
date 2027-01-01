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
