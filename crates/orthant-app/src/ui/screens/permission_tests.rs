use super::{Screens, test_support::*};
use crate::ui::{
    fit, push_button,
    testing::{Probe, TestWindow},
    theme::{Theme, color, tokens},
};
use gpui::AppContext;
use orthant_core::{
    identity::PlatformKind::{Mac, Windows},
    languages::Lang::{self, *},
    screens::{Shown, Tab, UiEvent, WindowView},
};

fn permission(lang: Lang, version: u32, granted: bool) -> WindowView {
    view(Mac, lang, Tab::General, |f| {
        f.shown = Shown::Permission;
        f.mac_version = Some(version);
        f.granted = granted;
    })
}

#[test]
fn permission_is_where_1_2_0_has_it() {
    let (mut w, _) = open(permission(En, 26, false), 1., (560., 588.));
    w.scale_factor(2.);
    let [left, top, width, height] = w.bounds("permission-sheet");
    near([left, width, top + height / 2.], [80., 400., 294.]);
    let [art_x, art_y, _, art_height] = w.bounds("permission-art");
    let [title_x, title_y, _, title_height] =
        label(&mut w, "Orthant needs Accessibility permission");
    near(
        [art_x, title_x, art_height, title_y - art_y - art_height],
        [80., 80., 18., 22.],
    );
    let body = label(
        &mut w,
        "Orthant moves your windows using macOS Accessibility. Enable “Orthant” under Privacy & Security ▸ Accessibility and Orthant will pick it up straight away.",
    );
    near(
        [
            body[1] - title_y - title_height,
            w.bounds("permission-open")[1] - body[1] - body[3],
        ],
        [10., 22.],
    );
    for dark in [false, true] {
        w.update(|w, cx| {
            cx.global_mut::<Theme>().tokens = tokens(false, dark);
            w.refresh();
        });
        let ink =
            w.update(|_, cx| cx.global::<Probe>().labels["Open Accessibility Settings"].0[0].color);
        assert_eq!(ink, color(0xffffffff));
    }
}

#[test]
fn the_explainer_and_its_button_are_localized() {
    let waiting = "Waiting for permission…";
    let granted = "Permission granted";
    let title = "Orthant needs Accessibility permission";
    let button = "Open Accessibility Settings";
    let (mut w, events) = open(permission(En, 26, false), 1., (560., 588.));
    assert_eq!(w.tree().all("Button").len(), 1);
    let words = w.tree().texts();
    assert!(words.contains(&title.to_owned()));
    assert!(words.contains(&waiting.to_owned()));
    assert!(words.contains(&"Orthant moves your windows using macOS Accessibility. Enable “Orthant” under Privacy & Security ▸ Accessibility and Orthant will pick it up straight away.".into()));
    w.tree().find("Button", button);
    click(&mut w, "permission-open");
    set(&mut w, permission(En, 27, true));
    let words = w.tree().texts();
    assert!(words.contains(&granted.to_owned()));
    assert!(!words.contains(&waiting.to_owned()));
    assert!(words.contains(&"Orthant moves your windows using macOS Accessibility. Enable “Orthant” under Privacy & Security ▸ Device Control and Data Access and Orthant will pick it up straight away.".into()));
    for (lang, old, new, title, button, waiting, granted) in [
        (
            ZhHans,
            "隐私与安全性 ▸ 辅助功能",
            "隐私与安全 ▸ 设备控制和数据访问",
            "Orthant 需要辅助功能权限",
            "打开辅助功能设置",
            "正在等待授权…",
            "已授权",
        ),
        (
            ZhHant,
            "隱私權與安全性 ▸ 輔助使用",
            "隱私權與安全性 ▸ 裝置控制和資料取用",
            "Orthant 需要輔助使用權限",
            "開啟輔助使用設定",
            "正在等待授權⋯",
            "已授權",
        ),
        (
            ZhHantHk,
            "私隱與保安 ▸ 輔助使用",
            "私隱與保安 ▸ 裝置控制和資料取用權限",
            "Orthant 需要輔助使用權限",
            "開啟輔助使用設定",
            "正在等待授權⋯",
            "已授權",
        ),
    ] {
        for (version, pane) in [(26, old), (27, new)] {
            for has_access in [false, true] {
                set(&mut w, permission(lang, version, has_access));
                let tree = w.tree();
                let words = tree.texts();
                assert!(words.iter().any(|s| s.contains(pane)), "{words:?}");
                assert!(words.contains(&title.to_owned()), "{words:?}");
                tree.find("Button", button);
                let status = if has_access { granted } else { waiting };
                assert!(words.contains(&status.to_owned()), "{words:?}");
                assert!(
                    !words.iter().any(|s| s
                        .replace("Orthant", "")
                        .replace("macOS", "")
                        .contains(|ch: char| ch.is_ascii_alphabetic())),
                    "{words:?}"
                );
            }
        }
        if lang == ZhHans {
            click(&mut w, "permission-open");
        }
    }
    assert_eq!(*events.borrow(), [UiEvent::OpenAccessibility; 2]);
}

#[test]
fn permission_reads_each_sentence_in_order() {
    let (mut w, _) = open(permission(En, 26, false), 1., (560., 588.));
    assert_eq!(
        w.tree().texts(),
        [
            "Orthant needs Accessibility permission",
            "Orthant moves your windows using macOS Accessibility. Enable “Orthant” under Privacy & Security ▸ Accessibility and Orthant will pick it up straight away.",
            "Open Accessibility Settings",
            "Waiting for permission…",
        ]
    );
}

#[test]
fn the_other_macos_pane_is_absent() {
    for (lang, older, newer) in [
        (En, "▸ Accessibility", "Device Control"),
        (ZhHans, "▸ 辅助功能", "设备控制和数据访问"),
        (ZhHant, "▸ 輔助使用", "裝置控制和資料取用"),
        (ZhHantHk, "▸ 輔助使用", "裝置控制和資料取用權限"),
    ] {
        for (version, absent) in [(26, newer), (27, older)] {
            let (mut w, _) = open(permission(lang, version, false), 1., (560., 588.));
            let words = w.tree().texts();
            assert!(
                words.iter().all(|s| !s.contains(absent)),
                "{lang:?} macOS {version}: {words:?}"
            );
            let other_region = match lang {
                ZhHant => "私隱與保安",
                ZhHantHk => "隱私權與安全性",
                _ => continue,
            };
            assert!(
                words.iter().all(|s| !s.contains(other_region)),
                "{lang:?} macOS {version}: {words:?}"
            );
        }
    }
}

#[test]
fn return_presses_the_coloured_button() {
    let (mut w, events) = open(permission(En, 27, false), 1., (560., 588.));
    w.press("ctrl-enter space");
    assert!(events.borrow().is_empty());
    w.press("enter");
    assert_eq!(*events.borrow(), [UiEvent::OpenAccessibility]);
    w.press("tab");
    assert_eq!(w.focus_label(), "Open Accessibility Settings");
    w.press("space enter");
    assert_eq!(*events.borrow(), [UiEvent::OpenAccessibility; 3]);
    set(&mut w, super::ready_tests::ready(Mac, En));
    w.press("enter");
    assert_eq!(events.borrow().last(), Some(&UiEvent::Done));
    w.press("tab");
    assert_eq!(w.focus_label(), "Done");
    w.press("space enter");
    assert_eq!(&events.borrow()[3..], [UiEvent::Done; 3]);

    for v in [
        permission(En, 27, false),
        super::ready_tests::ready(Mac, En),
    ] {
        let presses = std::rc::Rc::new(std::cell::Cell::new(0));
        let other = presses.clone();
        let mut w = TestWindow::open((560., 588.), move |w, cx| {
            let root = crate::window::root_focus(w, cx);
            root.focus(w, cx);
            let screens = cx.new(|cx| {
                let mut s = Screens::new(
                    std::rc::Rc::new(|event, _| panic!("unexpected {event:?}")),
                    cx,
                );
                s.set(v, cx);
                s
            });
            WithAnotherButton {
                screens,
                root,
                presses: other,
            }
        });
        w.press("shift-tab");
        assert_eq!(w.focus_label(), "Other");
        w.press("enter");
        assert_eq!(presses.get(), 1);
    }
}

#[test]
fn held_return_presses_the_default_button_once() {
    for (view, expected) in [
        (permission(En, 27, false), UiEvent::OpenAccessibility),
        (super::ready_tests::ready(Mac, En), UiEvent::Done),
    ] {
        let (mut w, events) = open(view, 1., (560., 588.));
        w.hold("enter");
        assert_eq!(*events.borrow(), [expected]);
    }
}

#[test]
fn all_of_it_fits_everywhere() {
    for platform in [Mac, Windows] {
        for granted in [false, true] {
            fit::every_case(|lang, scale, size, display| {
                let mut w = open_at(
                    permission(lang, 27, granted),
                    platform,
                    scale,
                    size,
                    display,
                );
                let issues = fit::problems(&mut w);
                assert!(
                    issues.is_empty(),
                    "{platform:?} {lang:?} text={scale} display={display} {size:?}: {issues:#?}"
                );
            });
        }
    }
}

struct WithAnotherButton {
    screens: gpui::Entity<Screens>,
    root: gpui::FocusHandle,
    presses: std::rc::Rc<std::cell::Cell<usize>>,
}

impl gpui::Render for WithAnotherButton {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        let presses = self.presses.clone();
        gpui::div()
            .size_full()
            .track_focus(&self.root)
            .on_key_down(crate::ui::traverse)
            .on_key_down(Screens::default_button(
                self.screens.clone(),
                self.root.clone(),
            ))
            .child(self.screens.clone())
            .child(
                gpui::div()
                    .absolute()
                    .top(gpui::px(8.))
                    .left(gpui::px(8.))
                    .child(push_button(
                        "other-button",
                        "Other",
                        std::rc::Rc::new(move |_, _| presses.set(presses.get() + 1)),
                    )),
            )
    }
}
