//! One reusable window. Only the foreground receiver calls the native adapter.
mod dev_page;

use crate::log;
use crate::ui::text_field::TextField;
use crate::ui::theme::{Theme, color};
use crate::ui::{Send, screens::Screens};
use gpui::{
    App, AsyncApp, Context, Entity, FocusHandle, Focusable, Global, IntoElement, Render, Task,
    Window, WindowHandle, WindowOptions, canvas, div, prelude::*,
};
use orthant_core::identity::PlatformKind;
use orthant_core::reveal::{Reveal, Wait};
use orthant_core::screens::{Pane, Screen, UiEvent, WindowView};
use std::rc::Rc;
use std::time::Instant;

pub(crate) enum Content {
    Dev(u8),
    Screen(Box<WindowView>),
}

impl Content {
    fn showing(&self) -> Option<u64> {
        match self {
            Self::Dev(_) => None,
            Self::Screen(view) => Some(view.showing),
        }
    }

    fn names(&self) -> (&'static str, &'static str) {
        let Self::Screen(view) = self else {
            return ("dev", "-");
        };
        match &view.screen {
            Screen::Permission(_) => ("permission", "-"),
            Screen::Ready(_) => ("ready", "-"),
            Screen::Settings(settings) => (
                "settings",
                match settings.pane {
                    Pane::General(_) => "general",
                    Pane::About(_) => "about",
                },
            ),
        }
    }

    fn shows_field(&self) -> bool {
        match self {
            Self::Dev(index) => *index == 0,
            Self::Screen(_) => false,
        }
    }
}

pub(crate) struct Setup {
    pub platform: PlatformKind,
    pub options: fn(&App) -> Option<WindowOptions>,
    pub adopt: fn(&mut Window, &mut App) -> Option<Rc<dyn Native>>,
}

pub(crate) trait Native {
    fn show_concealed(&self);
    fn reveal(&self);
    fn bring_forward(&self);
    fn hide(&self);
    fn say(&self, text: &str) -> Result<(), String>;
}

enum Request {
    Show(Content, Instant),
    Update(Content),
    Close(Option<u64>),
    Hide,
    Say(String),
    Painted(u64),
    Submitted(u64),
    Expired(Wait),
}

struct Queue(async_channel::Sender<Request>);
impl Global for Queue {}

fn enqueue(cx: &App, request: Request) {
    let _ = cx.global::<Queue>().0.try_send(request);
}

pub(crate) fn install(cx: &mut App, setup: Setup, send: Send) {
    let (tx, rx) = async_channel::unbounded();
    cx.set_global(Queue(tx));
    cx.spawn(async move |cx| {
        let mut window = None;
        while let Ok(request) = rx.recv().await {
            if window.is_none() && matches!(request, Request::Show(..)) {
                window = Live::open(cx, &setup, send.clone()).await;
            }
            if let Some(window) = &mut window {
                window.receive(request, &send, cx).await;
            }
        }
    })
    .detach();
}

pub(crate) fn show(cx: &mut App, content: Content) {
    // Include the cost of creating the window on its first opening.
    enqueue(cx, Request::Show(content, cx.background_executor().now()));
}

pub(crate) fn update(cx: &mut App, content: Content) {
    enqueue(cx, Request::Update(content));
}

pub(crate) fn hide(cx: &mut App) {
    enqueue(cx, Request::Hide);
}

pub(crate) fn say(cx: &mut App, text: String) {
    enqueue(cx, Request::Say(text));
}

pub(crate) fn root_focus<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> FocusHandle {
    let focus = cx.focus_handle();
    let fallback = focus.clone();
    // Keep Tab reachable when a focused control leaves the dispatch tree.
    cx.on_focus_lost(window, move |_, window, cx| fallback.focus(window, cx))
        .detach();
    focus
}

struct Root {
    screens: Entity<Screens>,
    field: Option<Entity<TextField>>,
    focus: FocusHandle,
    content: Option<Content>,
    first_picture: Option<u64>,
    submit_on_paint: bool,
}

impl Root {
    fn showing(&self) -> Option<u64> {
        self.content.as_ref().and_then(Content::showing)
    }
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(crate::ui::traverse)
            .on_key_down(Screens::default_button(
                self.screens.clone(),
                self.focus.clone(),
            ));
        let Some(content) = &self.content else {
            return root;
        };
        #[cfg(target_os = "macos")]
        let root = root.on_action(|_: &crate::platform::mac::menu::Close, window, cx| {
            request_close(window, cx);
        });
        let page = match content {
            Content::Screen(_) => self.screens.clone().into_any_element(),
            Content::Dev(index) => dev_page::page(
                *index,
                self.field.as_ref().filter(|_| content.shows_field()),
            )
            .into_any_element(),
        };
        let mut root = root
            .bg(color(Theme::get(cx).tokens.window_background))
            .child(page);
        if let Some(generation) = self.first_picture {
            let submit = self.submit_on_paint;
            if submit {
                self.first_picture = None;
            }
            // Last in paint order. As in the grid, defer runs after this
            // frame request's present, before GPUI releases its app borrow.
            root = root.child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        enqueue(cx, Request::Painted(generation));
                        if submit {
                            window.defer(cx, move |_, cx| {
                                enqueue(cx, Request::Submitted(generation))
                            });
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        }
        root
    }
}

fn request_close(window: &Window, cx: &App) {
    // A Show may already be queued ahead of this close.
    let showing = window
        .root::<Root>()
        .flatten()
        .and_then(|root| root.read(cx).showing());
    enqueue(cx, Request::Close(showing));
}

struct Live {
    handle: WindowHandle<Root>,
    native: Rc<dyn Native>,
    reveal: Reveal,
    shown: Instant,
    deadline: Option<Task<()>>,
    sentences: Vec<String>,
}

impl Live {
    async fn open(cx: &mut AsyncApp, setup: &Setup, send: Send) -> Option<Self> {
        let options = cx.update(|cx| (setup.options)(cx))?;
        // GPUI draws once inside open_window without presenting. Keep that
        // draw empty, and start watching for a picture only after placement.
        let handle = match cx
            .open_window(options, |window, cx| {
                window.on_window_should_close(cx, |window, cx| {
                    request_close(window, cx);
                    false
                });
                cx.new(|cx| {
                    let active = send.clone();
                    cx.observe_window_activation(window, move |root: &mut Root, window, cx| {
                        if window.is_window_active() && root.showing().is_some() {
                            active(UiEvent::Active, cx);
                        }
                    })
                    .detach();
                    Root {
                        screens: cx.new(|cx| Screens::new(send, cx)),
                        field: None,
                        focus: root_focus(window, cx),
                        content: None,
                        first_picture: None,
                        submit_on_paint: false,
                    }
                })
            })
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                log::line("window: open failed", &[("error", error.to_string())]);
                return None;
            }
        };
        let native = match handle.update(cx, |_, window, cx| {
            let native = (setup.adopt)(window, cx);
            if native.is_none() {
                // Quit removed the host while open_window was pending.
                window.remove_window();
            }
            native
        }) {
            Ok(native) => native?,
            Err(error) => {
                log::line("window: adopt failed", &[("error", error.to_string())]);
                return None;
            }
        };
        Some(Self {
            handle,
            native,
            reveal: Reveal::new(setup.platform),
            shown: cx.background_executor().now(),
            deadline: None,
            sentences: Vec::new(),
        })
    }

    async fn receive(&mut self, request: Request, send: &Send, cx: &mut AsyncApp) {
        let current = || {
            self.handle
                .read_with(cx, |root, _| root.showing())
                .expect("the app window stays open")
        };
        let leaving = match &request {
            Request::Close(showing) if *showing != current() => return,
            Request::Update(next) if next.showing() != current() => return,
            Request::Hide | Request::Close(_) => true,
            Request::Show(next, _) | Request::Update(next) => !next.shows_field(),
            _ => false,
        };
        if leaving && self.reveal.is_up() {
            let pending = self
                .handle
                .update(cx, |root, window, cx| {
                    if !root.content.as_ref().is_some_and(Content::shows_field) {
                        return None;
                    }
                    root.field
                        .as_ref()?
                        .update(cx, |field, cx| field.leave(window, cx))
                })
                .expect("the app window stays open");
            if let Some(done) = pending {
                let _ = done.recv().await;
            }
        }
        match request {
            Request::Show(content, requested) => {
                let (screen, tab) = content.names();
                if let Some(wait) = self.reveal.show() {
                    self.shown = requested;
                    log::line(
                        "window: shown",
                        &[
                            ("screen", screen.into()),
                            ("tab", tab.into()),
                            ("gen", wait.generation.to_string()),
                        ],
                    );
                    self.native.show_concealed();
                    self.wait(wait, cx);
                    self.set_content(Some(content), Some(wait.generation), cx);
                } else {
                    log::line("window: forward", &[("screen", screen.into())]);
                    self.set_content(Some(content), None, cx);
                    self.native.bring_forward();
                }
            }
            Request::Update(content) => {
                if self.reveal.is_up() {
                    self.set_content(Some(content), None, cx);
                }
            }
            Request::Hide | Request::Close(_) => {
                if self.reveal.is_up() {
                    self.reveal.hide();
                    self.deadline = None;
                    self.sentences.clear();
                    self.native.hide();
                    self.set_content(None, None, cx);
                    let by = if let Request::Close(showing) = request {
                        if let Some(showing) = showing {
                            cx.update(|cx| send(UiEvent::Closed(showing), cx));
                        }
                        "close"
                    } else {
                        "engine"
                    };
                    log::line("window: hidden", &[("by", by.into())]);
                }
            }
            Request::Say(text) => {
                if self.reveal.is_revealed() {
                    self.say(text);
                } else if self.reveal.is_up() {
                    self.sentences.push(text);
                }
            }
            Request::Painted(generation) => {
                if let Some(wait) = self.reveal.painted(generation) {
                    self.wait(wait, cx);
                }
            }
            Request::Submitted(generation) => {
                if self.reveal.submitted(generation) {
                    self.reveal("frame", cx);
                }
            }
            Request::Expired(wait) => {
                if self.reveal.expired(wait) {
                    self.reveal("deadline", cx);
                }
            }
        }
    }

    fn set_content(&self, content: Option<Content>, first: Option<u64>, cx: &mut AsyncApp) {
        self.handle
            .update(cx, |root, window, cx| {
                if let Some(generation) = first {
                    root.focus.focus(window, cx);
                    root.first_picture = first;
                    root.submit_on_paint = false;
                    // A key event can draw a dirty view without presenting it.
                    // Arm submission only inside a platform frame request.
                    cx.on_next_frame(window, move |root, _, cx| {
                        if root.first_picture == Some(generation) {
                            root.submit_on_paint = true;
                            cx.notify();
                        }
                    });
                } else if content.is_none() {
                    root.first_picture = None;
                }
                if content.as_ref().is_some_and(Content::shows_field) {
                    let field = root.field.get_or_insert_with(|| dev_page::field(cx));
                    if first.is_some() || !root.content.as_ref().is_some_and(Content::shows_field) {
                        field.focus_handle(cx).focus(window, cx);
                    }
                } else if root.content.as_ref().is_some_and(Content::shows_field) {
                    root.focus.focus(window, cx);
                }
                if let Some(Content::Screen(view)) = &content {
                    root.screens
                        .update(cx, |screens, cx| screens.set((**view).clone(), cx));
                } else {
                    root.screens.update(cx, Screens::clear);
                }
                root.content = content;
                cx.notify();
            })
            .expect("the app window stays open");
    }

    fn wait(&mut self, wait: Wait, cx: &AsyncApp) {
        let tx = cx.read_global::<Queue, _>(|queue, _| queue.0.clone());
        let timer = cx.background_executor().timer(wait.limit);
        self.deadline = Some(cx.background_executor().spawn(async move {
            timer.await;
            let _ = tx.try_send(Request::Expired(wait));
        }));
    }

    fn reveal(&mut self, by: &str, cx: &AsyncApp) {
        self.deadline = None;
        self.native.reveal();
        let elapsed = cx.background_executor().now() - self.shown;
        log::line(
            "window: revealed",
            &[
                ("gen", self.reveal.generation().to_string()),
                ("by", by.into()),
                ("ms", elapsed.as_millis().to_string()),
            ],
        );
        for text in std::mem::take(&mut self.sentences) {
            self.say(text);
        }
    }

    fn say(&self, text: String) {
        match self.native.say(&text) {
            Ok(()) => log::line("window: said", &[("text", text)]),
            Err(error) => log::line("window: announcement failed", &[("error", error)]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Theme;
    use gpui::{AsyncWindowContext, Global, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::time::Duration;

    struct Call {
        name: String,
        tree: String,
        corners: usize,
        focused: bool,
    }

    #[derive(Clone, Default)]
    struct Calls(Rc<RefCell<Vec<Call>>>);
    impl Global for Calls {}

    impl Calls {
        fn names(&self) -> Vec<String> {
            self.0
                .borrow()
                .iter()
                .map(|call| call.name.clone())
                .collect()
        }
    }

    struct Recorder(AsyncWindowContext);

    impl Recorder {
        fn record(&self, name: &str) {
            // Model a synchronous native callback into both the app and this window.
            self.0
                .clone()
                .update(|window, cx| {
                    let edge = 8. * window.scale_factor();
                    let corners = window
                        .painted_quads()
                        .iter()
                        .filter(|q| q.bounds.size.width.0 == edge && q.bounds.size.height.0 == edge)
                        .count();
                    cx.global::<Calls>().0.borrow_mut().push(Call {
                        name: name.to_string(),
                        tree: window.debug_a11y_tree_json().unwrap_or_default(),
                        corners,
                        focused: window.focused(cx).is_some(),
                    });
                })
                .expect("native calls must find the app and window free");
        }
    }

    impl Native for Recorder {
        fn show_concealed(&self) {
            self.record("conceal");
        }
        fn reveal(&self) {
            self.record("reveal");
        }
        fn bring_forward(&self) {
            self.record("forward");
        }
        fn hide(&self) {
            self.record("hide");
        }
        fn say(&self, text: &str) -> Result<(), String> {
            self.record(text);
            Ok(())
        }
    }

    fn setup(cx: &mut TestAppContext) -> Calls {
        setup_for(cx, PlatformKind::Mac)
    }

    fn setup_for(cx: &mut TestAppContext, platform: PlatformKind) -> Calls {
        let calls = Calls::default();
        cx.set_global(calls.clone());
        cx.set_global(Theme::default());
        cx.update(|cx| {
            install(
                cx,
                Setup {
                    platform,
                    options: |_| Some(WindowOptions::default()),
                    adopt: |window, cx| Some(Rc::new(Recorder(window.to_async(cx)))),
                },
                Rc::new(|_, _| {}),
            )
        });
        calls
    }

    fn send(cx: &TestAppContext, f: impl FnOnce(&mut App)) {
        cx.update(f);
        cx.run_until_parked();
        frame(cx);
    }

    #[cfg(target_os = "macos")]
    use crate::platform::mac::window::SETUP;
    #[cfg(target_os = "windows")]
    use crate::platform::win::window::SETUP;

    #[gpui::test]
    fn a_first_show_after_quit_opens_no_window(cx: &mut TestAppContext) {
        // The queue outlives the overlay global removed by quit.
        cx.update(|cx| install(cx, SETUP, Rc::new(|_, _| {})));
        send(cx, |cx| show(cx, Content::Dev(0)));
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn quit_during_open_discards_the_window_before_adoption(cx: &mut TestAppContext) {
        // Options were ready before quit, but the host is gone by adoption.
        let setup = super::Setup {
            options: |_| Some(WindowOptions::default()),
            ..SETUP
        };
        cx.update(|cx| install(cx, setup, Rc::new(|_, _| {})));
        send(cx, |cx| show(cx, Content::Dev(0)));
        assert!(cx.windows().is_empty());
    }

    fn frame(cx: &TestAppContext) {
        for handle in cx.windows() {
            let mut view = VisualTestContext::from_window(handle, cx);
            view.update(|window, cx| window.simulate_next_frame(cx));
        }
        cx.run_until_parked();
    }

    fn page_a(cx: &TestAppContext) -> VisualTestContext {
        send(cx, |cx| show(cx, Content::Dev(0)));
        assert_eq!(cx.windows().len(), 1, "show must open a single window");
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        view.simulate_accessibility_activation();
        assert!(tree(&mut view).contains("Page A"));
        view
    }

    fn tree(view: &mut VisualTestContext) -> String {
        view.update(|window, _| window.debug_a11y_tree_json().unwrap())
    }

    #[gpui::test]
    fn every_show_reads_appearance_before_presenting_the_screen(cx: &mut TestAppContext) {
        use orthant_core::{
            languages::Lang,
            screens::{Shown, Tab},
        };
        let calls = setup(cx);
        let mut reads = Vec::new();
        for (index, shown) in [
            Shown::Permission,
            Shown::Ready,
            Shown::Settings(Tab::General),
            Shown::Settings(Tab::About),
        ]
        .into_iter()
        .enumerate()
        {
            let view =
                crate::ui::screens::view(PlatformKind::Mac, Lang::En, Tab::General, |facts| {
                    facts.shown = shown;
                    facts.showing = index as u64 + 1;
                });
            send(cx, |cx| {
                crate::platform::show_screen(cx, &view, |cx| {
                    reads.push(calls.names().len());
                    let appearance = crate::ui::theme::Appearance {
                        dark: index % 2 == 0,
                        accent: None,
                        text_scale: 1.,
                        reduce_motion: false,
                    };
                    crate::platform::apply_appearance(cx, appearance);
                })
            });
            assert_eq!(cx.update(|cx| Theme::get(cx).dark), index % 2 == 0);
        }
        assert_eq!(reads, [0, 2, 3, 4]);
        assert_eq!(
            calls.names(),
            ["conceal", "reveal", "forward", "forward", "forward"]
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn menu_items_do_what_the_tray_does(cx: &mut TestAppContext) {
        use crate::platform::{NativeEvent, mac::menu};
        use orthant_core::{languages::Lang, screens::Tab, strings::Strings, tray::TrayAction};
        let (tx, rx) = async_channel::unbounded();
        let calls = Calls::default();
        cx.set_global(calls.clone());
        cx.set_global(Theme::default());
        cx.update(|cx| {
            menu::bind(cx, tx.clone());
            install(
                cx,
                Setup {
                    platform: PlatformKind::Mac,
                    options: |_| Some(WindowOptions::default()),
                    adopt: |w, cx| Some(Rc::new(Recorder(w.to_async(cx)))),
                },
                Rc::new(move |event, _| tx.try_send(NativeEvent::Ui(event)).unwrap()),
            );
        });
        let bar = menu::menus(Strings {
            lang: Lang::En,
            app: "OrthantDev",
        });
        assert_eq!(bar.len(), 3);
        let choose = |cx: &TestAppContext, menu: usize, index: usize| {
            let gpui::MenuItem::Action { action, .. } = &bar[menu].items[index] else {
                panic!("command")
            };
            cx.update(|cx| cx.dispatch_action(action.as_ref()));
            cx.run_until_parked();
        };
        for (index, expected) in [
            (0, TrayAction::About),
            (1, TrayAction::Settings),
            (5, TrayAction::Quit),
        ] {
            choose(cx, 0, index);
            assert!(
                matches!(rx.try_recv(), Ok(NativeEvent::TrayAction(action)) if action == expected)
            );
            assert!(rx.is_empty());
        }
        send(cx, |cx| {
            show(
                cx,
                Content::Screen(Box::new(crate::ui::screens::view(
                    PlatformKind::Mac,
                    Lang::En,
                    Tab::General,
                    |facts| facts.showing = 73,
                ))),
            )
        });
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        view.update(|w, _| w.activate_window());
        cx.run_until_parked();
        while rx.try_recv().is_ok() {}
        choose(cx, 2, 0);
        assert_eq!(calls.names().last().unwrap(), "hide");
        assert!(matches!(
            rx.try_recv(),
            Ok(NativeEvent::Ui(UiEvent::Closed(73)))
        ));
        assert!(rx.is_empty());
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    fn active_and_close_report_the_visible_showing(cx: &mut TestAppContext) {
        use orthant_core::{
            languages::Lang,
            screens::{Tab, UiEvent},
        };
        let calls = Calls::default();
        let events = Rc::new(RefCell::new(Vec::new()));
        let out = events.clone();
        cx.set_global(calls.clone());
        cx.set_global(Theme::default());
        cx.update(|cx| {
            install(
                cx,
                Setup {
                    platform: PlatformKind::Mac,
                    options: |_| Some(WindowOptions::default()),
                    adopt: |window, cx| Some(Rc::new(Recorder(window.to_async(cx)))),
                },
                Rc::new(move |event, cx| {
                    out.borrow_mut()
                        .push((event, cx.global::<Calls>().names().pop()));
                }),
            )
        });
        let content = |showing| {
            Content::Screen(Box::new(crate::ui::screens::view(
                PlatformKind::Mac,
                Lang::En,
                Tab::General,
                |f| f.showing = showing,
            )))
        };
        send(cx, |cx| show(cx, content(41)));
        assert_eq!(cx.windows().len(), 1);
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        view.deactivate_window();
        view.simulate_accessibility_activation();
        events.take();
        view.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(events.take(), [(UiEvent::Active, Some("reveal".into()))]);
        view.deactivate_window();
        send(cx, |cx| show(cx, content(42)));
        send(cx, |cx| update(cx, content(42)));
        assert!(!view.simulate_close());
        cx.run_until_parked();
        assert_eq!(events.take(), [(UiEvent::Closed(42), Some("hide".into()))]);
        assert!(calls.0.borrow().last().unwrap().tree.contains("Columns"));
        send(cx, |cx| show(cx, content(43)));
        send(cx, hide);
        assert!(events.take().is_empty());
    }

    #[gpui::test]
    fn a_queued_show_survives_an_older_native_close(cx: &mut TestAppContext) {
        use orthant_core::{languages::Lang, screens::Tab};
        let calls = setup(cx);
        let content = |showing| {
            Content::Screen(Box::new(crate::ui::screens::view(
                PlatformKind::Mac,
                Lang::En,
                Tab::General,
                |f| f.showing = showing,
            )))
        };
        send(cx, |cx| show(cx, content(11)));
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        cx.update(|cx| show(cx, content(12)));
        assert!(!view.simulate_close());
        cx.run_until_parked();
        assert_eq!(calls.names(), ["conceal", "reveal", "forward"]);
    }

    #[gpui::test]
    fn leaving_settings_resets_both_panes(cx: &mut TestAppContext) {
        use gpui::{PlatformInput, ScrollDelta, ScrollEvent, point, px, size};
        use orthant_core::{
            languages::Lang,
            screens::{Shown, Tab},
        };

        setup(cx);
        let screen = |shown, showing| {
            Content::Screen(Box::new(crate::ui::screens::view(
                PlatformKind::Mac,
                Lang::En,
                Tab::General,
                |f| {
                    f.shown = shown;
                    f.showing = showing;
                },
            )))
        };
        let settings = |tab, showing| screen(Shown::Settings(tab), showing);
        send(cx, |cx| show(cx, settings(Tab::General, 1)));
        let mut window = VisualTestContext::from_window(cx.windows()[0], cx);
        window.simulate_resize(size(px(560.), px(200.)));
        frame(cx);
        let panes = [(Tab::General, "columns"), (Tab::About, "app-icon")];
        for hide_window in [true, false] {
            let mut starts = vec![];
            for (tab, id) in panes {
                send(cx, |cx| show(cx, settings(tab, 2)));
                let top = window.debug_bounds(id).unwrap().top();
                starts.push(top);
                window.update(|w, cx| {
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(260.), px(105.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                            ..Default::default()
                        }),
                        cx,
                    );
                });
                frame(cx);
                let moved = window.debug_bounds(id).unwrap().top();
                assert!(moved < top, "{id} did not scroll");
                send(cx, |cx| show(cx, settings(tab, 3)));
                assert_eq!(
                    window.debug_bounds(id).unwrap().top(),
                    moved,
                    "{id} on forward"
                );
            }
            if hide_window {
                send(cx, hide);
            } else {
                send(cx, |cx| show(cx, screen(Shown::Ready, 4)));
            }
            for ((tab, id), top) in panes.into_iter().zip(starts) {
                send(cx, |cx| show(cx, settings(tab, 5)));
                assert_eq!(
                    window.debug_bounds(id).unwrap().top(),
                    top,
                    "{id} after hide={hide_window}"
                );
            }
        }
    }

    #[gpui::test]
    fn returning_to_onboarding_starts_at_the_top(cx: &mut TestAppContext) {
        use gpui::{PlatformInput, ScrollDelta, ScrollEvent, point, px, size};
        use orthant_core::{
            languages::Lang,
            screens::{Shown, Tab},
        };

        setup(cx);
        let screen = |shown, showing| {
            Content::Screen(Box::new(crate::ui::screens::view(
                PlatformKind::Mac,
                Lang::En,
                Tab::General,
                |f| {
                    f.shown = shown;
                    f.showing = showing;
                    f.granted = false;
                },
            )))
        };
        send(cx, |cx| show(cx, screen(Shown::Permission, 1)));
        let mut window = VisualTestContext::from_window(cx.windows()[0], cx);
        window.simulate_resize(size(px(560.), px(130.)));
        frame(cx);
        for (shown, selector) in [
            (Shown::Permission, "permission-art"),
            (Shown::Ready, "ready-grid"),
        ] {
            for hide_window in [true, false] {
                send(cx, |cx| show(cx, screen(shown, 2)));
                let top = window.debug_bounds(selector).unwrap().top();
                window.update(|w, cx| {
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(260.), px(100.)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(-65.))),
                            ..Default::default()
                        }),
                        cx,
                    );
                });
                frame(cx);
                let moved = window.debug_bounds(selector).unwrap().top();
                assert!(moved < top, "{selector} did not scroll");
                send(cx, |cx| show(cx, screen(shown, 3)));
                assert_eq!(window.debug_bounds(selector).unwrap().top(), moved);
                if hide_window {
                    send(cx, hide);
                } else {
                    send(cx, |cx| show(cx, screen(Shown::Settings(Tab::About), 4)));
                }
                send(cx, |cx| show(cx, screen(shown, 5)));
                assert_eq!(window.debug_bounds(selector).unwrap().top(), top);
            }
        }
    }

    #[gpui::test]
    fn the_window_draws_the_requested_screen(cx: &mut TestAppContext) {
        use orthant_core::{
            languages::Lang,
            screens::{AboutView, SettingsView, Tab, TabView, UiEvent},
            strings::Strings,
        };
        let events = Rc::new(RefCell::new(Vec::new()));
        let out = events.clone();
        cx.set_global(Calls::default());
        cx.set_global(Theme::default());
        let strings = Strings {
            lang: Lang::En,
            app: "Orthant",
        };
        let tab = strings.settings_tab_general();
        let name = strings.settings_tab_label(&tab);
        let screen = WindowView {
            lang: Lang::En,
            showing: 1,
            screen: Screen::Settings(SettingsView {
                notice: None,
                tabs: vec![TabView {
                    tab: Tab::General,
                    text: tab,
                    name: name.clone(),
                    selected: false,
                }],
                pane: Pane::About(AboutView {
                    name: strings.app.to_owned(),
                    version: None,
                    tagline: strings.about_tagline(),
                }),
            }),
        };
        cx.update(|cx| {
            install(
                cx,
                Setup {
                    platform: PlatformKind::Mac,
                    options: |_| Some(WindowOptions::default()),
                    adopt: |window, cx| Some(Rc::new(Recorder(window.to_async(cx)))),
                },
                Rc::new(move |event, _| out.borrow_mut().push(event)),
            );
        });
        send(cx, |cx| show(cx, Content::Screen(Box::new(screen))));
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        view.simulate_accessibility_activation();
        assert!(tree(&mut view).contains(&name));
        let center = view.debug_bounds("general").unwrap().center();
        view.simulate_click(center, gpui::Modifiers::none());
        assert_eq!(events.take(), [UiEvent::Tab(Tab::General)]);
    }

    #[gpui::test]
    fn page_a_waits_for_the_windows_commit_before_leaving(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let calls = setup_for(cx, PlatformKind::Windows);
        cx.set_global(Theme {
            platform: PlatformKind::Windows,
            ..Theme::default()
        });
        let mut expected = String::new();
        for hide_window in [true, false] {
            send(cx, |cx| show(cx, Content::Dev(0)));
            let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
            view.simulate_input("a");
            expected.push('a');
            let field = view.update(|w, cx| {
                w.root::<Root>()
                    .unwrap()
                    .unwrap()
                    .read(cx)
                    .field
                    .clone()
                    .unwrap()
            });
            view.update(|w, cx| {
                field.update(cx, |f, cx| {
                    assert_eq!(f.text(), expected, "first key after opening");
                    f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                })
            });
            let before = calls.names();
            cx.update(|cx| {
                if hide_window {
                    hide(cx)
                } else {
                    show(cx, Content::Dev(1))
                }
            });
            cx.run_until_parked();
            assert_eq!(calls.names(), before, "premature hide or page switch");
            view.update(|w, cx| {
                field.update(cx, |f, cx| {
                    assert!(!f.accepts_text_input(w, cx));
                    assert!(f.marked_text_range(w, cx).is_some());
                    f.replace_text_in_range(None, "你", w, cx);
                })
            });
            frame(cx);
            expected.push('你');
            assert_eq!(
                view.update(|_, cx| field.read(cx).text().to_owned()),
                expected
            );
            assert_eq!(
                calls.names().last().unwrap(),
                if hide_window { "hide" } else { "forward" }
            );
        }
    }

    #[gpui::test]
    fn hiding_ends_a_composition(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler, Focusable};
        setup(cx);
        let mut view = page_a(cx);
        let field = view.update(|w, cx| w.root::<Root>().unwrap().unwrap().read(cx).field.clone());
        assert!(field.is_some(), "page A must own a field");
        let field = field.unwrap();
        view.simulate_input("a");
        assert_eq!(view.update(|_, cx| field.read(cx).text().to_owned()), "a");
        let mut expected = "a".to_owned();
        for hide_window in [true, false] {
            view.update(|w, cx| {
                field.update(cx, |f, cx| {
                    f.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                    assert!(f.marked_text_range(w, cx).is_some());
                })
            });
            if hide_window {
                send(cx, hide);
            } else {
                send(cx, |cx| update(cx, Content::Dev(1)));
            }
            frame(cx);
            view.update(|w, cx| {
                field.update(cx, |f, cx| {
                    assert!(f.marked_text_range(w, cx).is_none());
                    assert!(!f.focus_handle(cx).is_focused(w));
                })
            });
            expected.push_str("ni");
            send(cx, |cx| show(cx, Content::Dev(0)));
            view.simulate_input("a");
            expected.push('a');
            assert_eq!(
                view.update(|_, cx| field.read(cx).text().to_owned()),
                expected
            );
        }
    }

    #[gpui::test]
    fn a_show_stays_concealed_until_its_own_picture(cx: &mut TestAppContext) {
        let calls = setup(cx);
        assert!(cx.windows().is_empty());
        cx.update(|cx| show(cx, Content::Dev(0)));
        cx.run_until_parked();
        assert_eq!(calls.names(), ["conceal"]);
        frame(cx);
        assert_eq!(calls.names(), ["conceal", "reveal"]);
        let calls = calls.0.borrow();
        assert_eq!(calls[0].corners, 0);
        assert_eq!(calls[1].corners, 4);
        assert!(calls[1].focused);
    }

    #[test]
    fn a_draw_outside_a_frame_waits_for_the_deadline() {
        // Test mode draws dirty views immediately, like a key event arriving
        // before the platform has requested a frame. Withhold that request.
        for (platform, ms) in [(PlatformKind::Mac, 750), (PlatformKind::Windows, 250)] {
            let mut cx = TestAppContext::single();
            let calls = setup_for(&mut cx, platform);
            cx.update(|cx| show(cx, Content::Dev(0)));
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(ms - 1));
            cx.run_until_parked();
            assert_eq!(calls.names(), ["conceal"], "{platform:?}");
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            assert_eq!(calls.names(), ["conceal", "reveal"], "{platform:?}");
            frame(&cx);
            assert_eq!(calls.names(), ["conceal", "reveal"]);
            cx.quit();
        }
    }

    #[gpui::test]
    fn another_page_never_shows_the_old_picture(cx: &mut TestAppContext) {
        let calls = setup(cx);
        let _view = page_a(cx);
        send(cx, hide);
        send(cx, |cx| show(cx, Content::Dev(1)));
        assert_eq!(
            calls.names(),
            ["conceal", "reveal", "hide", "conceal", "reveal"]
        );
        let calls = calls.0.borrow();
        assert!(calls[4].tree.contains("Page B"));
        assert!(!calls[4].tree.contains("Page A"));
        assert_eq!(calls[4].corners, 4);
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    fn closing_hides_and_never_destroys(cx: &mut TestAppContext) {
        let calls = setup(cx);
        let mut view = page_a(cx);
        let before = cx.windows();
        assert!(!view.simulate_close());
        cx.run_until_parked();
        assert_eq!(calls.names(), ["conceal", "reveal", "hide"]);
        assert!(calls.0.borrow()[2].tree.contains("Page A"));
        assert_eq!(cx.windows(), before);
        assert!(!tree(&mut view).contains("Page A"));
    }

    #[gpui::test]
    fn a_fast_close_and_open_ends_open(cx: &mut TestAppContext) {
        let calls = setup(cx);
        send(cx, |cx| {
            show(cx, Content::Dev(0));
            hide(cx);
            show(cx, Content::Dev(1));
        });
        assert_eq!(calls.names(), ["conceal", "hide", "conceal", "reveal"]);
        assert_eq!(cx.windows().len(), 1);
        let mut view = VisualTestContext::from_window(cx.windows()[0], cx);
        view.simulate_accessibility_activation();
        assert!(tree(&mut view).contains("Page B"));
    }

    #[gpui::test]
    fn an_open_window_only_comes_forward(cx: &mut TestAppContext) {
        let calls = setup(cx);
        let mut view = page_a(cx);
        send(cx, |cx| show(cx, Content::Dev(1)));
        assert_eq!(calls.names(), ["conceal", "reveal", "forward"]);
        assert!(tree(&mut view).contains("Page B"));
        send(cx, |cx| update(cx, Content::Dev(0)));
        assert!(tree(&mut view).contains("Page A"));
        assert_eq!(calls.names(), ["conceal", "reveal", "forward"]);
    }

    #[gpui::test]
    fn native_calls_find_the_app_free(cx: &mut TestAppContext) {
        let calls = setup(cx);
        send(cx, |cx| show(cx, Content::Dev(0)));
        send(cx, |cx| {
            show(cx, Content::Dev(1));
            say(cx, "Hello".into());
            hide(cx);
        });
        assert_eq!(
            calls.names(),
            ["conceal", "reveal", "forward", "Hello", "hide"]
        );
    }

    #[gpui::test]
    fn a_sentence_waits_for_the_reveal(cx: &mut TestAppContext) {
        let calls = setup(cx);
        send(cx, |cx| {
            say(cx, "Too early".into());
            show(cx, Content::Dev(0));
            say(cx, "First".into());
            say(cx, "Second".into());
        });
        assert_eq!(calls.names(), ["conceal", "reveal", "First", "Second"]);
        calls.0.borrow_mut().clear();
        send(cx, |cx| {
            hide(cx);
            say(cx, "Hidden".into());
            show(cx, Content::Dev(1));
            say(cx, "Cancelled".into());
            hide(cx);
            show(cx, Content::Dev(0));
        });
        assert_eq!(
            calls.names(),
            ["hide", "conceal", "hide", "conceal", "reveal"]
        );
    }

    #[gpui::test]
    fn hidden_it_draws_nothing(cx: &mut TestAppContext) {
        let calls = setup(cx);
        send(cx, |cx| update(cx, Content::Dev(1)));
        assert!(cx.windows().is_empty());
        let mut view = page_a(cx);
        send(cx, hide);
        let frame = |view: &mut VisualTestContext| {
            let json: serde_json::Value = serde_json::from_str(&tree(view)).unwrap();
            json["frame"]["frame_number"].as_u64().unwrap()
        };
        let before = frame(&mut view);
        send(cx, |cx| update(cx, Content::Dev(1)));
        for _ in 0..625 {
            cx.executor().advance_clock(Duration::from_millis(16));
            view.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        assert_eq!(frame(&mut view), before);
        assert_eq!(calls.names(), ["conceal", "reveal", "hide"]);
    }

    #[gpui::test]
    fn a_theme_changed_while_hidden_is_drawn_on_the_next_show(cx: &mut TestAppContext) {
        use crate::ui::theme::{Appearance, MAC_DARK, MAC_LIGHT};
        use gpui::WindowVisibility;
        setup(cx);
        cx.set_global(Theme {
            platform: PlatformKind::Mac,
            tokens: MAC_LIGHT,
            ..Theme::default()
        });
        let mut view = page_a(cx);
        let draws = |view: &mut VisualTestContext, argb: u32| {
            view.update(|window, _| {
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background == color(argb).into())
            })
        };
        assert!(draws(&mut view, MAC_LIGHT.window_background));
        send(cx, hide);
        view.simulate_visibility_change(WindowVisibility::Hidden);
        cx.update(|cx| {
            let dark = Appearance {
                dark: true,
                accent: None,
                text_scale: 1.,
                reduce_motion: false,
            };
            crate::platform::apply_appearance(cx, dark);
            assert!(Theme::get(cx).dark);
        });
        cx.run_until_parked();
        view.simulate_visibility_change(WindowVisibility::Visible);
        send(cx, |cx| show(cx, Content::Dev(0)));
        assert!(draws(&mut view, MAC_DARK.window_background));
        assert!(!draws(&mut view, MAC_LIGHT.window_background));
    }

    #[test]
    fn only_page_a_shows_the_field() {
        assert!(Content::Dev(0).shows_field());
        assert!(!Content::Dev(1).shows_field());
        assert!(!Content::Dev(255).shows_field());
    }

    #[gpui::test]
    fn hiding_finishes_without_a_frame(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let calls = setup_for(cx, PlatformKind::Windows);
        cx.set_global(Theme {
            platform: PlatformKind::Windows,
            ..Theme::default()
        });
        let mut view = page_a(cx);
        let field = view.update(|w, cx| {
            let field = w
                .root::<Root>()
                .unwrap()
                .unwrap()
                .read(cx)
                .field
                .clone()
                .unwrap();
            field.update(cx, |f, cx| {
                f.replace_and_mark_text_in_range(None, "ni", None, w, cx)
            });
            field
        });
        cx.update(hide);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(249));
        cx.run_until_parked();
        assert_eq!(calls.names(), ["conceal", "reveal"]);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(calls.names(), ["conceal", "reveal", "hide"]);
        view.update(|w, cx| {
            field.update(cx, |f, cx| {
                assert!(f.marked_text_range(w, cx).is_none());
                assert!(f.accepts_text_input(w, cx));
                assert_eq!(f.text(), "ni");
            })
        });
        send(cx, |cx| show(cx, Content::Dev(0)));
        view.simulate_input("a");
        assert_eq!(view.update(|_, cx| field.read(cx).text().to_owned()), "nia");
    }

    #[gpui::test]
    fn a_content_press_moves_focus_after_the_final_replacement(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler, Modifiers, MouseButton, point, px};
        setup_for(cx, PlatformKind::Windows);
        cx.set_global(Theme {
            platform: PlatformKind::Windows,
            ..Theme::default()
        });
        let mut view = page_a(cx);
        let (field, root) = view.update(|w, cx| {
            let root = w.root::<Root>().unwrap().unwrap().read(cx);
            (root.field.clone().unwrap(), root.focus.clone())
        });
        let at = point(px(5.), px(5.));
        view.simulate_click(at, Modifiers::none());
        assert!(view.update(|w, _| root.is_focused(w)));
        view.update(|w, cx| {
            field.focus_handle(cx).focus(w, cx);
            field.update(cx, |f, cx| {
                f.replace_and_mark_text_in_range(None, "ni", None, w, cx)
            });
        });
        view.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        view.update(|w, cx| {
            assert!(field.focus_handle(cx).is_focused(w));
            field.update(cx, |f, cx| f.replace_text_in_range(None, "你", w, cx));
        });
        frame(cx);
        assert!(view.update(|w, _| root.is_focused(w)));
        assert_eq!(view.update(|_, cx| field.read(cx).text().to_owned()), "你");
    }

    #[gpui::test]
    fn the_root_leaves_the_name_field_and_its_menu_in_charge(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton};
        setup(cx);
        let mut view = page_a(cx);
        let (field, root) = view.update(|w, cx| {
            let root = w.root::<Root>().unwrap().unwrap().read(cx);
            (root.field.clone().unwrap(), root.focus.clone())
        });
        view.simulate_input("abc");
        assert!(view.update(|w, cx| field.focus_handle(cx).is_focused(w)));
        let at = view.debug_bounds("field").unwrap().center();
        view.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        view.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        assert!(tree(&mut view).contains("MenuItem"));
        view.simulate_keystrokes("tab");
        assert!(tree(&mut view).contains("MenuItem"));
        view.simulate_keystrokes("escape");
        assert!(!tree(&mut view).contains("MenuItem"));
        assert!(view.update(|w, cx| field.focus_handle(cx).is_focused(w)));
        view.simulate_input("d");
        assert!(view.update(|_, cx| field.read(cx).text().contains('d')));
        view.update(|w, cx| w.blur(cx));
        frame(cx);
        assert!(view.update(|w, _| root.is_focused(w)), "missing root focus");
    }
}
