//! The entries of a chat.

use std::path::Path;

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, Pixels, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::*, px, relative,
};
use oxigen_ui::{
    Button, Clickable, Icon, IconName, InteractiveExt, RADIUS, RADIUS_CARD, Scrollbar, Sizable,
    Spinner, SurfaceExt, Text, Theme, h_flex, v_flex,
};

use super::{
    chat::{ChatRequest, ChatView},
    rich_text::{change, code_text, markdown},
    selection::{NotSelecting, Pieces},
};
use crate::{
    chat::{Answer, Attachment, Outcome, Prompt, Status, ToolCall},
    conversation::Question,
    markdown::Block,
};

/// Longer output is shown in part. The model has read all of it.
const MAX_OUTPUT: usize = 6000;

/// A message of the person, on the right and at most half as wide as an answer.
pub fn prompt(ix: usize, prompt: &Prompt, pieces: &Pieces, cx: &App) -> AnyElement {
    let files = prompt.attachments.iter().enumerate();
    let files: Vec<_> = files.map(|(ix, file)| attachment(ix, file, cx)).collect();
    let bubble = v_flex()
        .id(("prompt", ix))
        .max_w(relative(0.5))
        .px_3()
        .py_2()
        .gap_2()
        .rounded(RADIUS_CARD)
        .bg(Theme::get(cx).colors.inset)
        .when(!files.is_empty(), |entry| {
            entry.child(h_flex().flex_wrap().gap_2().children(files))
        })
        .when(!prompt.text.is_empty(), |entry| {
            entry.child(pieces.plain(prompt.text.clone()))
        });
    h_flex()
        .w_full()
        .justify_end()
        .child(bubble)
        .into_any_element()
}

/// A file that belongs to a message. Pictures are shown, others are named.
pub fn attachment(ix: usize, file: &Attachment, cx: &App) -> AnyElement {
    let colors = Theme::get(cx).colors;
    if file.kind.picture_type().is_some() {
        let path = file.path.clone();
        return div()
            .id(("file", ix))
            .aria_label(file.name.clone())
            .interactive(cx)
            .on_click(move |_, _, cx| cx.open_with_system(&path))
            .child(
                img(file.path.clone())
                    .h(px(72.))
                    .max_w(px(160.))
                    .rounded(RADIUS)
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }
    h_flex()
        .id(("file", ix))
        .h(px(26.))
        .max_w(px(220.))
        .px_2()
        .gap(px(6.))
        .rounded(RADIUS)
        .border_1()
        .border_color(colors.border)
        .child(
            Icon::new(IconName::FileText)
                .size(px(14.))
                .color(colors.text_muted),
        )
        .child(Text::new(file.name.clone()).truncate())
        .into_any_element()
}

/// What an answer needs to know about its place in the chat.
pub struct AnswerPlace {
    pub ix: usize,
    /// Nothing is added to the answer any more.
    pub complete: bool,
    /// It can be given again.
    pub last: bool,
}

pub fn answer(
    place: AnswerPlace,
    answer: &Answer,
    blocks: &[Block],
    pieces: &Pieces,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let ix = place.ix;
    let has_text = !answer.text.is_empty();
    // The order here is the order in a copy.
    let text = has_text.then(|| markdown(format!("answer-{ix}"), blocks, pieces, cx));
    let calls = answer.calls.iter();
    let calls: Vec<_> = calls.map(|c| call(c, pieces, view, cx)).collect();
    // Between two steps of a task, buttons would only interrupt the text.
    let tools = (has_text && place.complete && answer.calls.is_empty()).then(|| {
        let text = answer.text.clone();
        let copy = Button::icon_only("copy", IconName::Copy, "Copy")
            .small()
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            });
        let again = place.last.then(|| {
            Button::icon_only("again", IconName::Refresh, "Answer again")
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx)))
        });
        // Lines up the icons with the text.
        h_flex()
            .not_selecting()
            .ml(px(-6.))
            .gap_1()
            .child(copy)
            .children(again)
    });
    v_flex()
        .id(("answer", ix))
        .w_full()
        .gap_2()
        .children(text)
        .children(calls)
        .children(tools)
        .into_any_element()
}

fn call(
    call: &ToolCall,
    pieces: &Pieces,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let question = view.question(&call.id, cx);
    let waits = question.is_some();
    let open = waits || view.is_open(&call.id);
    let colors = Theme::get(cx).colors;
    let title = match &call.preview {
        Some(preview) => preview.title.clone(),
        None => call.name.replace('_', " "),
    };
    let status = match &call.outcome {
        None if waits || !view.is_working(cx) => None,
        None => Some(Spinner::new().size(px(14.)).into_any_element()),
        Some(outcome) => status(outcome.status).map(|(icon, name)| {
            let color = match outcome.status {
                Status::Failed => colors.warning,
                Status::Done | Status::Declined | Status::Stopped => colors.text_muted,
            };
            h_flex()
                .flex_none()
                .gap(px(6.))
                .text_color(colors.text_muted)
                .child(Icon::new(icon).size(px(14.)).color(color))
                .child(name)
                .into_any_element()
        }),
    };
    let picture = call.outcome.as_ref().and_then(|o| o.picture.as_deref());
    // Only a question is a card. What other steps show is as wide as the chat.
    let card = waits;
    let header = h_flex()
        .id("header")
        .not_selecting()
        .role(gpui::Role::Button)
        .aria_label(title.clone())
        .aria_expanded(open)
        .min_h(px(34.))
        .when(card, |header| header.px_3())
        // Lines up the icon with the text above, and still leaves room on hover.
        .when(!card, |header| {
            let header = header.mx(px(-8.)).px_2();
            header.when(!open, |header| header.text_color(colors.text_muted))
        })
        .gap(px(10.))
        .rounded(RADIUS)
        .child(Icon::new(icon(&call.name)).color(colors.text_muted))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(status)
        .when(!waits, |header| {
            let id = call.id.clone();
            header
                .hover(|style| style.bg(colors.hover))
                .interactive(cx)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&id, cx)))
                .child(
                    Icon::new(match open {
                        true => IconName::ChevronUp,
                        false => IconName::ChevronDown,
                    })
                    .color(colors.text_muted),
                )
        });
    v_flex()
        .id(SharedString::from(format!("call-{}", call.id)))
        .w_full()
        .when(card, |step| step.surface(cx))
        .child(header)
        .when(open, |step| {
            step.child(details(call, pieces, cx).when(card, |details| details.px_3().pb_3()))
        })
        .children(question.map(|question| approval(question, cx)))
        .children(picture.map(|path| painted(path, cx)))
        .into_any_element()
}

fn details(call: &ToolCall, pieces: &Pieces, cx: &App) -> gpui::Div {
    let detail = call.preview.as_ref().map(|preview| preview.detail.as_str());
    let detail = detail.filter(|detail| !detail.is_empty());
    let changes_file = matches!(call.name.as_str(), "edit_file" | "write_file");
    let detail = detail.map(|detail| match changes_file {
        true => change("detail", detail, pieces, cx),
        false => Output::new("detail", detail.to_owned(), pieces).into_any_element(),
    });
    // A saved file and a visible picture need no further words.
    let obvious = |outcome: &&Outcome| {
        outcome.status == Status::Done && (changes_file || outcome.picture.is_some())
    };
    let output = call.outcome.as_ref().filter(|outcome| !obvious(outcome));
    let output = output.map(|outcome| {
        let shown: String = outcome.text.chars().take(MAX_OUTPUT).collect();
        let cut = shown.len() < outcome.text.len();
        v_flex()
            .gap_1()
            .child(Output::new("output", shown, pieces))
            .when(cut, |output| {
                output.child(Text::caption("The rest is not shown"))
            })
    });
    v_flex()
        .w_full()
        .pt_1()
        .gap_2()
        .children(detail)
        .children(output)
}

/// What a tool was given or has returned. Long text scrolls on its own.
#[derive(IntoElement)]
struct Output {
    id: &'static str,
    text: gpui::Stateful<gpui::Div>,
}

impl Output {
    fn new(id: &'static str, text: String, pieces: &Pieces) -> Self {
        Self {
            id,
            text: code_text("text", text, pieces),
        }
    }
}

impl RenderOnce for Output {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state(self.id, cx, |_, _| ScrollHandle::new());
        let handle = handle.read(cx).clone();
        let scrolled = handle.clone();
        div()
            .id(self.id)
            .relative()
            .w_full()
            .rounded(RADIUS)
            .bg(Theme::get(cx).colors.inset)
            // The text has moved already. The chat follows only at its ends.
            .on_scroll(move |event, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height()).y;
                let before = scrolled.offset().y - delta;
                if can_scroll(before, scrolled.max_offset().y, delta) {
                    cx.stop_propagation();
                }
            })
            .child(
                self.text
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    .px_3()
                    .py_2(),
            )
            .child(
                div()
                    .not_selecting()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(12.))
                    .child(Scrollbar::new("scrollbar", handle)),
            )
    }
}

/// Whether text at this offset, which is negative below the top, can move on.
fn can_scroll(offset: Pixels, max: Pixels, delta: Pixels) -> bool {
    match delta {
        delta if delta < px(0.) => offset > -max,
        delta if delta > px(0.) => offset < px(0.),
        _ => false,
    }
}

fn approval(question: Question, cx: &mut Context<ChatView>) -> AnyElement {
    let (hint, main) = match question {
        Question::Permission(_) => (None, allow(cx)),
        Question::ImageModel => (
            Some(Text::new("Choose the model that makes this picture").muted()),
            Button::new("choose", "Choose model…")
                .primary()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatRequest::ChooseImageModel))),
        ),
    };
    h_flex()
        .not_selecting()
        .px_3()
        .pb_3()
        .gap_2()
        .flex_wrap()
        .children(hint)
        .child(div().flex_1())
        .child(
            Button::new("decline", "Decline")
                .on_click(cx.listener(|this, _, _, cx| this.decide(false, cx))),
        )
        .child(main)
        .into_any_element()
}

fn allow(cx: &mut Context<ChatView>) -> Button {
    Button::new("allow", "Allow")
        .primary()
        .on_click(cx.listener(|this, click: &ClickEvent, _, cx| {
            // The next question can appear under the pointer, so a double click
            // must not answer it unread.
            if click.click_count() < 2 {
                this.decide(true, cx);
            }
        }))
}

fn painted(path: &Path, cx: &mut Context<ChatView>) -> AnyElement {
    let shown = path.to_owned();
    let saved = path.to_owned();
    v_flex()
        .not_selecting()
        .pt_1()
        .gap_2()
        .items_start()
        .child(
            div()
                .id("picture")
                .w_full()
                // Known before the file is loaded, so the chat does not jump.
                .h(px(320.))
                .aria_label("Open the picture")
                .interactive(cx)
                .on_click(move |_, _, cx| cx.open_with_system(&shown))
                .child(
                    img(path.to_owned())
                        .size_full()
                        .rounded(RADIUS)
                        .object_fit(ObjectFit::ScaleDown),
                ),
        )
        .child(
            Button::new("save", "Save as…")
                .small()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.save_picture(saved.clone(), window, cx);
                })),
        )
        .into_any_element()
}

fn icon(tool: &str) -> IconName {
    match tool {
        "list_files" => IconName::Folder,
        "read_file" => IconName::FileText,
        "search" => IconName::Search,
        "edit_file" => IconName::Edit,
        "write_file" => IconName::FilePlus,
        "run_command" => IconName::Terminal,
        "generate_image" => IconName::Image,
        _ => IconName::Wrench,
    }
}

/// Success is the normal state and needs no mark.
fn status(status: Status) -> Option<(IconName, &'static str)> {
    match status {
        Status::Done => None,
        Status::Failed => Some((IconName::TriangleAlert, "Failed")),
        Status::Declined => Some((IconName::Ban, "Declined")),
        Status::Stopped => Some((IconName::Stop, "Stopped")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_scrolls_only_past_the_ends_of_an_output() {
        let (up, down, max) = (px(60.), px(-60.), px(100.));
        assert!(can_scroll(px(0.), max, down) && !can_scroll(px(0.), max, up));
        assert!(can_scroll(px(-50.), max, down) && can_scroll(px(-50.), max, up));
        assert!(!can_scroll(px(-100.), max, down) && can_scroll(px(-100.), max, up));
        // Short text leaves the wheel to the chat.
        assert!(!can_scroll(px(0.), px(0.), down));
    }
}
