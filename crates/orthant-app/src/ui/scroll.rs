use super::{
    theme::{Theme, color},
    tooltip::{pointer_inside, track_pointer},
};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderOnce, ScrollHandle, Task, Window,
    canvas, div, fill, point, prelude::*, px, size,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) struct ScrollArea {
    id: &'static str,
    scroll: ScrollHandle,
    last: Cell<Pixels>,
    over_track: Cell<bool>,
    held: Cell<bool>,
    fade: RefCell<Option<Fade>>,
    grab: Cell<Option<Pixels>>,
}

const WAIT: Duration = Duration::from_millis(600);

struct Fade {
    start: Rc<Cell<Option<Instant>>>,
    _wake: Task<()>,
}

fn wait_for_fade(timer: Task<()>, window: &Window, cx: &App) -> Fade {
    let start = Rc::new(Cell::new(None));
    let fired = start.clone();
    let wake = window.spawn(cx, async move |cx| {
        timer.await;
        let _ = cx.update(|window, cx| {
            // A relative timer can finish just before the predicted deadline.
            fired.set(Some(cx.background_executor().now()));
            window.refresh();
        });
    });
    Fade { start, _wake: wake }
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
impl ScrollArea {
    pub fn new(id: &'static str, _: &mut Context<Self>) -> Self {
        Self {
            id,
            scroll: ScrollHandle::new(),
            last: Cell::default(),
            over_track: Cell::default(),
            held: Cell::default(),
            fade: RefCell::default(),
            grab: Cell::default(),
        }
    }

    pub fn show(this: &Entity<Self>, child: AnyElement) -> AnyElement {
        Pane(this.clone(), child).into_any_element()
    }

    pub(super) fn offset(&self) -> Pixels {
        self.scroll.offset().y
    }

    fn move_to(&self, y: Pixels) -> bool {
        let y = y.clamp(-self.scroll.max_offset().y, px(0.));
        if y != self.scroll.offset().y {
            self.scroll.set_offset(point(px(0.), y));
            true
        } else {
            false
        }
    }

    fn reveal(&self, target: Bounds<Pixels>, window: &Window) {
        let bounds = self.scroll.bounds();
        let delta = (bounds.top() - target.top()).max(px(0.))
            + (bounds.bottom() - target.bottom()).min(px(0.));
        if self.move_to(self.scroll.offset().y + delta) {
            window.request_animation_frame();
        }
    }

    fn thumb(&self) -> Option<Bounds<Pixels>> {
        let max = self.scroll.max_offset().y;
        let offset = -self.scroll.offset().y;
        let area = self.scroll.bounds();
        let track = area.size.height;
        if max <= px(0.) || track <= px(0.) {
            return None;
        }
        let length = (track * (area.size.height / (area.size.height + max)))
            .max(px(48.))
            .min(track);
        let travel = track - length;
        Some(Bounds::new(
            point(area.right() - px(10.), area.top() + travel * (offset / max)),
            size(px(8.), length),
        ))
    }

    fn opacity(&self, held: bool, window: &Window, cx: &App) -> f32 {
        let offset = self.scroll.offset().y;
        let moved = self.last.replace(offset) != offset;
        let was_held = self.held.replace(held);
        let mut fade = self.fade.borrow_mut();
        if held {
            *fade = None;
            return 1.;
        }
        if was_held || moved {
            *fade = Some(wait_for_fade(
                cx.background_executor().timer(WAIT),
                window,
                cx,
            ));
        }
        let Some(state) = fade.as_ref() else {
            return 0.;
        };
        let Some(start) = state.start.get() else {
            return 1.;
        };
        let elapsed = cx.background_executor().now() - start;
        if Theme::get(cx).reduce_motion || elapsed >= Duration::from_millis(300) {
            *fade = None;
            return 0.;
        }
        window.request_animation_frame();
        1. - elapsed.as_secs_f32() / 0.3
    }
}

#[derive(IntoElement)]
struct Pane(Entity<ScrollArea>, AnyElement);

impl RenderOnce for Pane {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let area = self.0.read(cx);
        let scroll = area.scroll.clone();
        let this = self.0.clone();
        div()
            .size_full()
            .min_h(px(0.))
            .child(
                canvas(
                    |_, w, _cx| {
                        // Ignore requests from controls above this pane, such as the tabs.
                        w.take_autoscroll();
                        #[cfg(test)]
                        super::fit::begin_scroll(_cx);
                    },
                    |_, _, _, _| {},
                )
                .absolute(),
            )
            .child(
                div()
                    .id(area.id)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(self.1),
            )
            .child(
                canvas(
                    move |_, w, cx| {
                        let inside = pointer_inside(w, cx) && !w.last_input_was_keyboard();
                        let area = this.read(cx);
                        if let Some(target) = w.take_autoscroll() {
                            area.reveal(target, w);
                        }
                        if !inside {
                            area.over_track.set(false);
                        }
                        let thumb = area.thumb().map(|bounds| {
                            let held = area.grab.get().is_some() || area.over_track.get();
                            let fade = area.opacity(held, w, cx);
                            let hit = (fade > 0.).then(|| {
                                w.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll)
                            });
                            (bounds, hit, fade)
                        });
                        #[cfg(test)]
                        super::fit::end_scroll(&scroll, cx);
                        thumb
                    },
                    move |_, thumb, w, cx| {
                        if let Some((bounds, hit, fade)) = thumb {
                            track_pointer(w);
                            watch_track(self.0.clone(), bounds, hit.is_some(), w, cx);
                            if let Some(hit) = hit {
                                paint_thumb(self.0, hit, fade, w, cx);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

fn watch_track(
    this: Entity<ScrollArea>,
    thumb: Bounds<Pixels>,
    visible: bool,
    w: &mut Window,
    cx: &App,
) {
    // Include both 2-point margins. While hidden, Flutter expands the
    // track to include 24 points on each side of the thumb's centre.
    let pane = this.read(cx).scroll.bounds();
    let half = if visible { px(6.) } else { px(24.) };
    let track = Bounds::new(
        point(thumb.center().x - half, pane.top()),
        size(half * 2., pane.size.height),
    )
    .intersect(&pane);
    // Observe moves without putting a hitbox over the controls below.
    w.on_mouse_event(move |event: &MouseMoveEvent, phase, w, cx| {
        if phase.capture() {
            let over = track.contains(&event.position);
            if this.read(cx).over_track.replace(over) != over {
                w.refresh();
            }
        }
    });
}

fn paint_thumb(
    this: Entity<ScrollArea>,
    hit: gpui::Hitbox,
    fade: f32,
    w: &mut Window,
    cx: &mut App,
) {
    let inside = pointer_inside(w, cx);
    let area = this.read(cx);
    let dragging = area.grab.get().is_some();
    let hover = inside && hit.is_hovered(w);
    let (ink, idle, over, held) = if Theme::get(cx).dark {
        (0xFFE6E0E9, 0.30, 0.65, 0.75)
    } else {
        (0xFF1D1B20, 0.10, 0.50, 0.60)
    };
    let alpha = if dragging {
        held
    } else if hover {
        over
    } else {
        idle
    };
    w.paint_quad(fill(hit.bounds, color(ink).alpha(alpha * fade)).corner_radii(px(8.)));
    let down = this.clone();
    let bounds = hit.bounds;
    let travel = area.scroll.bounds().size.height - hit.size.height;
    w.on_mouse_event(move |event: &MouseDownEvent, phase, w, cx| {
        if phase.bubble() && event.button == MouseButton::Left && hit.is_hovered(w) {
            down.read(cx)
                .grab
                .set(Some(event.position.y - bounds.top()));
            w.capture_pointer(hit.id);
            w.refresh();
            cx.stop_propagation();
        }
    });
    let moving = this.clone();
    w.on_mouse_event(move |event: &MouseMoveEvent, phase, w, cx| {
        if !phase.bubble() {
            return;
        }
        let area = moving.read(cx);
        if let Some(grab) = area.grab.get() {
            if travel > px(0.) {
                let offset = event.position.y - grab - area.scroll.bounds().top();
                area.move_to(-area.scroll.max_offset().y * (offset / travel));
                w.refresh();
            }
        } else if hover != bounds.contains(&event.position) {
            w.refresh();
        }
    });
    w.on_mouse_event(move |event: &MouseUpEvent, phase, w, cx| {
        if phase.capture() && event.button == MouseButton::Left {
            let area = this.read(cx);
            if area.grab.take().is_some() {
                w.refresh();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;

    #[test]
    fn an_early_timer_starts_the_fade_without_another_redraw() {
        struct Page(Entity<ScrollArea>);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                ScrollArea::show(&self.0, div().h(px(400.)).into_any_element())
            }
        }
        let mut w = TestWindow::open((100., 100.), |w, cx| {
            let pane = cx.new(|cx| ScrollArea::new("pane", cx));
            let timer = cx.background_executor().timer(Duration::from_millis(599));
            pane.read(cx)
                .fade
                .replace(Some(wait_for_fade(timer, w, cx)));
            Page(pane)
        });
        assert_eq!(w.update(|w, cx| w.simulate_next_frame(cx)), 0);
        w.elapse_without_frame(599);
        w.update(|w, cx| {
            let bar = crate::ui::testing::shapes(w)
                .into_iter()
                .find(|q| q.bounds.size.width.0 == 8.)
                .unwrap();
            assert_eq!(bar.background.as_solid().unwrap().a, 0.10);
            assert_eq!(w.simulate_next_frame(cx), 1, "the fade stalled");
        });
    }
}
