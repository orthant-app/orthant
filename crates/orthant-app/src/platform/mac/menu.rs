//! Bind once. Only the titles change with the language.
use super::ns_string;
use crate::platform::NativeEvent;
use crate::ui::text_field::model::Edit;
use gpui::{App, KeyBinding, Menu, MenuItem};
use objc2::{class, msg_send, runtime::AnyObject};
use orthant_core::{strings::Strings, tray::TrayAction};

gpui::actions!(orthant, [Hide, HideOthers, ShowAll, Close]);

#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = orthant, no_json)]
struct Tray(TrayAction);

#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = orthant, no_json)]
pub(crate) struct FieldEdit(pub Edit);

pub(crate) fn bind(cx: &mut App, events: async_channel::Sender<NativeEvent>) {
    cx.on_action(move |action: &Tray, _| {
        let _ = events.try_send(NativeEvent::TrayAction(action.0));
    })
    .on_action(|_: &Hide, cx| cx.hide())
    .on_action(|_: &HideOthers, cx| cx.hide_other_apps())
    .on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.bind_keys([
        KeyBinding::new("cmd-,", Tray(TrayAction::Settings), None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-q", Tray(TrayAction::Quit), None),
        KeyBinding::new("cmd-z", FieldEdit(Edit::Undo), None),
        KeyBinding::new("shift-cmd-z", FieldEdit(Edit::Redo), None),
        KeyBinding::new("cmd-x", FieldEdit(Edit::Cut), None),
        KeyBinding::new("cmd-c", FieldEdit(Edit::Copy), None),
        KeyBinding::new("cmd-v", FieldEdit(Edit::Paste), None),
        KeyBinding::new("cmd-a", FieldEdit(Edit::SelectAll), None),
        KeyBinding::new("cmd-w", Close, None),
    ]);
}

pub(crate) fn menus(s: Strings) -> Vec<Menu> {
    vec![
        Menu::new(s.app).items([
            MenuItem::action(s.tray_about(), Tray(TrayAction::About)),
            MenuItem::action(s.tray_settings(), Tray(TrayAction::Settings)),
            MenuItem::action(s.menu_hide(), Hide),
            MenuItem::action(s.menu_hide_others(), HideOthers),
            MenuItem::action(s.menu_show_all(), ShowAll),
            MenuItem::action(s.tray_quit(), Tray(TrayAction::Quit)),
        ]),
        Menu::new(s.menu_edit()).items([
            MenuItem::action(s.menu_undo(), FieldEdit(Edit::Undo)),
            MenuItem::action(s.menu_redo(), FieldEdit(Edit::Redo)),
            MenuItem::action(s.menu_cut(), FieldEdit(Edit::Cut)),
            MenuItem::action(s.menu_copy(), FieldEdit(Edit::Copy)),
            MenuItem::action(s.menu_paste(), FieldEdit(Edit::Paste)),
            MenuItem::action(s.menu_select_all(), FieldEdit(Edit::SelectAll)),
        ]),
        Menu::new(s.menu_window()).items([MenuItem::action(s.menu_close(), Close)]),
    ]
}

/// GPUI hands a menu called "Window" to macOS, which fills it with rows of its
/// own, in English only until a restart. That can't be taken back: AppKit
/// ignores `setWindowsMenu: nil`, and a second menu only joins the first. So
/// ours goes in without its name, and macOS gets an empty one. `install` names
/// ours and hides the other.
fn for_gpui(s: Strings) -> Vec<Menu> {
    let mut bar = menus(s);
    if let Some(ours) = bar.last_mut() {
        ours.name = Default::default();
    }
    bar.push(Menu::new("Window"));
    bar
}

pub(crate) fn install(cx: &mut App, strings: Strings) {
    cx.set_menus(for_gpui(strings));
    let title = ns_string(&strings.menu_window());
    // SAFETY: the shared application is on this thread, and its menu bar is
    // the one just set, which ends with our Window menu and macOS's.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let bar: *mut AnyObject = msg_send![app, mainMenu];
        let count: isize = msg_send![bar, numberOfItems];
        let ours: *mut AnyObject = msg_send![bar, itemAtIndex: count - 2];
        let menu: *mut AnyObject = msg_send![ours, submenu];
        let _: () = msg_send![ours, setTitle: &*title];
        let _: () = msg_send![menu, setTitle: &*title];
        // Hidden, not left out: macOS's window shortcuts (Globe-Control-F and
        // the like) are the shortcuts of its rows.
        let macos: *mut AnyObject = msg_send![bar, itemAtIndex: count - 1];
        let _: () = msg_send![macos, setHidden: true];
        let _: () = msg_send![macos, setAllowsKeyEquivalentWhenHidden: true];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        testing::{Mouse, TestWindow},
        text_field::TextField,
    };
    use gpui::{Action, AsKeystroke, ClipboardItem, EntityInputHandler, Focusable, Keystroke};
    use orthant_core::languages::Lang;

    const EN: Strings = Strings {
        lang: Lang::En,
        app: "OrthantDev",
    };

    #[gpui::test]
    fn the_menu_bar_is_the_agreed_one(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            bind(cx, async_channel::unbounded().0);
            let bindings = cx.key_bindings();
            let keys = bindings.borrow();
            for (lang, expected) in Lang::ALL.into_iter().zip([
                ["OrthantDev|About OrthantDev|Settings…|Hide OrthantDev|Hide Others|Show All|Quit OrthantDev",
                 "Edit|Undo|Redo|Cut|Copy|Paste|Select All", "Window|Close"],
                ["OrthantDev|关于 OrthantDev|设置…|隐藏 OrthantDev|隐藏其他|全部显示|退出 OrthantDev",
                 "编辑|撤销|重做|剪切|拷贝|粘贴|全选", "窗口|关闭"],
                ["OrthantDev|關於 OrthantDev|設定⋯|隱藏 OrthantDev|隱藏其他|顯示全部|結束 OrthantDev",
                 "編輯|還原|重做|剪下|拷貝|貼上|全選", "視窗|關閉"],
                ["OrthantDev|關於 OrthantDev|設定⋯|隱藏 OrthantDev|隱藏其他|顯示全部|結束 OrthantDev",
                 "編輯|還原|重做|剪下|複製|貼上|全選", "視窗|關閉"],
            ]) {
                let bar = menus(Strings { lang, ..EN });
                assert_eq!(bar.len(), 3);
                let mut shortcuts = Vec::new();
                for (menu, title) in bar.iter().zip(expected) {
                    assert!(!menu.disabled);
                    let mut names = vec![menu.name.to_string()];
                    for item in &menu.items {
                        let MenuItem::Action { name, action, disabled: false, .. } = item else {
                            panic!("expected a command");
                        };
                        names.push(name.to_string());
                        let mut bindings = keys.bindings_for_action(action.as_ref());
                        shortcuts.push(bindings.next().map(|binding| {
                            let [key] = binding.keystrokes() else {
                                panic!("one chord");
                            };
                            key.as_keystroke().clone()
                        }));
                        assert!(bindings.next().is_none());
                    }
                    assert_eq!(names.join("|"), title);
                }
                assert_eq!(shortcuts, ["", "cmd-,", "cmd-h", "alt-cmd-h", "", "cmd-q",
                    "cmd-z", "shift-cmd-z", "cmd-x", "cmd-c", "cmd-v", "cmd-a", "cmd-w"]
                    .map(|key| (!key.is_empty()).then(|| Keystroke::parse(key).unwrap())));
            }
            assert_eq!(menus(Strings {app: "Orthant", ..EN})[0].name.as_ref(), "Orthant");
        });
    }

    /// Whatever GPUI is given as "Window", macOS fills. That must be one empty
    /// menu, the same in every language, and never ours.
    #[test]
    fn macos_gets_a_window_menu_of_its_own() {
        for lang in Lang::ALL {
            let strings = Strings { lang, ..EN };
            let given: Vec<_> = for_gpui(strings)
                .iter()
                .map(|menu| format!("{}|{}", menu.name, menu.items.len()))
                .collect();
            let edit = format!("{}|6", strings.menu_edit());
            assert_eq!(given, ["OrthantDev|6", &edit, "|1", "Window|0"], "{lang:?}");
        }
    }

    #[test]
    fn the_edit_menu_belongs_to_the_field() {
        let mut view =
            TestWindow::open((420., 260.), |_, cx| TextField::new("abc", "Name", EN, cx));
        let bar = menus(EN);
        assert_eq!(bar.len(), 3);
        let actions: Vec<&dyn Action> = bar[1]
            .items
            .iter()
            .map(|item| {
                let MenuItem::Action { action, .. } = item else {
                    panic!("expected an edit")
                };
                action.as_ref()
            })
            .collect();
        let available = |v: &mut TestWindow, enabled| {
            v.update(|w, cx| {
                for action in &actions {
                    assert_eq!(w.is_action_available(*action, cx), enabled);
                }
            })
        };
        let [undo, redo, cut, copy, paste, select_all] = actions.as_slice() else {
            panic!("six edit commands");
        };
        let run = |v: &mut TestWindow, action: &dyn Action| {
            v.update(|w, cx| w.dispatch_action(action.boxed_clone(), cx))
        };
        let text = |v: &mut TestWindow| {
            v.update(|w, cx| {
                w.root::<TextField>()
                    .unwrap()
                    .unwrap()
                    .read(cx)
                    .text()
                    .to_owned()
            })
        };
        available(&mut view, false);
        view.update(|w, cx| {
            w.root::<TextField>()
                .unwrap()
                .unwrap()
                .read(cx)
                .focus_handle(cx)
                .focus(w, cx)
        });
        available(&mut view, true);
        run(&mut view, *select_all);
        run(&mut view, *copy);
        assert_eq!(
            view.update(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some("abc")
        );
        view.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("other".into())));
        run(&mut view, *cut);
        assert_eq!(text(&mut view), "");
        run(&mut view, *undo);
        assert_eq!(text(&mut view), "abc");
        run(&mut view, *redo);
        assert_eq!(text(&mut view), "");
        run(&mut view, *paste);
        assert_eq!(text(&mut view), "abc");
        run(&mut view, *select_all);
        view.mouse(Mouse::RightDown, (12., 16.));
        view.mouse(Mouse::Up, (12., 16.));
        available(&mut view, false);
        run(&mut view, *cut);
        assert_eq!(text(&mut view), "abc");
    }

    fn bound_field() -> TestWindow {
        TestWindow::open((420., 260.), |w, cx| {
            bind(cx, async_channel::unbounded().0);
            let field = TextField::new("", "Name", EN, cx);
            field.focus_handle(cx).focus(w, cx);
            field
        })
    }

    #[test]
    fn bound_paste_and_undo_act_once() {
        let mut view = bound_field();
        view.type_text("a");
        view.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("x".into())));
        view.press("cmd-v");
        assert_eq!(view.tree().find("TextInput", "Name").value, "ax");
        view.press("cmd-z");
        assert_eq!(view.tree().find("TextInput", "Name").value, "a");
    }

    #[test]
    fn cut_finishes_composition_before_editing_from_menu_or_key() {
        for from_menu in [true, false] {
            let mut view = bound_field();
            let field = view.update(|w, cx| {
                let field = w.root::<TextField>().unwrap().unwrap();
                field.update(cx, |f, cx| {
                    f.replace_and_mark_text_in_range(None, "ni", Some(0..2), w, cx);
                    assert_eq!(f.marked_text_range(w, cx), Some(0..2));
                });
                field
            });
            if from_menu {
                let MenuItem::Action { name, action, .. } = &menus(EN)[1].items[2] else {
                    panic!("expected Cut");
                };
                assert_eq!(name.as_ref(), "Cut");
                view.update(|w, cx| w.dispatch_action(action.boxed_clone(), cx));
            } else {
                view.press("cmd-x");
            }
            view.update(|w, cx| {
                field.update(cx, |f, cx| {
                    assert!(f.marked_text_range(w, cx).is_none());
                    assert!(f.accepts_text_input(w, cx));
                    assert_eq!(f.text(), "");
                    assert_eq!(
                        cx.read_from_clipboard().unwrap().text().as_deref(),
                        Some("ni")
                    );
                });
            });
            // Undo restores the completed text only if Cut was a separate edit.
            view.press("cmd-z");
            assert_eq!(view.tree().find("TextInput", "Name").value, "ni");
        }
    }
}
