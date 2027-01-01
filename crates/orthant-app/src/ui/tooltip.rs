use super::{
    text::text,
    theme::{Theme, color},
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, Global, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, MouseExitEvent, MouseMoveEvent,
    Pixels, SharedString, Window, WindowId, div, point, prelude::*, px,
};

// GPUI keeps the last position after exit. Only a new pointer event can restore hover.
#[derive(Default)]
struct Pointer(Option<WindowId>);
impl Global for Pointer {}

pub(super) fn pointer_inside(w: &Window, cx: &mut App) -> bool {
    let pointer = cx.default_global::<Pointer>();
    if pointer.0 != Some(w.window_handle().window_id()) {
        return false;
    }
    // GPUI's Windows test window always reports false and has no hover
    // simulator. On Mac, activation drives this flag even in tests.
    #[cfg(all(test, target_os = "windows"))]
    let hovered = w.is_window_active();
    #[cfg(not(all(test, target_os = "windows")))]
    let hovered = w.is_window_hovered();
    if !hovered {
        pointer.0 = None;
    }
    hovered
}

pub(super) fn pointer_entered(w: &Window, cx: &mut App) -> bool {
    let id = w.window_handle().window_id();
    cx.default_global::<Pointer>().0.replace(id) != Some(id)
}

pub(super) fn track_pointer(w: &mut Window) {
    w.on_mouse_event(|_: &MouseExitEvent, phase, w, cx| {
        if phase.capture()
            && cx.default_global::<Pointer>().0 == Some(w.window_handle().window_id())
        {
            cx.global_mut::<Pointer>().0 = None;
            w.refresh();
        }
    });
    w.on_mouse_event(|event: &MouseMoveEvent, phase, w, cx| {
        if phase.capture()
            && Bounds::new(Default::default(), w.viewport_size()).contains(&event.position)
            && pointer_entered(w, cx)
        {
            w.refresh();
        }
    });
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
pub(crate) fn tooltip(words: impl Into<SharedString>, child: AnyElement) -> AnyElement {
    Tooltip {
        words: words.into(),
        child,
    }
    .into_any_element()
}

#[derive(Default)]
struct Hint(Option<SharedString>);
impl Global for Hint {}

pub(super) fn hint(cx: &App) -> Option<SharedString> {
    cx.try_global::<Hint>()?.0.clone()
}

struct Tooltip {
    words: SharedString,
    child: AnyElement,
}

impl Element for Tooltip {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, bool);

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // The wrapped control renders during this call. Scope its description
        // to the subtree without adding a second node or changing its layout.
        let previous = cx.default_global::<Hint>().0.replace(self.words.clone());
        let layout = self.child.request_layout(window, cx);
        cx.global_mut::<Hint>().0 = previous;
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
        let hit = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let visible = pointer_inside(window, cx)
            && !window.last_input_was_keyboard()
            && bounds
                .intersect(&hit.content_mask.bounds)
                .contains(&window.mouse_position());
        if visible {
            let (paper, ink) = if Theme::get(cx).dark {
                (0xFFFFFFFF, 0xFF000000)
            } else {
                (0xFF616161, 0xFFFFFFFF)
            };
            let viewport = window.viewport_size();
            let margin = px(10.);
            let mut bubble = div()
                .max_w((viewport.width - margin * 2.).max(px(0.)))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(color(paper).alpha(0.9))
                .child(text(self.words.clone(), 12.).color(ink))
                .into_any_element();
            let size = bubble.layout_as_root(
                gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                window,
                cx,
            );
            let center = bounds.center();
            let x = (center.x - size.width / 2.)
                .min(viewport.width - margin - size.width)
                .max(margin);
            let mut y = center.y + px(24.);
            if y + size.height > viewport.height - margin {
                y = (center.y - px(24.) - size.height).max(margin);
            }
            window.defer_draw(bubble, point(x, y), 1, None);
        }
        (hit, visible)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        track_pointer(window);
        let (hit, visible) = state.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, w, _| {
            if phase.bubble() && hit.is_hovered(w) != visible {
                w.refresh();
            }
        });
    }
}
