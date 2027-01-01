use super::test_support::*;
use crate::ui::fit;
use orthant_core::{
    identity::PlatformKind::{self, Mac, Windows},
    languages::Lang::{self, En},
    recovery::{
        Notice,
        NoticeAction::{self, *},
        NoticeStep::{self, AskKeep as ConfirmKeep, AskUseSaved, Offer},
        StoreProblem::{self, *},
    },
    screens::{Screen, Tab, UiEvent, WindowView},
};

const TABS: [Tab; 2] = [Tab::General, Tab::About];
const OFFERS: [(StoreProblem, &[NoticeAction]); 6] = [
    (CannotOpen, &[TryAgain]),
    (SaveFailed, &[TryAgain]),
    (Damaged, &[AskKeep]),
    (Newer, &[AskKeep]),
    (Changed, &[AskKeep]),
    (ImportFailed, &[ImportAgain, AskKeep]),
];

fn view_with_notice(
    platform: PlatformKind,
    lang: Lang,
    tab: Tab,
    problem: StoreProblem,
    step: NoticeStep,
    failed: bool,
) -> WindowView {
    view(platform, lang, tab, |f| {
        f.notice = Some(Notice {
            problem,
            step,
            failed,
        })
    })
}

#[test]
fn the_notice_stays_above_the_pane() {
    for tab in TABS {
        let v = view_with_notice(Mac, En, tab, ImportFailed, AskUseSaved, true);
        let id = if tab == Tab::General {
            "columns"
        } else {
            "app-icon"
        };
        let (mut w, _) = open_on(v.clone(), Mac, 2.25, (560., 588.));
        let banner = w.bounds("settings-notice");
        let below = banner[1] + banner[3] + 12.;
        let footer = if tab == Tab::General {
            w.bounds("reset")[3] + 26.
        } else {
            0.
        };
        w.resize((560., below + footer + 175.));
        let top = w.bounds("settings-notice")[1];
        let before = w.bounds(id)[1];
        assert!(before > top);
        wheel_at(&mut w, below + 30., -60.);
        assert_eq!(w.bounds("settings-notice")[1], top, "{tab:?}");
        assert!(w.bounds(id)[1] < before, "{tab:?}");

        let (mut w, _) = open_on(v, Mac, 2.25, (560., below + footer + 130.));
        let top = w.bounds("settings-notice")[1];
        wheel_at(&mut w, top + 35., -70.);
        assert!(w.bounds("settings-notice")[1] < top, "{tab:?}");
    }
}

#[test]
fn the_notice_sends_its_actions() {
    for tab in TABS {
        let (mut w, events) = open(view(Mac, En, tab, |_| {}), 1., (560., 588.));
        for (problem, offered) in OFFERS {
            for (step, expected) in [
                (Offer, offered),
                (ConfirmKeep, &[Keep, Cancel][..]),
                (AskUseSaved, &[UseSaved, Keep, Cancel][..]),
            ] {
                let v = view_with_notice(Mac, En, tab, problem, step, false);
                let Screen::Settings(settings) = &v.screen else {
                    unreachable!()
                };
                let notice = settings.notice.as_ref().unwrap();
                assert_eq!(
                    notice
                        .buttons
                        .iter()
                        .map(|(_, action)| *action)
                        .collect::<Vec<_>>(),
                    expected
                );
                set(&mut w, v.clone());
                let tree = w.tree();
                assert!(tree.texts().contains(&notice.text), "{tree:?}");
                for ((label, _), action) in notice.buttons.iter().zip(expected) {
                    tree.find("Button", label);
                    click(
                        &mut w,
                        match action {
                            TryAgain => "notice-try-again",
                            ImportAgain => "notice-import-again",
                            AskKeep => "notice-ask-keep",
                            Keep => "notice-keep",
                            UseSaved => "notice-use-saved",
                            Cancel => "notice-cancel",
                        },
                    );
                }
                let expected: Vec<_> = expected.iter().copied().map(UiEvent::Notice).collect();
                assert_eq!(*events.borrow(), expected, "{problem:?} {step:?}");
                events.borrow_mut().clear();
            }
        }
    }
}

#[test]
fn notice_step_change_returns_focus_to_the_root() {
    let (mut w, events) = open(
        view_with_notice(Mac, En, Tab::About, ImportFailed, Offer, false),
        1.,
        (560., 588.),
    );
    w.press("tab tab tab tab");
    assert_eq!(w.focus_label(), "Keep These Settings…");
    w.press("enter");
    set(
        &mut w,
        view_with_notice(Mac, En, Tab::About, ImportFailed, ConfirmKeep, false),
    );
    w.press("enter");
    assert_eq!(*events.borrow(), [UiEvent::Notice(AskKeep)]);
    w.press("tab tab tab");
    assert_eq!(w.focus_label(), "Keep These Settings");
    w.press("space tab enter");
    assert_eq!(
        *events.borrow(),
        [
            UiEvent::Notice(AskKeep),
            UiEvent::Notice(Keep),
            UiEvent::Notice(Cancel)
        ]
    );
}

#[test]
fn all_of_it_fits_everywhere() {
    for platform in [Mac, Windows] {
        for tab in TABS {
            fit::every_case(|lang, scale, size| {
                let (mut w, _) = open_on(view(platform, lang, tab, |_| {}), platform, scale, size);
                for (problem, _) in OFFERS {
                    for step in [Offer, ConfirmKeep, AskUseSaved] {
                        let v = view_with_notice(platform, lang, tab, problem, step, true);
                        let Screen::Settings(settings) = &v.screen else {
                            unreachable!()
                        };
                        let notice = settings.notice.as_ref().unwrap();
                        set(&mut w, v.clone());
                        assert!(w.tree().texts().contains(&notice.text));
                        let issues = fit::problems(&mut w);
                        assert!(
                            issues.is_empty(),
                            "{platform:?} {tab:?} {problem:?} {step:?} {lang:?} {scale} {size:?}: {issues:#?}"
                        );
                    }
                }
            });
        }
    }
}
