use super::{panel, press};
use crate::ui::{
    Send, control,
    icons::{Icon, icon},
    text::{measured_width, text},
    theme::Theme,
};
use gpui::{App, Div, Pixels, Role, Window, div, prelude::*, px};
use orthant_core::{
    recovery::NoticeAction,
    screens::{NoticeView, UiEvent},
};

const MARGIN: f32 = 20.;
const INSET: f32 = 12.;
const VERTICAL: f32 = 10.;
const ICON: f32 = 14.;
const ICON_GAP: f32 = 8.;
const LINK_GAP: f32 = 8.;
const BOTTOM: f32 = 12.;

pub(super) fn banner(view: &NoticeView, send: &Send, window: &Window, cx: &App) -> (Div, Pixels) {
    let t = Theme::get(cx).tokens;
    let snap = |points| window.pixel_snap(px(points));
    let width = window.pixel_snap(
        window.viewport_size().width
            - 2. * (snap(MARGIN) + snap(INSET))
            - snap(ICON)
            - snap(ICON_GAP),
    );
    let gap = snap(LINK_GAP);
    let message = text(view.text.clone(), 11.5)
        .times(1.4)
        .read("notice-message");
    let metrics = message.metrics(Some(width), window, cx);

    // Use the remaining space on the last line, then give each link a
    // whole place in the next line when it would run past the edge.
    let mut left = measured_width(metrics.last_width, window) + gap;
    let mut top = metrics.height - metrics.line_height;
    let mut line_height = metrics.line_height;
    let mut words = div().relative().w(width).child(message);
    for (label, action) in &view.buttons {
        let link = text(label.clone(), 11.5).times(1.4).color(t.link);
        let size = link.metrics(None, window, cx);
        let span = measured_width(size.last_width, window).min(width);
        if left + span > width {
            left = px(0.);
            top += line_height;
            line_height = metrics.line_height;
        }
        line_height = line_height.max(link.metrics(Some(width), window, cx).height);
        let button = control(
            id(*action),
            Role::Button,
            label.clone(),
            press(send, UiEvent::Notice(*action)),
        )
        .ring(4., 2.)
        .child(link);
        words = words.child(
            div()
                .absolute()
                .top(top)
                .left(left)
                .max_w(width)
                .child(button),
        );
        left += span + gap;
    }
    let words_height = top + line_height;
    let height = words_height.max(snap(ICON) + snap(1.)) + 2. * snap(VERTICAL) + snap(BOTTOM);
    let wash = (t.warning & 0x00ff_ffff) | 0x1a00_0000;
    let edge = (t.warning & 0x00ff_ffff) | 0x5900_0000;
    let banner = div().flex_shrink_0().px(px(MARGIN)).pb(px(BOTTOM)).child(
        div()
            .debug_selector(|| "settings-notice".into())
            .w_full()
            .flex()
            .items_start()
            .gap(px(ICON_GAP))
            .px(px(INSET))
            .py(px(VERTICAL))
            .child(panel(8., wash, 1., edge))
            .child(div().mt(px(1.)).child(icon(Icon::Warning, ICON, t.warning)))
            .child(words.min_h(words_height)),
    );
    (banner, height)
}

fn id(action: NoticeAction) -> &'static str {
    match action {
        NoticeAction::TryAgain => "notice-try-again",
        NoticeAction::ImportAgain => "notice-import-again",
        NoticeAction::AskKeep => "notice-ask-keep",
        NoticeAction::Keep => "notice-keep",
        NoticeAction::UseSaved => "notice-use-saved",
        NoticeAction::Cancel => "notice-cancel",
    }
}
