//! Inspect a fresh frame, including content above and below a scroll viewport.
use super::testing::TestWindow;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, ScrollHandle, SharedString, TextLayout, Window, px,
};
use orthant_core::languages::Lang;

#[derive(Default)]
struct Frame {
    items: Vec<Item>,
    panes: Vec<usize>,
}
impl Global for Frame {}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Control,
    Fixed,
    Overlay,
}

struct Item {
    name: SharedString,
    bounds: Bounds<Pixels>,
    lines: Vec<Bounds<Pixels>>,
    clip: Bounds<Pixels>,
    pane: Option<Bounds<Pixels>>,
    kind: Kind,
    first_child: usize,
    cut: bool,
    overlay: bool,
}

/// Wrap the finished keycap or chip, including its fixed dimensions.
pub(crate) fn fixed_box(name: impl Into<SharedString>, child: impl IntoElement) -> AnyElement {
    Measured {
        name: name.into(),
        child: child.into_any_element(),
        kind: Kind::Fixed,
        layout: None,
    }
    .into_any_element()
}

pub(super) fn overlay(child: impl IntoElement) -> AnyElement {
    Measured {
        name: "menu".into(),
        child: child.into_any_element(),
        kind: Kind::Overlay,
        layout: None,
    }
    .into_any_element()
}

pub(super) fn control(name: SharedString, child: impl IntoElement) -> AnyElement {
    Measured {
        name,
        child: child.into_any_element(),
        kind: Kind::Control,
        layout: None,
    }
    .into_any_element()
}

pub(super) fn text(
    name: SharedString,
    layout: TextLayout,
    centered: bool,
    child: impl IntoElement,
) -> AnyElement {
    Measured {
        name,
        child: child.into_any_element(),
        kind: Kind::Text,
        layout: Some((layout, centered)),
    }
    .into_any_element()
}

// Reuse the child's layout node. Its descendants are collected consecutively
// during prepaint, even when another control has the same name or position.
struct Measured {
    name: SharedString,
    child: AnyElement,
    kind: Kind,
    layout: Option<(TextLayout, bool)>,
}

impl Element for Measured {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(w, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        allocated: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        let start = cx.try_global::<Frame>().map(|f| f.items.len());
        self.child.prepaint(w, cx);
        let Some(first_child) = start else { return };
        let (bounds, cut, lines) = if let Some((layout, centered)) = &self.layout {
            if self.name.is_empty() {
                return;
            }
            text_bounds(&self.name, layout, *centered, allocated)
        } else {
            (allocated, false, Vec::new())
        };
        let items = &mut cx.global_mut::<Frame>().items;
        let overlay = self.kind == Kind::Overlay;
        if overlay {
            for item in &mut items[first_child..] {
                item.overlay = true;
            }
        }
        items.push(Item {
            overlay,
            name: self.name.clone(),
            bounds,
            lines,
            clip: w.content_mask().bounds,
            pane: None,
            kind: self.kind,
            first_child,
            cut,
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(w, cx);
    }
}

fn text_bounds(
    name: &SharedString,
    layout: &TextLayout,
    centered: bool,
    allocated: Bounds<Pixels>,
) -> (Bounds<Pixels>, bool, Vec<Bounds<Pixels>>) {
    let mut bounds = layout.bounds();
    let mut width = px(0.);
    let mut height = px(0.);
    let mut lines = Vec::new();
    let line_height = layout.line_height();
    for line in layout.line_layouts() {
        width = width.max(line.width());
        for span in super::text::visual_widths(&line) {
            let mut origin = bounds.origin;
            origin.y += height;
            if centered {
                origin.x += (bounds.size.width - span) / 2.;
            }
            lines.push(Bounds::new(origin, gpui::size(span, line_height)));
            height += line_height;
        }
    }
    // Text may insert a presentation selector to keep key symbols monochrome.
    let cut = layout.text().replace('\u{fe0e}', "") != name.replace('\u{fe0e}', "")
        || height > bounds.size.height.min(allocated.size.height) + px(0.5)
        || width > bounds.size.width.min(allocated.size.width) + px(0.5);
    if centered {
        bounds.origin.x += (bounds.size.width - width) / 2.;
    }
    bounds.size.width = width;
    bounds.size.height = height;
    (bounds, cut, lines)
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
        if item.kind == Kind::Control && item.bounds.size.height > viewport.size.height {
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
    if !frame.items.iter().any(|item| item.kind == Kind::Text) {
        issues.push("no text collected".into());
    }
    if !frame.items.iter().any(|item| item.kind == Kind::Control) {
        issues.push("no control collected".into());
    }
    for (i, item) in frame.items.iter().enumerate() {
        let b = item.bounds;
        let clip = item.clip.dilate(px(0.5));
        let sideways = b.left() < clip.left() || b.right() > clip.right();
        let cut = item.cut || b.top() < clip.top() || b.bottom() > clip.bottom() || b.is_empty();
        let kind = if item.kind == Kind::Control && (sideways || cut) {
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
        for (j, other) in frame.items[..i].iter().enumerate() {
            if item.overlay != other.overlay {
                continue;
            }
            if j >= item.first_child && !(item.kind == Kind::Control && other.kind == Kind::Control)
            {
                // Scrolled text may extend beyond the menu. Its clip and
                // scroll range are checked above. The viewport must fit.
                let inner = if item.kind == Kind::Overlay {
                    other.pane.unwrap_or(other.bounds)
                } else {
                    other.bounds
                };
                let outer = b.dilate(px(0.5));
                if inner.left() < outer.left()
                    || inner.right() > outer.right()
                    || inner.top() < outer.top()
                    || inner.bottom() > outer.bottom()
                {
                    let kind = if inner.size.height > outer.size.height && other.kind == Kind::Text
                    {
                        "cut off "
                    } else {
                        ""
                    };
                    issues.push(format!(
                        "{kind}{:?} at {inner:?} outside {:?} at {b:?}",
                        other.name, item.name
                    ));
                }
                continue;
            }
            // Within a pane compare even off-screen lines. Across panes,
            // only items actually visible through both viewports can collide.
            if occupied(item).iter().any(|a| {
                occupied(other).iter().any(|b| {
                    let mut overlap = a.intersect(b);
                    if item.pane != other.pane {
                        for viewport in [item.pane, other.pane].into_iter().flatten() {
                            overlap = overlap.intersect(&viewport);
                        }
                    }
                    overlap.size.width > px(0.5) && overlap.size.height > px(0.5)
                })
            }) {
                issues.push(format!(
                    "overlap {:?} and {:?} at {:?} and {b:?}",
                    other.name, item.name, other.bounds
                ));
            }
        }
    }
    issues
}

fn occupied(item: &Item) -> &[Bounds<Pixels>] {
    if item.lines.is_empty() {
        std::slice::from_ref(&item.bounds)
    } else {
        &item.lines
    }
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
    use crate::ui::{Control, ScrollArea, control, text::text};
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
    fn an_overlay_only_covers_the_page() {
        let issues = inspect(|| {
            let place = |x, y| div().absolute().left(px(x)).top(px(y));
            div()
                .child(place(0., 0.).child(button("Page").child(text("Behind", 12.))))
                .child(overlay(
                    place(0., 0.)
                        .w(px(110.))
                        .h(px(80.))
                        .child(place(0., 0.).child(text("First", 12.)))
                        .child(place(0., 2.).child(text("Second", 12.)))
                        .child(
                            place(10., 25.)
                                .w(px(25.))
                                .child(text("Truncated", 12.).one_line()),
                        )
                        .child(place(84., 50.).w(px(90.)).child(text("Outside list", 12.)))
                        .child(
                            place(221., 60.)
                                .w(px(100.))
                                .child(text("Outside window", 12.)),
                        ),
                ))
        });
        assert!(
            !issues
                .iter()
                .any(|s| s.contains("Page") || s.contains("Behind")),
            "{issues:?}"
        );
        for (kind, word) in [
            ("overlap", "First"),
            ("overlap", "Second"),
            ("cut off", "Truncated"),
            ("outside", "Outside list"),
            ("sideways", "Outside window"),
        ] {
            assert!(
                issues.iter().any(|s| s.contains(kind) && s.contains(word)),
                "{issues:?}"
            );
        }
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

    fn inspect(draw: fn() -> gpui::Div) -> Vec<String> {
        struct Sample(fn() -> gpui::Div);
        impl Render for Sample {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                (self.0)().size_full()
            }
        }
        problems(&mut TestWindow::open((240., 140.), move |_, _| {
            Sample(draw)
        }))
    }

    fn button(id: &'static str) -> Control {
        control(id, Role::Button, id, Rc::new(|_, _| {}))
    }

    fn page() -> gpui::Div {
        div().child(
            div()
                .absolute()
                .top(px(100.))
                .child(button("OK").child(div().w(px(60.)).h(px(30.)).child(text("OK", 13.)))),
        )
    }

    #[test]
    fn an_empty_frame_is_not_clean() {
        for issues in [
            inspect(div),
            inspect(|| div().child(button("Unmeasured").child(gpui::text!("Raw")))),
        ] {
            assert!(issues.iter().any(|s| s.contains("no text")), "{issues:?}");
        }
    }

    #[test]
    fn a_missing_control_is_reported() {
        let issues = inspect(|| div().child(text("Heading", 13.)));
        assert!(
            issues.iter().any(|s| s.contains("no control")),
            "{issues:?}"
        );
    }

    fn expect_issue(issues: Vec<String>, words: &[&str]) {
        assert!(
            issues
                .iter()
                .any(|s| words.iter().all(|word| s.contains(word))),
            "{issues:?}"
        );
    }

    #[test]
    fn a_label_must_fit_its_own_control() {
        let issues = inspect(|| {
            div().child(
                div().absolute().child(
                    button("Confirm").child(
                        div()
                            .w(px(20.))
                            .h(px(10.))
                            .child(div().w(px(150.)).child(text("Save changes", 20.))),
                    ),
                ),
            )
        });
        expect_issue(issues, &["outside", "Save changes", "Confirm"]);
    }

    #[test]
    fn controls_cannot_cover_each_other() {
        let issues = inspect(|| {
            page()
                .child(
                    div()
                        .absolute()
                        .child(button("One").child(div().size(px(40.)))),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(30.))
                        .child(button("Two").child(div().size(px(40.)))),
                )
        });
        expect_issue(issues, &["overlap", "One", "Two"]);
    }

    #[test]
    fn unrelated_text_cannot_cover_a_control() {
        let issues = inspect(|| {
            div()
                .child(div().absolute().child(text("Heading", 13.)))
                .child(
                    div()
                        .absolute()
                        .child(button("Save").child(div().size(px(40.)))),
                )
        });
        expect_issue(issues, &["overlap", "Heading", "Save"]);
    }

    #[test]
    fn a_wrapped_label_needs_room_even_without_a_clip() {
        let issues = inspect(|| {
            page().child(fixed_box(
                "One line",
                div()
                    .w(px(70.))
                    .h(px(19.))
                    .child(text("Two lines of text", 13.)),
            ))
        });
        expect_issue(issues, &["cut off", "Two lines of text"]);
    }

    #[test]
    fn a_label_checks_its_allocated_height() {
        let issues = inspect(|| {
            page().child(
                div()
                    .flex()
                    .w(px(70.))
                    .h(px(19.))
                    .child(text("Two lines\nof text", 13.)),
            )
        });
        expect_issue(issues, &["cut off", "Two lines"]);
    }

    #[test]
    fn a_keycap_can_register_its_box() {
        let issues = inspect(|| {
            page().child(fixed_box(
                "Keycap",
                div()
                    .w(px(21.))
                    .h(px(21.))
                    .child(div().w(px(100.)).child(text("Wide key", 13.))),
            ))
        });
        expect_issue(issues, &["outside", "Wide key", "Keycap"]);
        let clean = inspect(|| {
            page().child(fixed_box(
                "Keycap",
                div().w(px(21.)).h(px(21.)).child(text("X", 13.)),
            ))
        });
        assert!(clean.is_empty(), "{clean:?}");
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
