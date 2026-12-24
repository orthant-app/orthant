//! One display's panel, drawn after Orthant's `lib/overlay/grid_overlay.dart`
//! (`GridOverlayState.build` and `_GridPainter`), in plain GPUI with no kit
//! and no `Root`. Line numbers below are that file's.
//!
//! The root holds, in paint order: a near-clear fill over the whole panel; the
//! dimmable stack (true-scale preview, card, chip, cells), at
//! opacity 0.4 when inactive (:446); on the active panel only, the grid's
//! accessibility group over the cells (`super::a11y`), which paints
//! nothing; and last, the frame canvas, which stamps the speed gate's
//! `cpu-frame` and `submitted` from its paint closure (`orthant_core::timing`) and
//! registers the panel's mouse listeners.

use super::a11y::{self, GridFacts, GridNode, LiveRegion, Words};
use super::input::{PanelInput, Step};
use super::{PanelOpen, SharedSession};
use crate::log;
use crate::platform::NativeEvent;
use gpui::{
    AccessibleAction, App, Bounds, BoxShadow, Context, DispatchPhase, Entity, FontWeight, Global,
    Hsla, Image, ImageFormat, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, Render, RenderImage, Rgba,
    Role, StatefulInteractiveElement, Styled, StyledImage, StyledText, Subscription, Window,
    accesskit, canvas, div, fill, img, point, px, quad, size,
};
use orthant_core::identity::PlatformKind;
use orthant_core::languages::Lang;
use orthant_core::session::{DisplayId, PanelState};
use orthant_core::timing::{self, PanelStamps};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// The chip's icon: a fixed PNG, since no app's icon is captured (Orthant's
/// 32-pixel app icon, `macos/Runner/Assets.xcassets`).
const CHIP_PNG: &[u8] = include_bytes!("../../assets/chip.png");

/// Every panel of a session observes one of these; notifying it redraws
/// them all.
pub struct Notifier;

struct ChipIcon(Option<Arc<RenderImage>>);
impl Global for ChipIcon {}

/// Decodes the chip's icon once, so no summon decodes it.
pub fn init(cx: &mut App) {
    let image = Image::from_bytes(ImageFormat::Png, CHIP_PNG.to_vec());
    let decoded = image.to_image_data(cx.svg_renderer());
    if let Err(error) = &decoded {
        log::line("overlay icon: failed", &[("error", error.to_string())]);
    }
    cx.set_global(ChipIcon(decoded.ok()));
}

fn timing_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ORTHANT_TIMING").is_ok_and(|v| v == "1"))
}

/// Only a fresh window paints synchronously inside GPUI's own open task.
/// A replacement root paints for the first time on a real frame request.
fn opening(first_present: bool, stamps: &PanelStamps) -> bool {
    !first_present && stamps.paints() == 0
}

/// A colour from its 24-bit hex and an alpha, as Flutter's
/// `Color(0xFF......).withValues(alpha: a)`.
fn color(hex: u32, alpha: f32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

const WHITE: u32 = 0xFF_FFFF;

fn bounds(x: f64, y: f64, w: f64, h: f64) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(w as f32), px(h as f32)),
    }
}

/// Whether GPUI's window-hover flag can enter a panel here
/// (`input::hover_entered`): Windows only.
const WINDOWS: bool = cfg!(target_os = "windows");

/// One display's panel.
pub struct PanelView {
    session: orthant_core::session::SessionId,
    display: DisplayId,
    shared: SharedSession,
    notifier: Entity<Notifier>,
    events: async_channel::Sender<NativeEvent>,
    stamps: Rc<RefCell<PanelStamps>>,
    input: Rc<PanelInput>,
    icon: Option<Arc<RenderImage>>,
    /// The captured window's app (`PanelOpen::app_name`): the chip and the
    /// grid's label name it.
    app_name: String,
    /// Whether this panel's accessibility tree was being built at its last
    /// render, as GPUI says (`Window::is_a11y_active`): logged when it changes.
    a11y_active: bool,
    /// Signal the pending resident open after its fresh frame is submitted.
    first_present: Option<async_channel::Sender<()>>,
    _observing: Subscription,
}

impl PanelView {
    #[cfg(test)]
    pub(super) fn text_scale(&self) -> f64 {
        self.shared.borrow().text_scale()
    }

    pub fn new(
        open: &PanelOpen,
        notifier: Entity<Notifier>,
        events: async_channel::Sender<NativeEvent>,
        cx: &mut Context<Self>,
    ) -> PanelView {
        let observing = cx.observe(&notifier, |_, _, cx| cx.notify());
        let icon = cx.try_global::<ChipIcon>().and_then(|c| c.0.clone());
        PanelView {
            session: open.session,
            display: open.display.id,
            shared: open.shared.clone(),
            notifier,
            events,
            // The lines name the panel as the summon found it (`open.active`),
            // as `overlay summon:` does.
            stamps: Rc::new(RefCell::new(PanelStamps::for_panel(
                open.press,
                open.display.id,
                open.active,
            ))),
            input: Rc::new(PanelInput::new(
                open.session,
                open.display.id,
                open.shared.clone(),
            )),
            icon,
            app_name: open.app_name.clone(),
            a11y_active: false,
            first_present: None,
            _observing: observing,
        }
    }

    /// Signals once, when GPUI has presented this view's first frame.
    #[cfg(any(target_os = "windows", test))]
    pub fn on_first_present(mut self, signal: async_channel::Sender<()>) -> PanelView {
        self.first_present = Some(signal);
        self
    }
}

/// What the view's listeners share: the panel's pointer state and where its
/// steps go.
struct Listener {
    input: Rc<PanelInput>,
    session: orthant_core::session::SessionId,
    notifier: Entity<Notifier>,
    events: async_channel::Sender<NativeEvent>,
}

impl Listener {
    fn act(&self, step: Step, cx: &mut App) {
        if let Some(event) = step.send {
            let _ = self.events.try_send(NativeEvent::Overlay {
                session: self.session,
                event,
            });
        }
        if step.redraw {
            self.notifier.update(cx, |_, cx| cx.notify());
        }
    }
}

/// The button a GPUI event really was. GPUI reports a Control-held left press
/// on macOS, and its release while Control is still held, as the right
/// button (gpui_platform_macos 0.3.0 `window.rs:3174-3220`); AppKit's own event
/// says left.
fn real_button(gpui: MouseButton) -> MouseButton {
    if gpui == MouseButton::Right && crate::platform::native_left_mouse() {
        MouseButton::Left
    } else {
        gpui
    }
}

impl PanelView {
    fn listener(&self) -> Rc<Listener> {
        Rc::new(Listener {
            input: self.input.clone(),
            session: self.session,
            notifier: self.notifier.clone(),
            events: self.events.clone(),
        })
    }

    /// The canvas painted last in the root: the speed stamps and the mouse
    /// listeners. Its paint closure runs at the end of each paint of the
    /// panel, so its first run is the first draw's paint finishing.
    fn frame_canvas(&self) -> impl IntoElement {
        let stamps = self.stamps.clone();
        let display = self.display;
        let listener = self.listener();
        let session = self.session;
        let first_present = self.first_present.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                let in_open = opening(first_present.is_some(), &stamps.borrow());
                let step = stamps.borrow_mut().on_paint(timing::now_ns(), in_open);
                if let Some(ms) = step.cpu_frame_ms
                    && timing_enabled()
                {
                    log::line(&stamps.borrow().first_frame_line(ms), &[]);
                }
                if step.arm_submitted {
                    // Runs when this draw's update finishes, after GPUI's
                    // frame request has called `present` (window.rs:2372-2374,
                    // then App::finish_update).
                    let stamps = stamps.clone();
                    window.defer(cx, move |_, _| {
                        let ms = stamps.borrow_mut().on_flushed(timing::now_ns());
                        if ms.is_some()
                            && let Some(signal) = &first_present
                        {
                            let _ = signal.try_send(());
                        }
                        if let Some(ms) = ms
                            && timing_enabled()
                        {
                            log::line(&stamps.borrow().presented_line(ms), &[]);
                            let provenance = stamps.borrow().provenance();
                            log::line(
                                "timing: submitted",
                                &timing::submitted_fields(session, display, provenance),
                            );
                        }
                    });
                }
                if step.request_draw {
                    // `open_window`'s own draw is presented later without a
                    // paint, so nothing could stamp its present: draw once
                    // more, from a frame request, which presents what it paints.
                    window.defer(cx, |window, _| window.refresh());
                }
                let local =
                    |p: gpui::Point<Pixels>| (f64::from(p.x.as_f32()), f64::from(p.y.as_f32()));
                // On Windows, GPUI's window-hover flag going true is the
                // pointer entering: GPUI dispatches no move for a return to
                // the pixel the pointer left from (`input::hover_entered`;
                // register: HOVER_EDGE_ENTRY). Its change redraws the panel,
                // so every paint reads it, at the window's last pointer
                // position; the redraw it asks for waits for this draw.
                if WINDOWS {
                    let at = local(window.mouse_position());
                    let step = listener.input.window_hover(
                        window.is_window_hovered(),
                        WINDOWS,
                        at,
                        &mut log::Stdout,
                    );
                    if step != Step::default() {
                        let on_hover = listener.clone();
                        window.defer(cx, move |_, cx| on_hover.act(step, cx));
                    }
                }
                let on_down = listener.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        let at = local(e.position);
                        // And before a press, in case no paint came between:
                        // Flutter re-adds the pointer before the down, so the
                        // entry comes first. A press with no move before it
                        // leaves the flag false, and is ignored as before.
                        if WINDOWS {
                            let step = on_down.input.window_hover(
                                window.is_window_hovered(),
                                WINDOWS,
                                at,
                                &mut log::Stdout,
                            );
                            on_down.act(step, cx);
                        }
                        let step = on_down.input.down(
                            e.button,
                            real_button(e.button),
                            at,
                            &mut log::Stdout,
                        );
                        on_down.act(step, cx);
                    }
                });
                let on_move = listener.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let step = on_move.input.moved(
                            e.pressed_button.is_some(),
                            local(e.position),
                            &mut log::Stdout,
                        );
                        on_move.act(step, cx);
                    }
                });
                let on_up = listener.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let step = on_up.input.up(real_button(e.button));
                        on_up.act(step, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

/// The cells (`_GridPainter.paint`, :580-620), painted into `b`, the cell
/// area's bounds.
fn paint_cells(b: Bounds<Pixels>, state: &PanelState, cols: u32, rows: u32, window: &mut Window) {
    let (x0, y0) = (
        f64::from(b.origin.x.as_f32()),
        f64::from(b.origin.y.as_f32()),
    );
    let (w, h) = (
        f64::from(b.size.width.as_f32()),
        f64::from(b.size.height.as_f32()),
    );
    let cell_w = w / f64::from(cols);
    let cell_h = h / f64::from(rows);
    // The cell area's own tint, white at 0.06, radius 4 (:586-588).
    window.paint_quad(fill(b, color(WHITE, 0.06)).corner_radii(px(4.)));
    if let Some(k) = state.block {
        let r = bounds(
            x0 + f64::from(k.c0) * cell_w,
            y0 + f64::from(k.r0) * cell_h,
            f64::from(k.c1 - k.c0 + 1) * cell_w,
            f64::from(k.r1 - k.r0 + 1) * cell_h,
        );
        if state.dragging {
            // A press: cyan at 0.34 with a 1.5 cyan stroke (:597-603). The
            // stroke is centred on the edge in Flutter; a GPUI border is
            // inside it, so the rect grows by half the stroke.
            window.paint_quad(fill(r, color(0x00_E5FF, 0.34)));
            let half = 0.75;
            let outer = bounds(
                f64::from(r.origin.x.as_f32()) - half,
                f64::from(r.origin.y.as_f32()) - half,
                f64::from(r.size.width.as_f32()) + 2.0 * half,
                f64::from(r.size.height.as_f32()) + 2.0 * half,
            );
            window.paint_quad(quad(
                outer,
                px(0.),
                gpui::transparent_black(),
                px(1.5),
                color(0x00_E5FF, 1.0),
                Default::default(),
            ));
        } else {
            // A hover: white at 0.14, no border (:609).
            window.paint_quad(fill(r, color(WHITE, 0.14)));
        }
    }
    // Grid lines, white at 0.24, 1 wide, centred on each division (:613-620).
    let line = color(WHITE, 0.24);
    for c in 1..cols {
        let x = x0 + f64::from(c) * cell_w;
        window.paint_quad(fill(bounds(x - 0.5, y0, 1.0, h), line));
    }
    for r in 1..rows {
        let y = y0 + f64::from(r) * cell_h;
        window.paint_quad(fill(bounds(x0, y - 0.5, w, 1.0), line));
    }
}

fn hsla(c: Rgba) -> Hsla {
    c.into()
}

impl PanelView {
    /// The grid's accessibility group over the cell area (`_accessibleGrid`):
    /// `node`, mapped onto GPUI. It paints nothing and takes no pointer event,
    /// as Flutter's semantics boxes add no handlers: each button answers only
    /// AccessKit's `Click` (`on_a11y_action`, not `on_click`, which would also
    /// take real clicks on the cells). What GPUI has no setter for is written
    /// through `a11y_synthetic_children` to the node itself
    /// (`A11ySubtreeBuilder::parent_node`): the disabled state, and, as a
    /// synthetic child, the live region that speaks a selection change.
    ///
    /// A disabled button keeps a listener, which reports the press as one on a
    /// disabled button (the controller ignores it): without one, GPUI's
    /// fallback for an unmatched `Click` (gpui 0.3.0 window.rs:8091-8109) would
    /// send a synthetic mouse press to the node's centre, on the cells. Its
    /// `Click` is then taken off the node's advertised actions in the same
    /// closure that marks it disabled, which runs after GPUI writes them, so
    /// a screen reader is never offered it.
    fn a11y_group(
        &self,
        node: GridNode,
        cells: orthant_core::geometry::WinRect,
    ) -> impl IntoElement {
        let mut group = div()
            .id("a11y-grid")
            .role(Role::Group)
            .aria_label(node.label)
            .aria_value(node.value)
            .aria_selected(node.selected)
            .aria_description(node.description)
            .absolute()
            .left(px(cells.x as f32))
            .top(px(cells.y as f32))
            .w(px(cells.width as f32))
            .h(px(cells.height as f32))
            .flex()
            .flex_col();
        for (i, button) in node.buttons.into_iter().enumerate() {
            let events = self.events.clone();
            let (session, display, action, enabled) =
                (self.session, self.display, button.action, button.enabled);
            let mut b = div()
                .id(("a11y-button", i))
                .role(Role::Button)
                .aria_label(button.label)
                .w_full()
                .flex_1()
                .on_a11y_action(AccessibleAction::Click, move |_, _, _| {
                    let _ = events.try_send(NativeEvent::A11y {
                        session,
                        display,
                        action,
                        enabled,
                    });
                });
            if !enabled {
                b = b.a11y_synthetic_children(|builder| {
                    let node = builder.parent_node();
                    node.set_disabled();
                    node.remove_action(AccessibleAction::Click);
                });
            }
            group = group.child(b);
        }
        if let Some(LiveRegion { seq, text }) = node.live {
            group = group.a11y_synthetic_children(move |builder| {
                // A Label's value is what AccessKit announces: as its value on
                // macOS (an announcement request), as its name on Windows
                // (a live-region change). A new seq is a new node, so it is
                // announced as added.
                let id = builder.synthetic_node_id(("announce", seq));
                let mut live = accesskit::Node::new(Role::Label);
                live.set_value(text);
                live.set_live(accesskit::Live::Assertive);
                builder.push_child(id, live);
            });
        }
        group
    }

    /// One line of text as a screen reader reads it (a `Label` whose value is
    /// the text), over where it is drawn.
    fn a11y_text(
        id: &'static str,
        text: String,
        r: orthant_core::geometry::WinRect,
    ) -> impl IntoElement {
        div()
            .id(id)
            .role(Role::Label)
            .aria_value(text)
            .absolute()
            .left(px(r.x as f32))
            .top(px(r.y as f32))
            .w(px(r.width as f32))
            .h(px(r.height as f32))
    }
}

fn app_name_strip(
    strip: gpui::Div,
    icon: Option<&Arc<RenderImage>>,
    text: StyledText,
    text_scale: f64,
    lang: Lang,
) -> gpui::Div {
    let mut strip = strip
        .font(crate::ui::text::font(
            PlatformKind::current(),
            lang,
            FontWeight::SEMIBOLD,
        ))
        .flex()
        .flex_row()
        .items_center();
    if let Some(icon) = icon {
        strip = strip
            .child(
                img(icon.clone())
                    .w(px(16.))
                    .h(px(16.))
                    .flex_shrink_0()
                    .object_fit(ObjectFit::Contain),
            )
            .child(div().w(px(7.)).flex_shrink_0());
    }
    let font_size = 12.0 * text_scale;
    // The line can be taller than the strip. Let it overhang evenly.
    strip.child(
        div()
            .min_w(px(0.))
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(font_size as f32))
            .line_height(px((font_size * 1.43).round() as f32))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(WHITE, 1.0))
            .child(text),
    )
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (state, grid, target, spoken, strings, text_scale) = {
            let s = self.shared.borrow();
            (
                s.panel(self.display),
                s.grid(),
                s.target_of(self.display),
                s.spoken(),
                s.strings(),
                s.text_scale(),
            )
        };
        // Whether an assistive client has this panel's tree: never logged for
        // a panel whose tree never activated.
        let a11y_active = window.is_a11y_active();
        if a11y_active != self.a11y_active {
            self.a11y_active = a11y_active;
            log::line(
                "overlay a11y:",
                &[
                    ("id", self.session.to_string()),
                    ("display", self.display.0.to_string()),
                    ("active", a11y_active.to_string()),
                ],
            );
        }
        // Fully clear outside the card, as Orthant's panel is
        // (OverlayPanel.swift:68-70). Whether a press there reaches the panel
        // is the window's business, set up as Orthant's is
        // (`clear-background` on macOS; on Windows a non-layered window takes
        // every press in its rect).
        let root = div().size_full().relative();
        let Some(state) = state else {
            return root.child(self.frame_canvas());
        };
        let l = state.layout;
        let at = |r: orthant_core::geometry::WinRect| {
            div()
                .absolute()
                .left(px(r.x as f32))
                .top(px(r.y as f32))
                .w(px(r.width as f32))
                .h(px(r.height as f32))
        };
        let mut stack = div()
            .absolute()
            .size_full()
            .opacity(if state.active { 1.0 } else { 0.4 });
        if let Some(p) = state.preview {
            // The true-scale preview: a filled tint, not an outline (:464-473).
            stack = stack.child(
                at(p)
                    .bg(color(0x8C_CDFF, 0.34))
                    .border_1()
                    .border_color(color(0xBE_E6FF, 0.75))
                    .rounded(px(4.)),
            );
        }
        // The card: plain alpha, no vibrancy, with its drop shadow (:484-499).
        stack = stack.child(
            at(l.card)
                .bg(color(0x18_181C, 0.80))
                .border_1()
                .border_color(color(WHITE, 0.20))
                .rounded(px(10.))
                .shadow(vec![BoxShadow {
                    color: hsla(color(0, 0.5)),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(30.),
                    spread_radius: px(0.),
                    inset: false,
                }]),
        );
        // The chip: the app's icon at 16 by 16, contained, 7 from its name,
        // in white 12 point semibold, ellipsized (:521-545).
        stack = stack.child(app_name_strip(
            at(l.chip),
            self.icon.as_ref(),
            StyledText::new(self.app_name.clone()),
            text_scale,
            strings.lang,
        ));
        let (cols, rows) = grid;
        stack = stack.child(
            at(l.cells).child(
                canvas(
                    |_, _, _| (),
                    move |b, (), window, _| paint_cells(b, &state, cols, rows, window),
                )
                .size_full(),
            ),
        );
        let spoken = spoken.map(|(seq, text)| LiveRegion { seq, text });
        let facts = GridFacts {
            app: &self.app_name,
            grid,
            words: Words::current(),
            strings,
            a11y_active,
        };
        let tree = a11y::grid_node(&state, target.map(|c| c.rect), &facts, spoken);
        let root = root.child(stack);
        let root = match tree {
            Some(node) => {
                let chip = node.chip.clone();
                root.child(Self::a11y_text("a11y-chip", chip, l.chip))
                    .child(self.a11y_group(node, l.cells))
            }
            None => root,
        };
        root.child(self.frame_canvas())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;

    #[test]
    fn colours_are_flutters() {
        let c = color(0x18_181C, 0.80);
        assert_eq!(
            (c.r, c.g, c.b, c.a),
            (24.0 / 255.0, 24.0 / 255.0, 28.0 / 255.0, 0.80)
        );
        assert_eq!(color(0x00_E5FF, 1.0).g, 229.0 / 255.0);
    }

    #[test]
    fn opening_marks_only_its_own_call() {
        let mut stamps = PanelStamps::new(timing::Press::now());
        assert!(opening(false, &stamps));
        assert!(!opening(true, &stamps), "resident replacement");
        stamps.on_paint(1, true);
        assert!(!opening(false, &stamps), "cleared after");
        let nested = PanelStamps::new(timing::Press::now());
        assert!(opening(false, &nested));
        assert!(!opening(false, &stamps));
    }

    #[test]
    fn the_chip_icon_is_a_png() {
        assert_eq!(&CHIP_PNG[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn the_app_name_follows_the_text_size() {
        use crate::ui::testing::TestWindow;
        struct Name {
            layout: Rc<RefCell<Option<gpui::TextLayout>>>,
            scale: f64,
            height: f32,
        }
        impl Render for Name {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let text = StyledText::new("An app name so long it cannot fit within the strip");
                *self.layout.borrow_mut() = Some(text.layout().clone());
                let icon = cx.global::<ChipIcon>().0.as_ref().expect("decoded icon");
                app_name_strip(
                    div().w(px(100.)).h(px(self.height)),
                    Some(icon),
                    text,
                    self.scale,
                    Lang::En,
                )
            }
        }
        for (scale, height, font_size, line_height) in [(2.25, 36., 27., 39.), (1.0, 16., 12., 17.)]
        {
            let layout = Rc::new(RefCell::new(None));
            let observed = layout.clone();
            let _window = TestWindow::open((100., 60.), move |_, cx| {
                init(cx);
                Name {
                    layout: observed,
                    scale,
                    height,
                }
            });
            let layout = layout.borrow();
            let layout = layout.as_ref().unwrap();
            assert_eq!(layout.line_layouts()[0].font_size(), px(font_size));
            assert_eq!(layout.line_height(), px(line_height));
            assert!(layout.text().ends_with('…'), "{}", layout.text());
            assert_eq!(layout.bounds().origin.x, px(23.));
            assert!(layout.bounds().size.width <= px(77.));
            assert_eq!(
                layout.bounds().origin.y + layout.bounds().size.height / 2.,
                px(height / 2.)
            );
        }
    }

    #[test]
    fn the_app_name_asks_for_the_language_font() {
        let mut strip = app_name_strip(div(), None, StyledText::new("記事本"), 1., Lang::ZhHant);
        let style = strip.text_style();
        let (family, fallback) = match PlatformKind::current() {
            PlatformKind::Mac => (".SystemUIFont", "PingFang TC"),
            PlatformKind::Windows => ("Segoe UI", "Microsoft JhengHei UI"),
        };
        assert_eq!(style.font_family.as_deref(), Some(family));
        assert_eq!(
            style.font_fallbacks.as_ref().map(|f| f.fallback_list()),
            Some([fallback.to_owned()].as_slice())
        );
    }

    #[test]
    fn a_traditional_chinese_summon_describes_the_first_frame_in_chinese() {
        use crate::platform::{DisplayInfo, Rect};
        use crate::ui::testing::TestWindow;
        use orthant_core::{
            controller::session_display,
            languages::Lang,
            session::{Session, SessionId},
            strings::{Strings, testing::english_left},
        };
        let strings = Strings {
            lang: Lang::ZhHant,
            app: "Orthant",
        };
        let bounds = Rect {
            x: 0.,
            y: 0.,
            w: 1440.,
            h: 900.,
        };
        let display = DisplayInfo {
            id: DisplayId(1),
            frame: bounds,
            visible: bounds,
            scale: 1.,
        };
        let shared = Rc::new(RefCell::new(
            Session::new(SessionId(1), vec![session_display(&display)], display.id)
                .with_words(strings, 1.0),
        ));
        let open = PanelOpen {
            session: SessionId(1),
            display,
            shared,
            press: timing::Press::now(),
            active: true,
            app_name: "記事本".into(),
        };
        let mut window = TestWindow::open((1440., 900.), move |_, cx| {
            let notifier = cx.new(|_| Notifier);
            let (events, _) = async_channel::unbounded();
            PanelView::new(&open, notifier, events, cx)
        });
        let tree = window.tree();
        let label = strings.overlay_grid_label(
            "記事本",
            &strings.overlay_columns(6),
            &strings.overlay_rows(6),
        );
        assert!(tree.texts().contains(&label), "{:?}", tree.texts());
        for text in tree.texts() {
            assert!(english_left(&text, "記事本").is_empty(), "{text}");
        }
        assert!(tree.texts().contains(&"記事本".into()));
    }
}
