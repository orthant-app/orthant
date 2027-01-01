use super::press;
use crate::ui::{
    ScrollArea, Send, checkbox, grid_preview, keycaps, language_list, link, push_button, stepper,
    text::{Text, font, text},
    theme::{Theme, color},
};
use gpui::{App, Div, Entity, FontWeight, IntoElement, TextRun, Window, div, prelude::*, px};
use orthant_core::screens::{AccessibilityView, GeneralView, LoginView, UiEvent};

fn column() -> Div {
    div().flex().flex_col().items_start()
}

struct Layout {
    labels_above: bool,
    preview_below: bool,
}

impl Layout {
    fn new(view: &GeneralView, window: &Window, theme: &Theme) -> Self {
        let width = |s: &str, size: f32| {
            let run = TextRun {
                len: s.len(),
                font: font(theme.platform, theme.lang, FontWeight::NORMAL),
                color: color(theme.tokens.label_primary),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(
                window
                    .text_system()
                    .layout_line(s, px(size * theme.text_scale), &[run], None)
                    .width,
            )
            .ceil()
        };
        let labels = [
            &view.open_grid_label,
            &view.grid_label,
            &view.gaps_label,
            &view.startup_label,
            &view.language_label,
        ];
        let longest = labels
            .into_iter()
            .chain(view.accessibility.iter().map(|a| &a.label))
            .map(|s| width(s, 13.))
            .fold(0., f32::max);
        // Keep room for the stepper's caption, value, arrows and unit.
        let step = (58. + 34.) * theme.text_scale
            + 19.
            + view
                .gap_size
                .unit
                .as_deref()
                .map_or(0., |s| 6. + width(s, 12.));
        let controls = step.max(24. + width(&view.gaps.label, 13.));
        let available = f32::from(window.viewport_size().width) - 48.;
        let labels_above = longest > 118. || controls > available - 132.;
        let preview_below = labels_above || controls > available - 132. - 196. - 8.;
        Self {
            labels_above,
            preview_below,
        }
    }

    fn group(&self, label: Text, fields: Div) -> Div {
        if self.labels_above {
            column()
                .w_full()
                .gap(px(6.))
                .child(label)
                .child(fields.w_full())
        } else {
            div()
                .flex()
                .w_full()
                .items_start()
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .flex_shrink_0()
                        .w(px(132.))
                        .pt(px(2.))
                        .pr(px(14.))
                        .child(label),
                )
                .child(fields.min_w(px(0.)).flex_1())
        }
    }

    fn grid(&self, v: &GeneralView, send: &Send) -> Div {
        let grid = self.group(
            text(v.grid_label.clone(), 13.).read("grid-label"),
            column()
                .gap(px(6.))
                .child(stepper(&v.columns, send.clone()))
                .child(stepper(&v.rows, send.clone())),
        );
        let gaps = self.group(
            text(v.gaps_label.clone(), 13.).read("gaps-label"),
            column()
                .gap(px(7.))
                .child(checkbox("gaps", &v.gaps, press(send, UiEvent::ToggleGaps)))
                .child(
                    div()
                        .when(!v.gap_size.enabled, |d| d.opacity(0.42))
                        .child(stepper(&v.gap_size, send.clone())),
                ),
        );
        let controls = column().gap(px(15.)).child(grid).child(gaps);
        let preview = grid_preview(&v.preview);
        if self.preview_below {
            column()
                .w_full()
                .gap(px(8.))
                .child(controls.w_full())
                .child(
                    div()
                        .when(!self.labels_above, |d| d.pl(px(132.)))
                        .child(preview),
                )
        } else {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(controls.flex_1().min_w(px(0.)))
                .child(preview)
        }
    }
}

fn accessibility(view: &AccessibilityView, send: &Send, theme: &Theme) -> Div {
    let dot = div()
        .debug_selector(|| "accessibility-dot".into())
        .size(px(8.))
        .rounded_full()
        .flex_shrink_0()
        .bg(color(if view.granted {
            0xff34c759
        } else {
            theme.tokens.warning
        }));
    let message = text(view.text.clone(), 13.).read("permission-state");
    let row = div().flex().gap(px(7.)).w_full();
    if view.granted {
        return column()
            .debug_selector(|| "accessibility-row".into())
            .min_h(px(21.))
            .child(row.items_center().child(dot).child(message));
    }
    column()
        .gap(px(9.))
        .child(
            row.items_start()
                .child(dot.mt(px(5.)))
                .child(div().min_w(px(0.)).flex_1().child(message.times(1.35))),
        )
        .when_some(view.button.as_ref(), |d, button| {
            d.child(push_button(
                "accessibility",
                button,
                press(send, UiEvent::OpenAccessibility),
            ))
        })
}

fn login(view: &LoginView, send: &Send, theme: &Theme) -> Div {
    column()
        .child(checkbox(
            "login",
            &view.check,
            press(send, UiEvent::ToggleLogin),
        ))
        .when_some(view.note.as_ref(), |d, note| {
            d.child(
                div().mt(px(6.)).w(px(320.)).child(
                    text(note.clone(), 11.5)
                        .read("login-note")
                        .times(1.45)
                        .color(theme.tokens.label_secondary),
                ),
            )
        })
        .when_some(view.link.as_ref(), |d, label| {
            d.child(div().mt(px(7.)).child(link(
                "login-settings",
                label,
                press(send, UiEvent::OpenLoginSettings),
            )))
        })
}

pub(super) fn pane(
    view: &GeneralView,
    scroll: &Entity<ScrollArea>,
    send: &Send,
    notice: Option<Div>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let theme = Theme::get(cx);
    let layout = Layout::new(view, window, theme);
    // At 1x GPUI rounds half a point to zero. Share the extra pixel
    // between consecutive separators so the rows stay aligned.
    let scale = window.scale_factor();
    let mut count = 0;
    let mut line = || {
        count += 1;
        let height = if scale == 1. {
            32. + (count % 2) as f32
        } else {
            32.5
        };
        div().w_full().pt(px(16.)).h(px(height)).child(
            div()
                .w_full()
                .h(px(0.5_f32.max(1. / scale)))
                .bg(color(theme.tokens.separator)),
        )
    };
    let fields = column()
        .w_full()
        .px(px(24.))
        .pt(px(18.))
        .pb(px(4.))
        .when_some(view.accessibility.as_ref(), |d, a| {
            d.child(layout.group(
                text(a.label.clone(), 13.).read("accessibility-label"),
                accessibility(a, send, theme),
            ))
            .child(line())
        })
        .child(layout.group(
            text(view.open_grid_label.clone(), 13.).read("open-grid-label"),
            column().child(keycaps(&view.open_grid)),
        ))
        .child(line())
        .child(layout.grid(view, send))
        .child(line())
        .child(layout.group(
            text(view.startup_label.clone(), 13.).read("startup-label"),
            login(&view.login, send, theme),
        ))
        .child(line())
        .child(layout.group(
            text(view.language_label.clone(), 13.),
            column().child(language_list(
                &view.language_label,
                &view.languages,
                send.clone(),
            )),
        ));
    let fields = if let Some(notice) = notice {
        div().w_full().child(notice).child(fields)
    } else {
        fields
    };
    let footer = div()
        .flex()
        .justify_end()
        .flex_shrink_0()
        .px(px(24.))
        .pt(px(10.))
        .pb(px(16.))
        .child(push_button(
            "reset",
            &view.reset,
            press(send, UiEvent::ResetGrid),
        ));
    div()
        .flex()
        .flex_col()
        .min_h(px(0.))
        .flex_1()
        .child(ScrollArea::show(scroll, fields.into_any_element()))
        .child(footer)
}
