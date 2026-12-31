//! Inspect a fresh frame, including content above and below a scroll viewport.
use super::testing::TestWindow;
use gpui::{App, Bounds, Global, Pixels, ScrollHandle, SharedString, TextLayout, Window, px};
use orthant_core::languages::Lang;

#[derive(Default)]
struct Frame {
    items: Vec<Item>,
    panes: Vec<usize>,
}
impl Global for Frame {}

struct Item {
    name: SharedString,
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    pane: Option<Bounds<Pixels>>,
    control: bool,
    cut: bool,
}

pub(super) fn control(name: SharedString, bounds: Bounds<Pixels>, window: &Window, cx: &mut App) {
    if cx.has_global::<Frame>() {
        cx.global_mut::<Frame>().items.push(Item {
            name,
            bounds,
            clip: window.content_mask().bounds,
            pane: None,
            control: true,
            cut: false,
        });
    }
}

pub(super) fn text(
    name: &SharedString,
    layout: &TextLayout,
    centered: bool,
    window: &Window,
    cx: &mut App,
) {
    if !cx.has_global::<Frame>() || name.is_empty() {
        return;
    }
    let mut bounds = layout.bounds();
    let mut width = px(0.);
    let mut height = px(0.);
    for line in layout.line_layouts() {
        width = width.max(line.width());
        height += line.size(layout.line_height()).height;
    }
    // Text may insert a presentation selector to keep key symbols monochrome.
    let cut = layout.text().replace('\u{fe0e}', "") != name.replace('\u{fe0e}', "")
        || height > bounds.size.height + px(0.5)
        || width > bounds.size.width + px(0.5);
    if centered {
        bounds.origin.x += (bounds.size.width - width) / 2.;
    }
    bounds.size.width = width;
    bounds.size.height = height;
    cx.global_mut::<Frame>().items.push(Item {
        name: name.clone(),
        bounds,
        clip: window.content_mask().bounds,
        pane: None,
        control: false,
        cut,
    });
}

pub(super) fn begin_scroll(cx: &mut App) {
    if cx.has_global::<Frame>() {
        let frame = cx.global_mut::<Frame>();
        frame.panes.push(frame.items.len());
    }
}

pub(super) fn end_scroll(scroll: &ScrollHandle, cx: &mut App) {
    if !cx.has_global::<Frame>() {
        return;
    }
    let frame = cx.global_mut::<Frame>();
    let start = frame.panes.pop().unwrap();
    let viewport = scroll.bounds();
    for item in &mut frame.items[start..] {
        // Only the viewport edges move relative to the contents. An inner
        // clipping container stays put even when scrolled all the way.
        let mut top = item.clip.top();
        let mut bottom = item.clip.bottom();
        if top == viewport.top() {
            top += scroll.offset().y;
        }
        if bottom == viewport.bottom() {
            bottom += scroll.offset().y + scroll.max_offset().y;
        }
        if item.control && item.bounds.size.height > viewport.size.height {
            item.cut = true;
        }
        item.clip.origin.y = top;
        item.clip.size.height = bottom - top;
        item.pane.get_or_insert(viewport);
    }
}

pub(crate) fn problems(window: &mut TestWindow) -> Vec<String> {
    window.update(|w, cx| {
        cx.set_global(Frame::default());
        w.refresh();
    });
    let frame = window.update(|_, cx| cx.remove_global::<Frame>());
    let mut issues = Vec::new();
    for (i, item) in frame.items.iter().enumerate() {
        let b = item.bounds;
        let clip = item.clip.dilate(px(0.5));
        let sideways = b.left() < clip.left() || b.right() > clip.right();
        let cut = item.cut || b.top() < clip.top() || b.bottom() > clip.bottom() || b.is_empty();
        let kind = if item.control && (sideways || cut) {
            "unreachable"
        } else if sideways {
            "sideways"
        } else if cut {
            "cut off"
        } else {
            ""
        };
        if !kind.is_empty() {
            issues.push(format!(
                "{kind} {:?} at {b:?} within {:?}",
                item.name, item.clip
            ));
        }
        if item.control {
            continue;
        }
        for other in &frame.items[..i] {
            if other.control {
                continue;
            }
            // Within a pane compare even off-screen lines. Across panes,
            // only text actually visible through both viewports can collide.
            let mut overlap = b.intersect(&other.bounds);
            if item.pane != other.pane {
                for viewport in [item.pane, other.pane].into_iter().flatten() {
                    overlap = overlap.intersect(&viewport);
                }
            }
            if overlap.size.width > px(0.5) && overlap.size.height > px(0.5) {
                issues.push(format!(
                    "overlap {:?} and {:?} at {:?} and {b:?}",
                    other.name, item.name, other.bounds
                ));
            }
        }
    }
    issues
}

pub(crate) fn every_case(check: impl Fn(Lang, f32, (f32, f32))) {
    for lang in Lang::ALL {
        for scale in [1., 1.5, 2.25] {
            for height in [588., 300.] {
                check(lang, scale, (560., height));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ScrollArea, control, text::text};
    use gpui::{Context, Entity, IntoElement, Render, Role, Window, div, prelude::*, px};
    use std::{cell::RefCell, rc::Rc};

    struct Page(bool, Entity<ScrollArea>);
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let place = |x, y| div().absolute().left(px(x)).top(px(y));
            let button = control("save", Role::Button, "Save", Rc::new(|_, _| {}))
                .child(div().w(px(50.)).h(px(30.)));
            if self.0 {
                div()
                    .size_full()
                    .child(
                        place(10., 0.)
                            .w(px(32.))
                            .child(text("Truncated", 13.).one_line()),
                    )
                    .child(place(10., 36.).child(text("Under", 13.)))
                    .child(place(24., 44.).child(text("Over", 13.)))
                    .child(place(190., 80.).w(px(90.)).child(text("Outside", 13.)))
                    .child(place(10., 220.).child(button))
                    .into_any_element()
            } else {
                ScrollArea::show(
                    &self.1,
                    div()
                        .w_full()
                        .h(px(300.))
                        .child(
                            place(10., 0.)
                                .w(px(70.))
                                .child(text("Wrap this over several lines", 13.)),
                        )
                        .child(place(10., 156.).child(text("Partly visible", 13.)))
                        .child(place(10., 220.).child(button))
                        .into_any_element(),
                )
            }
        }
    }

    #[test]
    fn fit_finds_what_it_should() {
        let open = |broken| {
            TestWindow::open((200., 160.), move |_, cx| {
                Page(broken, cx.new(|cx| ScrollArea::new("body", cx)))
            })
        };
        let bad = problems(&mut open(true));
        for (kind, label) in [
            ("cut off", "Truncated"),
            ("overlap", "Under"),
            ("overlap", "Over"),
            ("sideways", "Outside"),
            ("unreachable", "Save"),
        ] {
            assert!(
                bad.iter().any(|s| s.contains(kind) && s.contains(label)),
                "missing {kind} {label} in {bad:?}"
            );
        }
        assert_eq!(bad.len(), 4, "{bad:?}");
        let good = problems(&mut open(false));
        assert!(good.is_empty(), "{good:?}");
    }

    #[test]
    fn a_fixed_label_can_cover_scrolling_text() {
        struct Mixed(Entity<ScrollArea>);
        impl Render for Mixed {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(ScrollArea::show(
                        &self.0,
                        div()
                            .h(px(250.))
                            .child(text("Moving", 13.))
                            .into_any_element(),
                    ))
                    .child(div().absolute().top(px(5.)).child(text("Fixed", 13.)))
            }
        }
        let mut w = TestWindow::open((200., 100.), |_, cx| {
            Mixed(cx.new(|cx| ScrollArea::new("mixed", cx)))
        });
        let issues = problems(&mut w);
        assert!(
            issues
                .iter()
                .any(|s| s.contains("overlap") && s.contains("Moving") && s.contains("Fixed")),
            "{issues:?}"
        );
    }

    #[test]
    fn checks_every_language_scale_and_window() {
        let cases = RefCell::new(Vec::new());
        every_case(|lang, scale, size| cases.borrow_mut().push((lang, scale, size)));
        let cases = cases.into_inner();
        assert_eq!(cases.len(), 24);
        for lang in Lang::ALL {
            for scale in [1., 1.5, 2.25] {
                for height in [588., 300.] {
                    assert!(cases.contains(&(lang, scale, (560., height))));
                }
            }
        }
    }
}
