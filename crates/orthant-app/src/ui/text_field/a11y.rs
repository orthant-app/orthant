use super::*;
use gpui::{
    Div, Role, Stateful,
    accesskit::{
        Action, ActionData, Node, NodeId, Rect, TextDirection, TextPosition, TextSelection,
    },
};
use unicode_segmentation::UnicodeSegmentation;

const RUN: usize = u8::MAX as usize;

// AccessKit uses bytes for both character lengths and word indices.
// Only a grapheme longer than 255 bytes needs more than one entry.
fn boundaries(text: &str) -> Vec<usize> {
    let mut offsets = Vec::new();
    for (start, g) in text.grapheme_indices(true) {
        offsets.push(start);
        let mut rest = g;
        while rest.len() > RUN {
            let n = rest.floor_char_boundary(RUN);
            rest = &rest[n..];
            offsets.push(start + g.len() - rest.len());
        }
    }
    offsets.push(text.len());
    offsets
}

struct TextTree {
    text: String,
    offsets: Vec<usize>,
    anchor: usize,
    caret: usize,
    layout: Rc<RefCell<Option<element::Layout>>>,
}

impl TextTree {
    fn runs(
        &self,
        parent: &mut Node,
        id: impl Fn(usize) -> NodeId,
        scale: f32,
    ) -> Vec<(NodeId, Node)> {
        let count = self.offsets.len() - 1;
        let run_count = count.div_ceil(RUN).max(1);
        let position = |offset| {
            let index = self.offsets.binary_search(&offset).unwrap();
            let run = (index / RUN).min(run_count - 1);
            TextPosition {
                node: id(run),
                character_index: index - run * RUN,
            }
        };
        parent.set_text_selection(TextSelection {
            anchor: position(self.anchor),
            focus: position(self.caret),
        });
        let layout = self.layout.borrow();
        let layout = layout
            .as_ref()
            .filter(|l| l.line.text.as_ref() == self.text);
        let positions = layout.map(|layout| {
            layout
                .positions(self.offsets.iter().copied())
                .map(|x| f32::from(x) * scale)
                .collect::<Vec<_>>()
        });
        let mut words = self
            .text
            .unicode_word_indices()
            .map(|(at, _)| at)
            .peekable();
        let mut runs = Vec::with_capacity(run_count);
        for i in 0..run_count {
            let first = i * RUN;
            let last = count.min(first + RUN);
            let offsets = &self.offsets[first..=last];
            let mut run = Node::new(Role::TextRun);
            run.set_value(&self.text[self.offsets[first]..self.offsets[last]]);
            run.set_character_lengths(
                offsets
                    .windows(2)
                    .map(|w| (w[1] - w[0]) as u8)
                    .collect::<Vec<_>>(),
            );
            let mut starts = Vec::new();
            while let Some(at) = words.next_if(|at| *at < self.offsets[last]) {
                let index = offsets.partition_point(|&offset| offset <= at) - 1;
                if starts.last() != Some(&(index as u8)) {
                    starts.push(index as u8);
                }
            }
            run.set_word_starts(starts);
            if i > 0 {
                run.set_previous_on_line(id(i - 1));
            }
            if i + 1 < run_count {
                run.set_next_on_line(id(i + 1));
            }
            if let (Some(layout), Some(positions)) = (layout, &positions) {
                let scaled = |p: Pixels| f32::from(p) * scale;
                let xs = &positions[first..=last];
                run.set_bounds(Rect {
                    x0: xs[0] as f64,
                    x1: xs[last - first] as f64,
                    y0: scaled(layout.bounds.top()) as f64,
                    y1: scaled(layout.bounds.bottom()) as f64,
                });
                run.set_text_direction(TextDirection::LeftToRight);
                run.set_character_positions(
                    xs[..last - first]
                        .iter()
                        .map(|x| x - xs[0])
                        .collect::<Vec<_>>(),
                );
                run.set_character_widths(xs.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>());
            }
            runs.push((id(i), run));
        }
        runs
    }
}

impl TextField {
    fn text_tree(&self) -> TextTree {
        TextTree {
            text: self.text().to_owned(),
            offsets: boundaries(self.text()),
            anchor: self.anchor(),
            caret: self.model.caret(),
            layout: self.layout.clone(),
        }
    }

    pub(super) fn accessible(
        &self,
        element: Stateful<Div>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let mut element = element
            .role(Role::TextInput)
            .aria_label(self.name.clone())
            .aria_value(self.text().to_owned());
        let ids = Rc::new(RefCell::new(Vec::new()));
        for action in [
            Action::Focus,
            Action::SetValue,
            Action::SetTextSelection,
            Action::ReplaceSelectedText,
        ] {
            let ids = ids.clone();
            let field = cx.entity();
            element = element.on_a11y_action(action, move |data, window, cx| {
                field.update(cx, |f, cx| {
                    f.reader_action(action, data, &ids.borrow(), window, cx)
                });
            });
        }
        if !window.is_a11y_active() {
            return element;
        }
        let scale = window.scale_factor();
        let tree = self.text_tree();
        element.a11y_synthetic_children(move |builder| {
            let mut ids = ids.borrow_mut();
            let count = (tree.offsets.len() - 1).div_ceil(RUN).max(1);
            ids.extend((0..count).map(|i| builder.synthetic_node_id(i)));
            for (id, node) in tree.runs(builder.parent_node(), |i| ids[i], scale) {
                builder.push_child(id, node);
            }
        })
    }

    fn reader_action(
        &mut self,
        action: Action,
        data: Option<&ActionData>,
        ids: &[NodeId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
        match (action, data) {
            (Action::Focus, _) => self.focus.focus(window, cx),
            (Action::SetValue | Action::ReplaceSelectedText, Some(ActionData::Value(text))) => {
                let text = text.clone();
                self.after_composition(window, cx, move |f, w, cx| {
                    f.edit(w, cx, |m| {
                        let range = if action == Action::SetValue {
                            0..m.text().len()
                        } else {
                            m.selection()
                        };
                        m.insert(Some(range), &text);
                    })
                });
            }
            (Action::SetTextSelection, Some(ActionData::SetTextSelection(selection))) => {
                let index = |position: TextPosition| {
                    let run = ids.iter().position(|id| *id == position.node)?;
                    (position.character_index <= RUN)
                        .then_some(run * RUN + position.character_index)
                };
                if let (Some(anchor), Some(caret)) =
                    (index(selection.anchor), index(selection.focus))
                {
                    self.after_composition(window, cx, move |f, w, cx| {
                        f.edit(w, cx, |m| {
                            let offsets = boundaries(m.text());
                            if let (Some(&anchor), Some(&caret)) =
                                (offsets.get(anchor), offsets.get(caret))
                            {
                                m.select(anchor, caret);
                            }
                        })
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::text_field::tests::{open, update};
    use gpui::accesskit::{TextDirection, TextPosition, TextSelection};

    fn id(i: usize) -> NodeId {
        NodeId(i as u64 + 20)
    }
    fn pos(run: usize, character_index: usize) -> TextPosition {
        TextPosition {
            node: id(run),
            character_index,
        }
    }

    #[test]
    fn a_reader_gets_text_caret_and_selection() {
        let (mut view, _) = open("");
        update(&mut view, |f, _, _| {
            let mut parent = Node::new(Role::TextInput);
            let runs = f.text_tree().runs(&mut parent, id, 1.);
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].1.value(), Some(""));
            assert_eq!(parent.text_selection().unwrap().focus, pos(0, 0));
        });
        let value = format!("Hi {} e\u{301}😀", "w".repeat(252));
        update(&mut view, |f, w, cx| {
            f.replace_text_in_range(None, &value, w, cx);
            f.set_selected_text_range(2..260, w, cx);
            let mut parent = Node::new(Role::TextInput);
            let runs = f.text_tree().runs(&mut parent, id, 1.);
            for (_, run) in &runs {
                assert!(run.character_positions().is_none());
                assert!(run.bounds().is_none());
            }
        });
        let tree = view.tree();
        let field = tree.find("TextInput", "Name");
        assert_eq!(field.value, value);
        assert_eq!(
            field
                .all("TextRun")
                .iter()
                .map(|n| n.value.as_str())
                .collect::<String>(),
            value
        );
        update(&mut view, |f, _, _| {
            let mut parent = Node::new(Role::TextInput);
            let runs = f.text_tree().runs(&mut parent, id, 2.);
            assert_eq!(runs.len(), 2);
            let (a, b) = (&runs[0].1, &runs[1].1);
            assert_eq!(a.next_on_line(), Some(id(1)));
            assert_eq!(b.previous_on_line(), Some(id(0)));
            assert_eq!(a.character_lengths().len(), 255);
            assert_eq!(b.character_lengths(), [1, 3, 4]);
            assert_eq!(a.word_starts(), [0, 3]);
            assert_eq!(b.word_starts(), [1]);
            assert_eq!(
                parent.text_selection(),
                Some(&TextSelection {
                    anchor: pos(0, 2),
                    focus: pos(1, 3)
                })
            );
            assert_eq!(b.text_direction(), Some(TextDirection::LeftToRight));
            assert_eq!(b.character_positions().unwrap().len(), 3);
            assert_eq!(b.character_widths().unwrap().len(), 3);
            assert_eq!(a.bounds().unwrap().x1, b.bounds().unwrap().x0);
            assert_eq!(b.bounds().unwrap().height(), 36.);
        });
    }

    #[test]
    fn reader_edits_wait_for_the_last_ime_replacement() {
        for action in [
            Action::SetValue,
            Action::SetTextSelection,
            Action::ReplaceSelectedText,
        ] {
            let (mut view, _) = open("a");
            update(&mut view, |f, w, cx| {
                cx.set_global(Theme {
                    platform: PlatformKind::Windows,
                    ..Theme::default()
                });
                f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                let data = if action == Action::SetTextSelection {
                    ActionData::SetTextSelection(TextSelection {
                        anchor: pos(0, 0),
                        focus: pos(0, 1),
                    })
                } else {
                    ActionData::Value("Q".into())
                };
                f.reader_action(action, Some(&data), &[id(0)], w, cx);
                assert!(!f.accepts_text_input(w, cx));
                assert_eq!(f.marked_text_range(w, cx), Some(1..3));
                f.replace_text_in_range(None, "你", w, cx);
            });
            view.wait(std::time::Duration::from_millis(40));
            update(&mut view, |f, _, _| {
                let expected = match action {
                    Action::SetValue => "Q",
                    Action::SetTextSelection => {
                        assert_eq!(f.model.selection(), 0..1);
                        "a你"
                    }
                    _ => "a你Q",
                };
                assert_eq!(f.text(), expected);
            });
        }
    }

    #[test]
    fn a_reader_can_change_them() {
        let (mut view, _) = open("abc");
        let tree = view.tree();
        let actions = &tree.find("TextInput", "Name").actions;
        for action in [
            "Focus",
            "SetValue",
            "SetTextSelection",
            "ReplaceSelectedText",
        ] {
            assert!(actions.iter().any(|a| a == action), "{action} missing");
        }
        update(&mut view, |f, w, cx| {
            w.blur(cx);
            f.reader_action(Action::Focus, None, &[], w, cx);
            assert!(f.focus.is_focused(w));
            let ids = [id(0), id(1)];
            let value = format!("{}😀e\u{301}!", "x".repeat(255));
            f.reader_action(
                Action::SetValue,
                Some(&ActionData::Value(value.clone().into())),
                &ids,
                w,
                cx,
            );
            assert_eq!(f.text(), value);
            f.reader_action(
                Action::SetTextSelection,
                Some(&ActionData::SetTextSelection(TextSelection {
                    anchor: pos(1, 2),
                    focus: pos(0, 254),
                })),
                &ids,
                w,
                cx,
            );
            let selection = f.selected_text_range(false, w, cx).unwrap();
            assert_eq!(selection.range, 254..259);
            assert!(selection.reversed);
            f.reader_action(
                Action::ReplaceSelectedText,
                Some(&ActionData::Value("A\r\nB".into())),
                &ids,
                w,
                cx,
            );
            assert_eq!(f.text(), format!("{}A B!", "x".repeat(254)));
        });
    }

    #[test]
    fn reader_edits_dismiss_the_menu_first() {
        for (action, data, text, selection) in [
            (Action::SetValue, ActionData::Value("x".into()), "x", 1..1),
            (
                Action::ReplaceSelectedText,
                ActionData::Value("y".into()),
                "y",
                1..1,
            ),
            (
                Action::SetTextSelection,
                ActionData::SetTextSelection(TextSelection {
                    anchor: pos(0, 1),
                    focus: pos(0, 2),
                }),
                "abc",
                1..2,
            ),
        ] {
            let (mut view, _) = open("abc");
            update(&mut view, |f, w, cx| {
                f.set_selected_text_range(0..3, w, cx);
                f.open_menu(gpui::point(px(20.), px(16.)), w, cx);
            });
            update(&mut view, |f, w, cx| {
                f.reader_action(action, Some(&data), &[id(0)], w, cx);
                assert!(f.menu.is_none());
                assert!(f.focus.is_focused(w));
                assert_eq!(f.text(), text);
                assert_eq!(f.model.selection(), selection);
            });
            assert!(view.tree().all("MenuItem").is_empty());
        }
    }
}
