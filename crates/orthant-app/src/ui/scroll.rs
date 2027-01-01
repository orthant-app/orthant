use super::theme::{Theme, color};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderOnce, ScrollHandle, Task, Window,
    canvas, div, fill, point, prelude::*, px, size,
};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

pub(crate) struct ScrollArea {
    id: &'static str,
    scroll: ScrollHandle,
    last: Cell<Pixels>,
    held: Cell<bool>,
    fade: RefCell<Option<(Instant, Task<()>)>>,
    grab: Cell<Option<Pixels>>,
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
impl ScrollArea {
    pub fn new(id: &'static str, _: &mut Context<Self>) -> Self {
        Self {
            id,
            scroll: ScrollHandle::new(),
            last: Cell::default(),
            held: Cell::default(),
            fade: RefCell::default(),
            grab: Cell::default(),
        }
    }

    pub fn show(this: &Entity<Self>, child: AnyElement) -> AnyElement {
        Pane(this.clone(), child).into_any_element()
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
        let now = cx.background_executor().now();
        if was_held || moved {
            let wait = Duration::from_millis(600);
            let timer = cx.background_executor().timer(wait);
            let wake = window.spawn(cx, async move |cx| {
                timer.await;
                let _ = cx.update(|window, _| window.refresh());
            });
            *fade = Some((now + wait, wake));
        }
        let Some((start, _)) = *fade else {
            return 0.;
        };
        if now < start {
            return 1.;
        }
        let elapsed = now - start;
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
                        let area = this.read(cx);
                        if let Some(target) = w.take_autoscroll() {
                            area.reveal(target, w);
                        }
                        // Keep the hitbox after fading so the pointer can bring it back.
                        let thumb = area.thumb().map(|bounds| {
                            w.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll)
                        });
                        #[cfg(test)]
                        super::fit::end_scroll(&scroll, cx);
                        thumb
                    },
                    move |_, thumb, w, cx| {
                        if let Some(hit) = thumb {
                            paint_thumb(self.0, hit, w, cx);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

fn paint_thumb(this: Entity<ScrollArea>, hit: gpui::Hitbox, w: &mut Window, cx: &mut App) {
    let area = this.read(cx);
    let dragging = area.grab.get().is_some();
    let hover = hit.is_hovered(w);
    let fade = area.opacity(dragging || hover, w, cx);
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
    if fade > 0. {
        w.paint_quad(fill(hit.bounds, color(ink).alpha(alpha * fade)).corner_radii(px(8.)));
    }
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
