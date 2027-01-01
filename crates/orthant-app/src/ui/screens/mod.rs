mod about;
mod general;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::view;

use super::{ScrollArea, Send, tab_bar, theme::Theme};
use gpui::{Context, Entity, IntoElement, Render, RenderImage, Window, div, prelude::*};
use orthant_core::screens::{Pane, Screen, WindowView};
use std::sync::Arc;

pub(crate) struct Screens {
    send: Send,
    icon: Arc<RenderImage>,
    view: Option<WindowView>,
    general: Entity<ScrollArea>,
    about: Entity<ScrollArea>,
}

impl Screens {
    pub fn new(send: Send, cx: &mut Context<Self>) -> Self {
        Self {
            send,
            icon: about::icon(cx, 1.),
            view: None,
            general: cx.new(|cx| ScrollArea::new("general-pane", cx)),
            about: cx.new(|cx| ScrollArea::new("about-pane", cx)),
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.view.take().map(|v| v.screen),
            Some(Screen::Settings(_))
        ) {
            self.general = cx.new(|cx| ScrollArea::new("general-pane", cx));
            self.about = cx.new(|cx| ScrollArea::new("about-pane", cx));
        }
    }

    pub fn set(&mut self, view: WindowView, cx: &mut Context<Self>) {
        if !matches!(view.screen, Screen::Settings(_)) {
            self.clear(cx);
        }
        Theme::set_language(cx, view.lang);
        self.view = Some(view);
        cx.notify();
    }
}

impl Render for Screens {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.icon = about::icon(cx, window.scale_factor());
        let page = div().size_full().flex().flex_col();
        let Some(Screen::Settings(settings)) = self.view.as_ref().map(|v| &v.screen) else {
            return page;
        };
        let page = page.child(tab_bar(&settings.tabs, self.send.clone()));
        match &settings.pane {
            Pane::General(view) => {
                page.child(general::pane(view, &self.general, &self.send, window, cx))
            }
            Pane::About(view) => page.child(ScrollArea::show(
                &self.about,
                about::pane(view, self.icon.clone(), cx).into_any_element(),
            )),
        }
    }
}
