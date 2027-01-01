mod about;
mod general;
mod notice;
#[cfg(test)]
mod notice_tests;
mod permission;
#[cfg(test)]
mod permission_tests;
mod ready;
#[cfg(test)]
mod ready_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use test_support::view;

use super::{
    Press, ScrollArea, Send, paint_path,
    preview::rounded_rect,
    tab_bar,
    text::line_height,
    theme::{Theme, color},
};
use gpui::{
    App, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, PathBuilder, Render, RenderImage,
    Window, canvas, div, prelude::*, px,
};
use orthant_core::screens::{Pane, Screen, UiEvent, WindowView};
use std::{mem::discriminant, rc::Rc, sync::Arc};

pub(crate) struct Screens {
    send: Send,
    icon: Arc<RenderImage>,
    view: Option<WindowView>,
    general: Entity<ScrollArea>,
    about: Entity<ScrollArea>,
    onboarding: Entity<ScrollArea>,
}

impl Screens {
    pub fn new(send: Send, cx: &mut Context<Self>) -> Self {
        Self {
            send,
            icon: about::icon(cx, 1.),
            view: None,
            general: cx.new(|cx| ScrollArea::new("general-pane", cx)),
            about: cx.new(|cx| ScrollArea::new("about-pane", cx)),
            onboarding: cx.new(|cx| ScrollArea::new("onboarding-pane", cx)),
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        match self.view.take().map(|v| v.screen) {
            Some(Screen::Settings(_)) => {
                self.general = cx.new(|cx| ScrollArea::new("general-pane", cx));
                self.about = cx.new(|cx| ScrollArea::new("about-pane", cx));
            }
            Some(Screen::Permission(_) | Screen::Ready(_)) => {
                self.onboarding = cx.new(|cx| ScrollArea::new("onboarding-pane", cx));
            }
            None => {}
        }
    }

    pub fn set(&mut self, view: WindowView, cx: &mut Context<Self>) {
        if self
            .view
            .as_ref()
            .is_some_and(|old| discriminant(&old.screen) != discriminant(&view.screen))
        {
            self.clear(cx);
        }
        Theme::set_language(cx, view.lang);
        self.view = Some(view);
        cx.notify();
    }

    pub fn default_button(
        screens: Entity<Self>,
        root: FocusHandle,
    ) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) {
        move |event, window, cx| {
            let key = &event.keystroke;
            if key.key != "enter"
                || event.is_held
                || key.modifiers.modified()
                || !root.is_focused(window)
            {
                return;
            }
            let screens = screens.read(cx);
            let action = match screens.view.as_ref().map(|v| &v.screen) {
                Some(Screen::Permission(_)) => UiEvent::OpenAccessibility,
                Some(Screen::Ready(_)) => UiEvent::Done,
                _ => return,
            };
            let send = screens.send.clone();
            send(action, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for Screens {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.icon = about::icon(cx, window.scale_factor());
        let page = div().size_full().flex().flex_col();
        let settings = match self.view.as_ref().map(|v| &v.screen) {
            Some(Screen::Settings(settings)) => settings,
            Some(Screen::Permission(view)) => {
                let body = permission::page(view, &self.send, cx).into_any_element();
                return page.child(ScrollArea::show(&self.onboarding, body));
            }
            Some(Screen::Ready(view)) => {
                let body = ready::page(view, &self.send, window, cx).into_any_element();
                return page.child(ScrollArea::show(&self.onboarding, body));
            }
            None => return page,
        };
        let mut page = page.child(tab_bar(&settings.tabs, self.send.clone()));
        let inline = settings.notice.as_ref().and_then(|view| {
            let (banner, height) = notice::banner(view, &self.send, window, cx);
            let scale = Theme::get(cx).text_scale;
            // Tabs and the General footer both take one text line and 38
            // points of padding and borders outside the scrolling area.
            let chrome = px(38. + line_height(12.5, 1.43, scale));
            let fixed = if matches!(settings.pane, Pane::General(_)) {
                2. * chrome
            } else {
                chrome
            };
            if window.viewport_size().height - fixed - height < px(160.) {
                Some(banner)
            } else {
                page.extend([banner.into_any_element()]);
                None
            }
        });
        match &settings.pane {
            Pane::General(view) => page.child(general::pane(
                view,
                &self.general,
                &self.send,
                inline,
                window,
                cx,
            )),
            Pane::About(view) => page.child(ScrollArea::show(
                &self.about,
                about::pane(view, self.icon.clone(), inline, cx).into_any_element(),
            )),
        }
    }
}

fn press(send: &Send, event: UiEvent) -> Press {
    let send = send.clone();
    Rc::new(move |_, cx| send(event, cx))
}

fn panel(radius: f32, fill: u32, stroke: f32, edge: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let background = rounded_rect(PathBuilder::fill(), bounds, radius);
            paint_path(window, cx, background, color(fill));
            let outline = rounded_rect(
                PathBuilder::stroke(px(stroke)),
                bounds.dilate(px(-stroke / 2.)),
                radius - stroke / 2.,
            );
            paint_path(window, cx, outline, color(edge));
        },
    )
    .absolute()
    .inset_0()
}
