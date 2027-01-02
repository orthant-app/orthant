// Adapted from GPUI 0.3.0 examples/input.rs (Apache-2.0).
use super::*;
use crate::ui::text::font;
use gpui::{
    Bounds, DispatchPhase, ElementInputHandler, FontWeight, MouseMoveEvent, ShapedLine, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, canvas, fill, point, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[cfg(target_os = "macos")]
pub(super) fn discard_mark(cx: &mut gpui::AsyncWindowContext) {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // A click already does this in GPUI. Page changes and edits from
    // assistive technology need the same ordering outside an app borrow.
    let view = cx.update(|w, _| {
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: GPUI owns this NSView and we are on the main thread.
        unsafe { Retained::<AnyObject>::retain(handle.ns_view.as_ptr().cast()) }
    });
    if let Ok(Some(view)) = view {
        // SAFETY: the retained GPUIView implements NSTextInputClient.
        unsafe {
            let context: *mut AnyObject = msg_send![&*view, inputContext];
            if !context.is_null() {
                let _: () = msg_send![context, discardMarkedText];
            }
        }
    }
}

// A two-point cursor and one point of space after it.
const CARET_MARGIN: f32 = 3.;

fn caret_offset(platform: PlatformKind, scale: f32) -> Pixels {
    match platform {
        PlatformKind::Mac => px(2. / scale),
        PlatformKind::Windows => px(0.),
    }
}

pub(super) struct Layout {
    pub line: ShapedLine,
    pub bounds: Bounds<Pixels>,
    scroll: Pixels,
}

impl Layout {
    pub fn x(&self, index: usize) -> Pixels {
        self.bounds.left() - self.scroll + self.line.x_for_index(index)
    }

    fn caret_x(&self, index: usize, platform: PlatformKind, scale: f32) -> Pixels {
        (self.x(index) - caret_offset(platform, scale)).max(self.x(0))
    }

    fn rect(&self, range: Range<usize>) -> Bounds<Pixels> {
        Bounds::from_corners(
            point(self.x(range.start), self.bounds.top()),
            point(self.x(range.end), self.bounds.bottom()),
        )
    }

    // Advance through the glyphs once, even for a long name split across runs.
    pub fn positions<'a>(
        &'a self,
        offsets: impl Iterator<Item = usize> + 'a,
    ) -> impl Iterator<Item = Pixels> + 'a {
        let mut glyphs = self
            .line
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .peekable();
        offsets.map(move |index| {
            while glyphs.peek().is_some_and(|glyph| glyph.index < index) {
                glyphs.next();
            }
            self.bounds.left() - self.scroll
                + glyphs
                    .peek()
                    .map_or(self.line.width, |glyph| glyph.position.x)
        })
    }

    fn nearest(&self, x: Pixels) -> usize {
        let indices = self
            .line
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([self.line.len()]);
        let positions = self.positions(indices.clone());
        let mut previous = (0, self.x(0));
        for (index, next) in indices.zip(positions) {
            if x < (previous.1 + next) / 2. {
                return previous.0;
            }
            previous = (index, next);
        }
        previous.0
    }
}

impl TextField {
    pub(super) fn index_at(
        &self,
        x: Pixels,
        word: bool,
        window: &Window,
        cx: &App,
    ) -> Option<usize> {
        let layout = self.layout.borrow();
        let layout = layout.as_ref()?;
        // A final IME replacement can change the line before its next paint.
        let updated;
        let layout = if layout.line.text.as_ref() != self.text() {
            updated = self.layout(layout.bounds, window, Theme::get(cx));
            &updated
        } else {
            layout
        };
        if word {
            // Select the character under the pointer, even in its right half.
            Some(
                layout
                    .line
                    .index_for_x(x - layout.x(0))
                    .unwrap_or(self.text().len()),
            )
        } else {
            Some(layout.nearest(x))
        }
    }

    fn layout(&self, bounds: Bounds<Pixels>, window: &Window, theme: &Theme) -> Layout {
        let run = TextRun {
            len: self.text().len(),
            font: font(theme.platform, theme.lang, FontWeight::NORMAL),
            color: color(theme.tokens.label_primary),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(mark) = self.model.composing() {
            [
                TextRun {
                    len: mark.start,
                    ..run.clone()
                },
                TextRun {
                    len: mark.len(),
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: run.len - mark.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|r| r.len != 0)
            .collect()
        } else {
            vec![run]
        };
        let line = window.text_system().shape_line(
            self.text().into(),
            px(12.5 * theme.text_scale),
            &runs,
            None,
        );
        let width = bounds.size.width - px(CARET_MARGIN);
        let caret = line.x_for_index(self.model.caret());
        let old = self.layout.borrow().as_ref().map_or(px(0.), |l| l.scroll);
        let scroll = old
            .min(caret - caret_offset(theme.platform, window.scale_factor()))
            .min(line.width - width)
            .max(caret - width)
            .max(px(0.));
        Layout {
            line,
            bounds,
            scroll,
        }
    }

    pub(super) fn line(&self, cx: &Context<Self>) -> impl IntoElement {
        let field = cx.entity();
        let input = field.clone();
        canvas(
            move |bounds, window, cx| {
                let field = field.read(cx);
                let layout = field.layout(bounds, window, Theme::get(cx));
                field.layout.replace(Some(layout));
            },
            move |bounds, (), window, cx| {
                let field = input.read(cx);
                let focus = field.focus.clone();
                let composing = field.model.composing().is_some();
                let accent = color(Theme::get(cx).tokens.accent);
                let shared = field.layout.clone();
                let layout = shared.borrow();
                let layout = layout.as_ref().unwrap();
                window.handle_input(&focus, ElementInputHandler::new(bounds, input.clone()), cx);
                let selection = field.model.selection();
                let platform = Theme::get(cx).platform;
                // On Windows the emoji panel opens at the place last given to
                // the input method, so give it with nothing composed too.
                let give_place =
                    composing || platform == PlatformKind::Windows && field.has_keyboard(window);
                let mut caret = field.caret_on.then(|| {
                    let x = layout.caret_x(field.model.caret(), platform, window.scale_factor());
                    let extra = if platform == PlatformKind::Mac {
                        px(1.)
                    } else {
                        px(0.)
                    };
                    let rect = Bounds::new(
                        point(x, bounds.top() - extra),
                        size(px(2.), bounds.size.height + extra * 2.),
                    );
                    fill(rect, accent).corner_radii(extra * 2.)
                });
                let overflow = layout.line.width + px(CARET_MARGIN) > bounds.size.width;
                let clip = overflow.then_some(gpui::ContentMask { bounds });
                window.with_content_mask(clip, |window| {
                    if !selection.is_empty() {
                        window.paint_quad(fill(layout.rect(selection), accent.opacity(0.4)));
                    }
                    if platform == PlatformKind::Windows
                        && let Some(caret) = caret.take()
                    {
                        window.paint_quad(caret);
                    }
                    layout
                        .line
                        .paint(
                            point(layout.x(0), bounds.top()),
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .unwrap();
                    if let Some(caret) = caret {
                        window.paint_quad(caret);
                    }
                });
                if give_place {
                    window.invalidate_character_coordinates();
                }
                // Keep tracking when a drag leaves the field.
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.dragging()
                        && input.read(cx).dragging
                    {
                        input.update(cx, |field, cx| field.drag(event.position.x, window, cx));
                    }
                });
            },
        )
        .size_full()
    }
}

// Marked selection offsets refer to the incoming string, not the old field.
fn marked_byte(text: &str, units: usize) -> usize {
    let mut offset = 0;
    for (byte, ch) in text.char_indices() {
        offset += ch.len_utf16();
        if offset > units {
            return byte;
        }
    }
    text.len()
}

impl EntityInputHandler for TextField {
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.pending.is_none() && self.menu.is_none()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.model.from_utf16(range);
        *actual = Some(self.model.to_utf16(range.clone()));
        Some(self.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.model.to_utf16(self.model.selection()),
            reversed: self.anchor() > self.model.caret(),
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.after_composition(window, cx, move |f, w, cx| {
            f.edit(w, cx, |m| {
                let range = m.from_utf16(range);
                m.select(range.start, range.end);
            })
        });
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.model.composing().map(|r| self.model.to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(window, cx, FieldModel::end_composition);
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            self.after_composition(window, cx, move |f, w, cx| {
                f.edit(w, cx, |m| m.insert(Some(m.selection()), &text))
            });
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(window, cx, |m| {
            m.insert(range.map(|r| m.from_utf16(r)), text)
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = selected.map(|r| marked_byte(text, r.start)..marked_byte(text, r.end));
        self.edit(window, cx, |m| {
            m.compose(range.map(|r| m.from_utf16(r)), text, selected)
        });
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let layout = layout
            .as_ref()
            .filter(|l| l.line.text.as_ref() == self.text())?;
        let mut range = self.model.from_utf16(range);
        // GPUI anchors candidates at the start of the marked line. This
        // single-line editor anchors them at the insertion point.
        if range.is_empty()
            && self
                .model
                .composing()
                .is_some_and(|m| m.start == range.start)
        {
            range = self.model.caret()..self.model.caret();
        }
        let mut rect = layout.rect(range.clone());
        if range.is_empty() && range.start == self.model.caret() {
            rect.origin.x =
                layout.caret_x(range.start, Theme::get(cx).platform, window.scale_factor());
        }
        Some(rect)
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.borrow();
        let layout = layout
            .as_ref()
            .filter(|l| l.line.text.as_ref() == self.text() && l.bounds.contains(&point))?;
        let at = layout.nearest(point.x);
        Some(self.model.to_utf16(at..at).start)
    }
}
