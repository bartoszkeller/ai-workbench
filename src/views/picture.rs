//! A picture above the whole window, and saving a copy of it.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, DismissEvent, Div, ElementId, EventEmitter, FocusHandle,
    ImgResourceLoader, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement,
    Pixels, Render, Resource, Role, SharedString, Size, Stateful, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, img, px, size,
};
use oxigen_ui::{
    FocusNext, FocusPrevious, Icon, IconName, RADIUS, Severity, Spinner, TITLE_BAR_HEIGHT, Text,
    Theme, Toast, Tooltip, h_flex, window_corners,
};

/// How much of what is below the picture is hidden.
const SCRIM: f32 = 0.8;
/// The space beside and below the picture.
const MARGIN: Pixels = px(24.);
/// The space above it, with the buttons.
const TOP: Pixels = px(88.);

/// Asks where to put a copy of the picture.
pub fn save(path: PathBuf, window: &mut Window, cx: &mut App) {
    let folder = directories::UserDirs::new()
        .and_then(|dirs| dirs.picture_dir().map(Path::to_owned))
        .unwrap_or_default();
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let chosen = cx.prompt_for_new_path(&folder, Some(&format!("Picture.{extension}")));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(target))) = chosen.await else {
                return;
            };
            let copying = cx
                .background_executor()
                .spawn(async move { std::fs::copy(path, target) });
            let result = copying.await;
            // The window may have been closed in the meantime.
            cx.update(|window, cx| {
                let toast = match result {
                    Ok(_) => Toast::new(Severity::Success, "Picture saved"),
                    Err(error) => Toast::new(Severity::Danger, "Could not save the picture")
                        .description(error.to_string()),
                };
                toast.show(window, cx);
            })
            .ok();
        })
        .detach();
}

/// A round button that can be read on top of a picture.
pub fn round_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let colors = Theme::get(cx).colors;
    let label = label.into();
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tooltip(Tooltip::text(label))
        .size(px(32.))
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .cursor_pointer()
        // The other colors for this are translucent, and would show the picture.
        .hover(|style| style.bg(colors.surface.blend(colors.inset)))
        .tab_index(0)
        .focus_visible(|style| style.border_color(colors.focus_ring))
        .child(Icon::new(icon).size(px(16.)))
}

/// Shows one picture as large as the window allows.
pub struct Lightbox {
    path: PathBuf,
    focus: FocusHandle,
}

impl EventEmitter<DismissEvent> for Lightbox {}

impl Lightbox {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { path, focus }
    }

    /// Moves between the buttons, and skips what is below the scrim.
    fn cycle(&self, forward: bool, window: &mut Window, cx: &mut App) {
        for _ in 0..512 {
            match forward {
                true => window.focus_next(cx),
                false => window.focus_prev(cx),
            }
            if self.focus.contains_focused(window, cx) {
                return;
            }
        }
    }

    fn picture(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let resource = Resource::Path(self.path.as_path().into());
        let image = match window.use_asset::<ImgResourceLoader>(&resource, cx) {
            Some(Ok(image)) => image,
            Some(Err(_)) => {
                let notice = Text::new("The picture could not be opened");
                let surface = Theme::get(cx).colors.surface;
                return div()
                    .px_4()
                    .py_3()
                    .rounded(RADIUS)
                    .bg(surface)
                    .child(notice)
                    .into_any_element();
            }
            None => return Spinner::new().into_any_element(),
        };
        let natural = image.size(0).map(|side| px(side.0 as f32));
        let room = window.viewport_size() - size(MARGIN * 2., TOP + MARGIN);
        let shown = fitted(natural, room);
        div()
            .id("shown")
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                img(self.path.clone())
                    .w(shown.width)
                    .h(shown.height)
                    .rounded(RADIUS)
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    }
}

/// The size in which all of a picture fits into `room`. It never grows.
fn fitted(natural: Size<Pixels>, room: Size<Pixels>) -> Size<Pixels> {
    let scale = (room.width / natural.width)
        .min(room.height / natural.height)
        .clamp(0., 1.);
    natural.map(|side| side * scale)
}

impl Render for Lightbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let corners = window_corners(window);
        let scrim = Theme::get(cx).colors.scrim.alpha(SCRIM);
        let path = self.path.clone();
        let buttons = h_flex()
            .absolute()
            // Below the buttons of the window.
            .top(TITLE_BAR_HEIGHT)
            .right_3()
            .gap_2()
            .child(
                round_button("download", IconName::Download, "Download", cx)
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| save(path.clone(), window, cx)),
            )
            .child(
                round_button("close", IconName::Close, "Close", cx)
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );
        div()
            .id("lightbox")
            .role(Role::Dialog)
            .aria_label("Picture")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.cycle(true, window, cx)))
            .on_action(
                cx.listener(|this, _: &FocusPrevious, window, cx| this.cycle(false, window, cx)),
            )
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }
            }))
            .on_any_mouse_down(cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(DismissEvent);
            }))
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .pt(TOP)
            .pb(MARGIN)
            .bg(scrim)
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .child(self.picture(window, cx))
            .child(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_shrinks_to_the_window_but_never_grows() {
        let room = size(px(800.), px(600.));
        let fit = |width, height| fitted(size(px(width), px(height)), room);
        assert_eq!(fit(1600., 600.), size(px(800.), px(300.)));
        assert_eq!(fit(600., 1200.), size(px(300.), px(600.)));
        assert_eq!(fit(100., 50.), size(px(100.), px(50.)));
    }
}
