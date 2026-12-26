//! Text that scrolls on its own inside of the chat.

use std::{cell::Cell, rc::Rc};

use gpui::{
    App, Div, ElementId, HitboxBehavior, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, RenderOnce, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, canvas, div, point, prelude::*, px, relative,
};
use oxigen_ui::{Scrollbar, Theme};

use super::selection::NotSelecting;

/// The room at the edges in which a scrollbar can be grabbed.
const TRACK: Pixels = px(12.);
const MIN_THUMB: f32 = 0.08;

/// Shows long text in part, with a bar for each direction that goes on.
#[derive(IntoElement)]
pub struct Scroller {
    id: ElementId,
    content: Div,
    max_height: Option<Pixels>,
}

impl Scroller {
    pub fn new(id: impl Into<ElementId>, content: Div) -> Self {
        Self {
            id: id.into(),
            content,
            max_height: None,
        }
    }

    pub fn max_height(mut self, height: Pixels) -> Self {
        self.max_height = Some(height);
        self
    }
}

impl RenderOnce for Scroller {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new());
        let handle = handle.read(cx).clone();
        let scrolled = handle.clone();
        let edge = || div().not_selecting().absolute().bottom_0().right_0();
        div()
            .id(self.id)
            .relative()
            .w_full()
            // The text has moved already. The chat follows only at its ends.
            .on_scroll(move |event, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                let (now, max) = (scrolled.offset(), scrolled.max_offset());
                let moves = match delta.x.abs() > delta.y.abs() {
                    true => can_scroll(now.x - delta.x, max.x, delta.x),
                    false => can_scroll(now.y - delta.y, max.y, delta.y),
                };
                if moves {
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .id("content")
                    .flex()
                    // Stretched content would hide how large it is.
                    .items_start()
                    .w_full()
                    .when_some(self.max_height, |area, height| area.max_h(height))
                    .overflow_scroll()
                    .track_scroll(&handle)
                    .child(self.content.flex_none().min_w_full()),
            )
            .child(
                edge()
                    .top_0()
                    .w(TRACK)
                    .child(Scrollbar::new("down", handle.clone())),
            )
            .child(
                edge()
                    .left(px(4.))
                    .right(px(4.))
                    .h(TRACK)
                    .child(Sideways { handle }),
            )
    }
}

/// Whether text at this offset, which is negative after the start, can move on.
fn can_scroll(offset: Pixels, max: Pixels, delta: Pixels) -> bool {
    match delta {
        delta if delta < px(0.) => offset > -max,
        delta if delta > px(0.) => offset < px(0.),
        _ => false,
    }
}

/// The scrollbar for long lines.
#[derive(IntoElement)]
struct Sideways {
    handle: ScrollHandle,
}

impl RenderOnce for Sideways {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (width, max) = (self.handle.bounds().size.width, self.handle.max_offset().x);
        // The first frame does not know the size of the text yet.
        let measured = window.use_keyed_state("measured", cx, |_, _| (px(-1.), px(-1.)));
        if *measured.read(cx) != (width, max) {
            measured.update(cx, |size, _| *size = (width, max));
            window.request_animation_frame();
        }
        if width <= px(0.) || max <= px(1.) {
            return div();
        }
        let length = (width / (width + max)).max(MIN_THUMB);
        let start = (-self.handle.offset().x / max).clamp(0., 1.) * (1. - length);
        // Where the thumb is held, while it is held.
        let grip = window.use_keyed_state("grip", cx, |_, _| Rc::new(Cell::new(None)));
        let grip = grip.read(cx).clone();
        let colors = Theme::get(cx).colors;
        div()
            .size_full()
            .child(
                div()
                    .absolute()
                    .bottom(px(3.))
                    .left(relative(start))
                    .w(relative(length))
                    .h(px(5.))
                    .rounded_full()
                    .bg(colors.border_strong),
            )
            .child(track(self.handle, start, length, max, grip))
    }
}

/// Moves the text with the pointer, also when it leaves the bar.
fn track(
    handle: ScrollHandle,
    start: f32,
    length: f32,
    max: Pixels,
    grip: Rc<Cell<Option<f32>>>,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let view = window.current_view();
            let at = move |x: Pixels| (x - bounds.left()) / bounds.size.width;
            let held = grip.clone();
            let move_to = move |x: Pixels, cx: &mut App| {
                if let Some(grip) = held.get() {
                    let progress = (at(x) - grip) / (1. - length).max(f32::EPSILON);
                    let offset = -max * progress.clamp(0., 1.);
                    handle.set_offset(point(offset, handle.offset().y));
                    cx.notify(view);
                }
            };
            let (pressed, pressed_at) = (grip.clone(), move_to.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let left = event.button == MouseButton::Left;
                if phase.bubble() && left && hitbox.is_hovered(window) {
                    // Holds the thumb where it was hit, or by its middle.
                    let inside = at(event.position.x) - start;
                    let hit = (0. ..=length).contains(&inside);
                    pressed.set(Some(if hit { inside } else { length / 2. }));
                    pressed_at(event.position.x, cx);
                }
            });
            let moved = grip.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() && moved.get().is_some() {
                    match event.pressed_button {
                        Some(MouseButton::Left) => move_to(event.position.x, cx),
                        // The release was lost, for example to another app.
                        _ => moved.set(None),
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    grip.set(None);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_scrolls_only_past_the_ends_of_a_text() {
        let (up, down, max) = (px(60.), px(-60.), px(100.));
        assert!(can_scroll(px(0.), max, down) && !can_scroll(px(0.), max, up));
        assert!(can_scroll(px(-50.), max, down) && can_scroll(px(-50.), max, up));
        assert!(!can_scroll(px(-100.), max, down) && can_scroll(px(-100.), max, up));
        // Short text leaves the wheel to the chat.
        assert!(!can_scroll(px(0.), px(0.), down));
    }
}
