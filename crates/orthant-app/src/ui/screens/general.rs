use super::press;
use crate::ui::{
    ScrollArea, Send, checkbox, grid_preview, keycaps, language_list, link, push_button, stepper,
    text::{Text, measured_width, text},
    theme::{Theme, color},
};
use gpui::{App, Div, Entity, IntoElement, Pixels, Window, div, prelude::*, px};
use orthant_core::screens::{AccessibilityView, GeneralView, LoginView, UiEvent};

const PANE_INSET: f32 = 24.;
const LABEL_COLUMN: f32 = 132.;
const LABEL_GAP: f32 = 14.;
const PREVIEW_WIDTH: f32 = 196.;
const PREVIEW_GAP: f32 = 8.;
const FOOTER_TOP: f32 = 10.;
const FOOTER_BOTTOM: f32 = 16.;

pub(super) fn footer_height(window: &Window, scale: f32) -> Pixels {
    window.pixel_snap(px(FOOTER_TOP))
        + window.pixel_snap(px(FOOTER_BOTTOM))
        + crate::ui::buttons::push_button_height(window, scale)
}

fn column() -> Div {
    div().flex().flex_col().items_start()
}

struct Layout {
    labels_above: bool,
    preview_below: bool,
}

impl Layout {
    fn new(view: &GeneralView, window: &Window, cx: &App) -> Self {
        let theme = Theme::get(cx);
        let snap = |points| window.pixel_snap(px(points));
        let width = |s: &str, size| {
            measured_width(
                text(s.to_owned(), size)
                    .metrics(None, window, cx)
                    .last_width,
                window,
            )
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
            .fold(px(0.), Pixels::max);
        // Keep room for the stepper's caption, value, arrows and unit.
        let step = crate::ui::stepper::width(theme.text_scale, window)
            + view.gap_size.unit.as_deref().map_or(px(0.), |s| {
                snap(crate::ui::stepper::UNIT_GAP) + width(s, 12.)
            });
        let controls = step.max(snap(16.) + snap(8.) + width(&view.gaps.label, 13.));
        let available = window.viewport_size().width - 2. * snap(PANE_INSET);
        let column = snap(LABEL_COLUMN);
        let labels_above = longest > column - snap(LABEL_GAP) || controls > available - column;
        let preview_below =
            labels_above || controls > available - column - snap(PREVIEW_WIDTH) - snap(PREVIEW_GAP);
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
                        .w(px(LABEL_COLUMN))
                        .pt(px(2.))
                        .pr(px(LABEL_GAP))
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
                .gap(px(PREVIEW_GAP))
                .child(controls.w_full())
                .child(
                    div()
                        .when(!self.labels_above, |d| d.pl(px(LABEL_COLUMN)))
                        .child(preview),
                )
        } else {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(PREVIEW_GAP))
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
    let layout = Layout::new(view, window, cx);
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
        .px(px(PANE_INSET))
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
        .px(px(PANE_INSET))
        .pt(px(FOOTER_TOP))
        .pb(px(FOOTER_BOTTOM))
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
