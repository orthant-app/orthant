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
mod scroll;
mod tabs;
mod tooltip;

// Used by the settings and first-launch screens.
#[allow(unused_imports)]
pub(crate) use {
    buttons::{checkbox, link, main_button, push_button},
    control::{Control, Press, Send, control, traverse},
    scroll::ScrollArea,
    tabs::tab_bar,
    tooltip::tooltip,
};
