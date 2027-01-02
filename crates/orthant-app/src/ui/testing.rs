//! Window tests use GPUI's test platform, including its simulated clock.
use gpui::{
    AccessibleAction, AnyElement, App, AppContext, Context, Global, HeadlessAppContext,
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, PlatformTextSystem, Render,
    SharedString, TestAppContext, TestDispatcher, VisualTestContext, Window, accesskit, div, point,
    px, size,
};
use orthant_core::screens::UiEvent;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

pub(crate) fn real_text() -> Arc<dyn PlatformTextSystem> {
    static SYSTEM: OnceLock<Arc<dyn PlatformTextSystem>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            {
                Arc::new(gpui_platform_apple::AppleTextSystem::new())
            }
            #[cfg(target_os = "windows")]
            {
                let platform = gpui_platform::current_platform(false);
                let text = platform.text_system();
                // Keep the thread-bound platform alive for the process. Only DirectWrite is shared.
                std::mem::forget(platform);
                text
            }
        })
        .clone()
}

pub(crate) enum Mouse {
    Down,
    Up,
    Move,
    RightDown,
}

#[derive(Default)]
pub(super) struct Paths(pub Vec<gpui::PathPaint>);
impl Global for Paths {}

pub(crate) struct TestWindow {
    cx: VisualTestContext,
    pressed: Option<MouseButton>,
}

impl TestWindow {
    pub fn open<V: Render>(
        (width, height): (f32, f32),
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> Self {
        let mut app =
            TestAppContext::build_with_text_system(TestDispatcher::new(0), None, real_text());
        app.set_global(super::theme::Theme::default());
        let window = app.open_window(size(px(width), px(height)), build);
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        cx.simulate_accessibility_activation();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        Self { cx, pressed: None }
    }

    pub fn update<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = self.cx.update(f);
        self.cx.run_until_parked();
        result
    }

    pub fn paths(&mut self) -> Vec<gpui::PathPaint> {
        self.update(|w, cx| {
            cx.set_global(Paths::default());
            w.refresh();
            w.draw(cx).clear(cx);
            cx.remove_global::<Paths>().0
        })
    }

    pub fn tree(&mut self) -> Node {
        let json = self
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("no accessibility tree");
        let mut tree: Tree = serde_json::from_str(&json).unwrap();
        Node::read(&tree.root, &mut tree.nodes)
    }

    /// If selectors repeat, GPUI keeps only the last match.
    pub fn bounds(&mut self, selector: &'static str) -> [f32; 4] {
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element matching {selector:?}"));
        [
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            bounds.size.height,
        ]
        .map(f32::from)
    }

    pub fn press(&mut self, keys: &str) {
        let os = self.cx.read(|cx| cx.platform_info().os);
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse_with_os(key, os).unwrap();
            self.cx.simulate_event(KeyUpEvent { keystroke });
        }
    }

    pub fn hold(&mut self, key: &str) {
        let os = self.cx.read(|cx| cx.platform_info().os);
        let keystroke = Keystroke::parse_with_os(key, os).unwrap();
        for is_held in [false, true, true] {
            self.cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            });
        }
        self.cx.simulate_event(KeyUpEvent { keystroke });
    }

    /// GPUI sends an empty key-down at each end and types spaces as " ", not "space".
    pub fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
    }

    pub fn mouse(&mut self, what: Mouse, at: (f32, f32)) {
        let position = point(px(at.0), px(at.1));
        let modifiers = Modifiers::none();
        match what {
            Mouse::Down | Mouse::RightDown => {
                let button = if matches!(what, Mouse::RightDown) {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                self.pressed = Some(button);
                self.cx.simulate_mouse_down(position, button, modifiers);
            }
            Mouse::Up => {
                let button = self.pressed.take().unwrap_or(MouseButton::Left);
                self.cx.simulate_mouse_up(position, button, modifiers);
            }
            Mouse::Move => self
                .cx
                .simulate_mouse_move(position, self.pressed, modifiers),
        }
    }

    pub fn click(&mut self, at: (f32, f32)) {
        self.mouse(Mouse::Down, at);
        self.mouse(Mouse::Up, at);
    }

    pub fn scale_factor(&mut self, scale: f32) {
        self.cx.simulate_scale_factor_change(scale);
        self.cx.run_until_parked();
    }

    /// GPUI resets the pointer to (0, 0), so move it again to test hover.
    pub fn resize(&mut self, (width, height): (f32, f32)) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
    }

    pub fn elapse_without_frame(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }

    pub fn visibility(&mut self, visibility: gpui::WindowVisibility) {
        self.cx.simulate_visibility_change(visibility);
        self.cx.run_until_parked();
    }

    pub fn deactivate(&mut self) {
        self.cx.deactivate_window();
        self.cx.run_until_parked();
    }

    pub fn wait(&mut self, mut time: Duration) {
        while !time.is_zero() {
            let step = time.min(Duration::from_millis(16));
            self.cx.executor().advance_clock(step);
            // Drain only queued callbacks. GPUI's test mode draws dirty windows on update.
            self.update(|window, cx| {
                if window.is_visible() {
                    window.simulate_next_frame(cx);
                }
            });
            time -= step;
        }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        self.cx.quit();
    }
}

// GPUI stores children by ID, in reading order, separately from the node's properties.
#[derive(Deserialize)]
struct Tree {
    root: String,
    nodes: HashMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    aria: Node,
    #[serde(default)]
    children: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Node {
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub value: String,
    #[serde(default, rename = "on_action")]
    pub actions: Vec<String>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub toggled: Option<String>,
    #[serde(rename = "numeric_value")]
    pub number: Option<f64>,
    #[serde(skip)]
    pub children: Vec<Node>,
}

impl Node {
    fn read(id: &str, nodes: &mut HashMap<String, Entry>) -> Self {
        let Entry { mut aria, children } = nodes
            .remove(id)
            .unwrap_or_else(|| panic!("missing node {id}"));
        aria.children = children
            .iter()
            .map(|child| Self::read(child, nodes))
            .collect();
        aria
    }

    fn visit<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        f(self);
        for child in &self.children {
            child.visit(f);
        }
    }

    pub fn find(&self, role: &str, label: &str) -> &Node {
        self.all(role)
            .into_iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("missing {role} {label:?} in {self:#?}"))
    }

    pub fn all(&self, role: &str) -> Vec<&Node> {
        let mut nodes = Vec::new();
        self.visit(&mut |node| {
            if node.role == role {
                nodes.push(node);
            }
        });
        nodes
    }

    pub fn texts(&self) -> Vec<String> {
        let mut texts = Vec::new();
        self.visit(&mut |node| {
            for text in [&node.label, &node.description, &node.value] {
                if !text.is_empty() {
                    texts.push(text.clone());
                }
            }
        });
        texts
    }
}

pub(crate) struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

pub(crate) fn picture<V: Render>(
    (width, height): (f32, f32),
    scale: f32,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Option<Picture> {
    if cfg!(target_os = "windows") {
        return None;
    }
    let mut cx = HeadlessAppContext::with_platform(
        real_text(),
        Arc::new(super::icons::Icons),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| cx.set_global(super::theme::Theme::default()));
    let window = match cx.open_window(size(px(width), px(height)), |window, cx| {
        cx.new(|cx| build(window, cx))
    }) {
        Ok(window) => window,
        Err(err) => {
            // GPUI 0.3 reports a missing Metal device as an untyped error.
            if cfg!(target_os = "macos")
                && err.root_cause().to_string() == "accessing a compatible Metal device"
            {
                return None;
            }
            panic!("Cannot open off-screen window: {err:#}");
        }
    };
    cx.simulate_window_scale_factor_change(window.into(), scale);
    cx.run_until_parked();
    let image = cx
        .capture_screenshot(window.into())
        .unwrap_or_else(|err| panic!("Cannot capture off-screen window: {err:#}"));
    Some(Picture {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

impl Picture {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        assert!(x < self.width && y < self.height);
        let offset = (y * self.width + x) as usize * 4;
        self.rgba[offset..offset + 4].try_into().unwrap()
    }

    pub fn save(&self, name: &str) {
        let Some(dir) = std::env::var_os("ORTHANT_PICTURES") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let stem = name.strip_suffix(".png").unwrap_or(name);
        let path = std::path::PathBuf::from(dir).join(format!("{stem}.png"));
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&self.rgba).unwrap();
        writer.finish().unwrap();
    }
}

// A rounded quad is split into masked strips. Keep its top strip once,
// and measure the full shape in the same points as TestWindow::bounds.
pub(crate) fn shapes(window: &Window) -> Vec<gpui::Quad> {
    window
        .painted_quads()
        .into_iter()
        .filter(|q| q.content_mask.bounds.origin == q.bounds.origin)
        .map(|mut q| {
            q.bounds = q.bounds.map(|p| p * (1. / window.scale_factor()));
            q
        })
        .collect()
}

// The test platform doesn't deliver reader actions or serialize every node property.
type Action = dyn Fn(Option<&accesskit::ActionData>, &mut Window, &mut App);

#[derive(Default)]
pub(super) struct Probe {
    actions: HashMap<(SharedString, AccessibleAction), Weak<Action>>,
    pub nodes: Rc<RefCell<HashMap<SharedString, accesskit::Node>>>,
    pub arrows: [Option<gpui::Hsla>; 2],
    pub labels: HashMap<SharedString, (Vec<gpui::TextRun>, gpui::TextLayout)>,
}
impl Global for Probe {}

pub(super) fn listen(
    cx: &mut App,
    label: SharedString,
    action: AccessibleAction,
    handler: impl Fn(Option<&accesskit::ActionData>, &mut Window, &mut App) + 'static,
) -> impl Fn(Option<&accesskit::ActionData>, &mut Window, &mut App) + 'static {
    let handler: Rc<Action> = Rc::new(handler);
    if cx.has_global::<Probe>() {
        cx.global_mut::<Probe>()
            .actions
            .insert((label, action), Rc::downgrade(&handler));
    }
    move |data, w, cx| handler(data, w, cx)
}

impl TestWindow {
    pub fn reader(
        &mut self,
        label: &str,
        action: AccessibleAction,
        data: Option<accesskit::ActionData>,
    ) {
        self.reader_actions(label, &[(action, data)]);
    }

    // Deliver a batch before GPUI can redraw between actions.
    pub fn reader_actions(
        &mut self,
        label: &str,
        actions: &[(AccessibleAction, Option<accesskit::ActionData>)],
    ) {
        self.update(|w, cx| {
            for (action, data) in actions {
                let handler = cx.global::<Probe>().actions[&(label.to_owned().into(), *action)]
                    .upgrade()
                    .expect("listener dropped");
                handler(data.as_ref(), w, cx);
            }
        });
    }

    pub fn cursor(&self) -> Option<gpui::CursorStyle> {
        self.cx.read(|cx| {
            serde_json::from_value(cx.debug_state()["windows"][0]["cursor_style"].clone()).unwrap()
        })
    }

    pub fn focus_label(&mut self) -> String {
        self.update(|w, _| {
            let json = w.debug_a11y_tree_json().unwrap();
            let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
            let id = tree["active_descendant_focus"]
                .as_str()
                .or_else(|| tree["gpui_focus"].as_str())
                .unwrap_or_default();
            tree["nodes"][id]["aria"]["label"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
    }
}

pub(super) type Events = Rc<RefCell<Vec<UiEvent>>>;

pub(super) fn control_page(
    top: f32,
    draw: impl Fn(super::Send) -> AnyElement + 'static,
) -> (TestWindow, Events) {
    use gpui::prelude::*;
    struct Page {
        root: gpui::FocusHandle,
        pane: gpui::Entity<super::ScrollArea>,
        content: Box<dyn Fn() -> AnyElement>,
    }
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.root)
                .on_key_down(super::traverse)
                .size_full()
                .child(super::ScrollArea::show(&self.pane, (self.content)()))
        }
    }
    let events = Events::default();
    let out = events.clone();
    let send: super::Send = Rc::new(move |event, _| out.borrow_mut().push(event));
    let window = TestWindow::open((360., 200.), move |w, cx| {
        let root = crate::window::root_focus(w, cx);
        root.focus(w, cx);
        cx.set_global(Probe::default());
        Page {
            root,
            pane: cx.new(|cx| super::ScrollArea::new("pane", cx)),
            content: Box::new(move || {
                div()
                    .h(px(440.))
                    .w_full()
                    .pt(px(top))
                    .flex()
                    .flex_col()
                    .items_start()
                    .child(draw(send.clone()))
                    .child(super::push_button("other", "Other", Rc::new(|_, _| {})))
                    .into_any_element()
            }),
        }
    });
    (window, events)
}

mod tests {
    use super::*;
    use gpui::{
        AccessibleAction, Empty, FocusHandle, FontRun, IntoElement, Role, div, font, prelude::*,
        px, rgb,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[test]
    fn text_has_real_widths() {
        let system = real_text();
        let font_id = system.font_id(&font(".SystemUIFont")).unwrap();
        let width = |text: &str| {
            let run = FontRun {
                len: text.len(),
                font_id,
            };
            system.layout_line(text, px(13.0), &[run]).width
        };
        let narrow = width("iiii");
        let wide = width("WWWW");
        assert!(narrow * 2.0 < wide, "{narrow:?} vs {wide:?}");
    }

    struct Button;

    impl Render for Button {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .debug_selector(|| "outer".into())
                .p(px(12.0))
                .child(
                    div()
                        .id("button")
                        .debug_selector(|| "button".into())
                        .w(px(100.0))
                        .h(px(20.0))
                        .role(Role::Button)
                        .aria_label("Press")
                        .aria_description("Details")
                        .aria_value("Two")
                        .aria_numeric_value(2.0)
                        .aria_selected(false)
                        .aria_expanded(true)
                        .aria_toggled(gpui::Toggled::Mixed)
                        .on_a11y_action(AccessibleAction::Click, |_, _, _| {}),
                )
                .child(div().id("other").role(Role::Button).aria_label("Other"))
        }
    }

    #[test]
    fn the_tree_reads_headlessly() {
        let mut window = TestWindow::open((200.0, 100.0), |_, _| Button);
        let tree = window.tree();
        let button = tree.find("Button", "Press");
        assert!(button.actions.iter().any(|action| action == "Click"));
        assert_eq!(button.selected, Some(false));
        assert_eq!(button.expanded, Some(true));
        assert_eq!(button.toggled.as_deref(), Some("Mixed"));
        assert_eq!(button.number, Some(2.0));
        assert_eq!(button.texts(), ["Press", "Details", "Two"]);
        let labels: Vec<_> = tree
            .all("Button")
            .into_iter()
            .map(|node| node.label.as_str())
            .collect();
        assert_eq!(labels, ["Press", "Other"]);
    }

    #[test]
    fn layout_is_exact() {
        let mut window = TestWindow::open((200.0, 100.0), |_, _| Button);
        assert_eq!(window.bounds("button"), [12.0, 12.0, 100.0, 20.0]);
        window.resize((180.0, 80.0));
        assert_eq!(window.bounds("outer"), [0.0, 0.0, 180.0, 80.0]);
    }

    #[derive(Default)]
    struct Counts {
        spaces: Cell<usize>,
        typed: Cell<usize>,
        clicks: Cell<usize>,
    }

    struct Target {
        focus: FocusHandle,
        counts: Rc<Counts>,
    }

    impl Render for Target {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let keys = self.counts.clone();
            let counts = self.counts.clone();
            div().size_full().child(
                div()
                    .id("target")
                    .size(px(40.0))
                    .track_focus(&self.focus)
                    .on_key_down(move |event, _, _| {
                        if event.keystroke.key == "space" {
                            keys.spaces.set(keys.spaces.get() + 1);
                        } else if event.keystroke.key_char.as_deref() == Some("字") {
                            keys.typed.set(keys.typed.get() + 1);
                        }
                    })
                    .on_click(move |_, _, _| counts.clicks.set(counts.clicks.get() + 1)),
            )
        }
    }

    #[test]
    fn opening_delivers_focus() {
        let focused = Rc::new(Cell::new(0));
        let observed = focused.clone();
        let _window = TestWindow::open((100.0, 100.0), move |window, cx| {
            let focus = cx.focus_handle();
            cx.on_focus(&focus, window, move |_, _, _| {
                observed.set(observed.get() + 1)
            })
            .detach();
            focus.focus(window, cx);
            Target {
                focus,
                counts: Rc::default(),
            }
        });
        assert_eq!(focused.get(), 1);
    }

    #[test]
    fn keys_and_clicks_arrive() {
        let counts = Rc::new(Counts::default());
        let observed = counts.clone();
        let mut window = TestWindow::open((100.0, 100.0), move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            Target {
                focus,
                counts: observed,
            }
        });
        window.press("space");
        assert_eq!(counts.spaces.get(), 1);
        assert_eq!(counts.clicks.replace(0), 1);
        window.press("enter space");
        assert_eq!(counts.clicks.replace(0), 2);
        window.type_text("字");
        assert_eq!(counts.typed.get(), 1);
        window.mouse(Mouse::Move, (20.0, 20.0));
        window.mouse(Mouse::RightDown, (20.0, 20.0));
        window.mouse(Mouse::Up, (20.0, 20.0));
        assert_eq!(counts.clicks.get(), 0);
        window.click((20.0, 20.0));
        assert_eq!(counts.clicks.get(), 1);
        window.click((41.0, 20.0));
        assert_eq!(counts.clicks.get(), 1);
    }

    #[test]
    fn wait_animates_then_leaves_a_hidden_window_idle() {
        use gpui::{Animation, AnimationExt};
        struct Frames(Rc<Cell<usize>>);
        impl Render for Frames {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                div().size_full().child(
                    div()
                        .debug_selector(|| "bar".into())
                        .h(px(10.0))
                        .with_animation(
                            "grow",
                            Animation::new(Duration::from_millis(300)),
                            |bar, progress| bar.w(px(100.0 * progress)),
                        ),
                )
            }
        }

        let draws = Rc::new(Cell::new(0));
        let observed = draws.clone();
        let mut window = TestWindow::open((100.0, 100.0), move |_, _| Frames(observed));
        window.wait(Duration::from_millis(300));
        assert_eq!(window.bounds("bar")[2], 100.0);
        window
            .cx
            .simulate_visibility_change(gpui::WindowVisibility::Hidden);
        let before = draws.get();
        window.wait(Duration::from_secs(10));
        assert_eq!(draws.get(), before);
    }

    #[test]
    fn wait_delivers_requested_frames() {
        let mut window = TestWindow::open((100.0, 100.0), |_, _| Empty);
        let times = Rc::new(RefCell::new(Vec::new()));
        let recorded = times.clone();
        window.update(|window, cx| {
            let start = cx.background_executor().now();
            window.on_next_frame(move |window, cx| {
                recorded
                    .borrow_mut()
                    .push(cx.background_executor().now() - start);
                window.on_next_frame(move |_, cx| {
                    recorded
                        .borrow_mut()
                        .push(cx.background_executor().now() - start);
                });
            });
        });
        window.wait(Duration::from_millis(17));
        assert_eq!(
            *times.borrow(),
            [Duration::from_millis(16), Duration::from_millis(17)]
        );
    }

    #[test]
    fn time_is_the_tests() {
        let fired = Rc::new(Cell::new(false));
        let flag = fired.clone();
        let mut window = TestWindow::open((100.0, 100.0), move |_, cx| {
            let timer = cx.background_executor().timer(Duration::from_millis(500));
            cx.spawn(async move |_, _| {
                timer.await;
                flag.set(true);
            })
            .detach();
            Empty
        });
        window.wait(Duration::from_millis(499));
        assert!(!fired.get());
        window.wait(Duration::from_millis(1));
        assert!(fired.get());
    }

    struct Swatch;

    impl Render for Swatch {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(rgb(0xffffff))
                .child(div().size(px(10.0)).bg(rgb(0xff0000)))
        }
    }

    #[test]
    fn a_picture_has_the_drawn_colour() {
        let image = picture((20.0, 20.0), 2.0, |_, _| Swatch);
        if cfg!(target_os = "windows") {
            assert!(image.is_none());
            return;
        }
        let image = image.expect("off-screen rendering should be available");
        assert_eq!(image.pixel(10, 10), [255, 0, 0, 255]);
        assert_eq!(image.pixel(30, 30), [255; 4]);
        image.save("swatch");

        let image = picture((30.0, 20.0), 1.0, |_, _| Swatch)
            .expect("off-screen rendering should be available at 1x");
        assert_eq!((image.width, image.height), (30, 20));
    }
}
