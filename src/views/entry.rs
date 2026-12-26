//! The entries of a chat.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, div, img, prelude::*, px, relative,
};
use oxigen_ui::{
    Button, Clickable, Icon, IconName, InteractiveExt, RADIUS, RADIUS_CARD, Sizable, Spinner,
    SurfaceExt, Text, Theme, Tooltip, h_flex, v_flex,
};

use super::{
    chat::{ChatRequest, ChatView},
    rich_text::{MAX_OUTPUT_HEIGHT, change, code_text, markdown},
    scroll::Scroller,
    selection::{NotSelecting, Pieces},
};
use crate::{
    chat::{Answer, Attachment, Entry, Outcome, Prompt, Status, ToolCall, Turn},
    conversation::Question,
    markdown::Block,
};

/// Longer output is shown in part. The model has read all of it.
const MAX_OUTPUT: usize = 6000;
const PICTURE_HEIGHT: Pixels = px(320.);
/// The element group of a picture and its button.
const PICTURE: &str = "picture";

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
    pub turn: Turn,
    /// What the whole turn has made, if this is its last answer.
    pub pictures: Vec<PathBuf>,
}

/// The parsed texts of an answer.
pub struct Written {
    pub text: Rc<Vec<Block>>,
    pub thinking: Rc<Vec<Block>>,
}

/// Names the steps of a turn among the parts that can be opened.
pub fn turn_key(turn: &Turn) -> String {
    format!("turn-{}", turn.entries.start)
}

/// An answer. Its steps are hidden behind the first line of the turn. Returns
/// `None` if nothing is left to show.
pub fn answer(
    place: AnswerPlace,
    answer: &Answer,
    written: &Written,
    pieces: &Pieces,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> Option<AnyElement> {
    let ix = place.ix;
    let open = view.is_open(&turn_key(&place.turn));
    let begins = place.turn.has_steps && place.turn.entries.start == ix;
    let mut parts = Vec::new();
    if begins {
        parts.push(summary(&place, open, view, cx));
    }
    // The order here is the order in a copy.
    if open && answer.has_thinking() {
        parts.push(thoughts(ix, &written.thinking, pieces, view, cx));
    }
    let is_step = !answer.calls.is_empty();
    let has_text = !answer.text.is_empty() && (open || !is_step);
    let mut pictures = pictures(&place.pictures, cx);
    if open && !is_step && (has_text || pictures.is_some()) {
        parts.push(rule(cx).w_full().my_1().into_any_element());
    }
    // They belong to the answer. Without one yet, they follow the steps.
    if !is_step {
        parts.extend(pictures.take());
    }
    if has_text {
        let written_text = markdown(format!("answer-{ix}"), &written.text, pieces, cx);
        let text = div()
            .w_full()
            .when(place.turn.has_steps, |text| text.py_1());
        parts.push(text.child(written_text).into_any_element());
    }
    let calls = answer.calls.iter();
    parts.extend(calls.filter_map(|c| call(ix, c, open, pieces, view, cx)));
    parts.extend(pictures);
    // Between two steps of a task, buttons would only interrupt the text.
    if has_text && place.complete && !is_step {
        parts.push(answer_tools(&answer.text, place.last, cx));
    }
    let row = v_flex().id(("answer", ix)).w_full().gap_1();
    (!parts.is_empty()).then(|| row.children(parts).into_any_element())
}

fn answer_tools(text: &str, last: bool, cx: &mut Context<ChatView>) -> AnyElement {
    let text = text.to_owned();
    let copy = Button::icon_only("copy", IconName::Copy, "Copy")
        .small()
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        });
    let again = last.then(|| {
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
        .into_any_element()
}

/// The line that opens the steps of a turn.
fn summary(
    place: &AnswerPlace,
    open: bool,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let chat = view.conversation().read(cx);
    let entries = &chat.chat().entries;
    let running = chat.is_working() && place.turn.entries.end == entries.len();
    let waits = chat.needs_attention();
    let title = match running {
        true => {
            let time = duration(place.turn.worked + chat.busy_for());
            let step = entries.last().filter(|_| !open && !waits).map(current_step);
            let step = step.map(|step| format!(" · {step}")).unwrap_or_default();
            format!("Working for {time}{step}")
        }
        // Chats of earlier versions do not know the time.
        false if place.turn.worked.is_zero() => "Worked".to_owned(),
        false => {
            let last = entries.get(place.turn.entries.end - 1);
            let ended = match last.is_some_and(was_stopped) {
                true => "Stopped after",
                false => "Worked for",
            };
            format!("{ended} {}", duration(place.turn.worked))
        }
    };
    let icon = match running && !waits {
        true => Some(Spinner::new().size(px(16.)).into_any_element()),
        false => None,
    };
    let header = Header {
        icon,
        title,
        status: None,
        open,
        key: Some(turn_key(&place.turn)),
    };
    div()
        .id("summary")
        .w_full()
        .child(header.draw(cx).child(rule(cx).flex_1()))
        .into_any_element()
}

fn was_stopped(entry: &Entry) -> bool {
    let Entry::Assistant(answer) = entry else {
        return false;
    };
    let mut outcomes = answer.calls.iter().filter_map(|call| call.outcome.as_ref());
    outcomes.any(|outcome| outcome.status == Status::Stopped)
}

/// Separates the work from the answer.
fn rule(cx: &App) -> gpui::Div {
    div().h(px(1.)).bg(Theme::get(cx).colors.border)
}

/// What the model does right now.
fn current_step(entry: &Entry) -> String {
    let calls = match entry {
        Entry::Assistant(answer) => answer.calls.as_slice(),
        Entry::User(_) => &[],
    };
    let call = calls.iter().find(|call| call.outcome.is_none());
    call.map_or_else(|| "Thinking".to_owned(), title)
}

fn duration(time: Duration) -> String {
    let seconds = time.as_secs().max(1);
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, 0) => format!("{minutes} min"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, 0, _) => format!("{hours} h"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

fn thoughts(
    ix: usize,
    blocks: &[Block],
    pieces: &Pieces,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let key = format!("thinking-{ix}");
    let open = view.is_open(&key);
    let header = Header {
        icon: Some(step_icon(IconName::Brain, cx)),
        title: "Thinking".to_owned(),
        status: None,
        open,
        key: Some(key),
    };
    let muted = Theme::get(cx).colors.text_muted;
    let header = header.draw(cx);
    v_flex()
        .id("thinking")
        .w_full()
        .child(header)
        .when(open, |step| {
            step.child(
                div()
                    .w_full()
                    .py_1()
                    .text_color(muted)
                    .child(markdown("thoughts", blocks, pieces, cx)),
            )
        })
        .into_any_element()
}

/// The line of a step, which shows and hides its details.
struct Header {
    icon: Option<AnyElement>,
    title: String,
    status: Option<AnyElement>,
    open: bool,
    /// What the line opens, if the person may close it.
    key: Option<String>,
}

impl Header {
    fn draw(self, cx: &mut Context<ChatView>) -> gpui::Stateful<gpui::Div> {
        let colors = Theme::get(cx).colors;
        let open = self.open;
        let line = h_flex()
            .id("header")
            .not_selecting()
            .aria_label(self.title.clone())
            .w_full()
            .h(px(28.))
            .gap_2()
            .rounded(RADIUS)
            .children(self.icon)
            .child(div().min_w_0().truncate().child(self.title));
        let Some(key) = self.key else {
            return line.children(self.status);
        };
        line.role(gpui::Role::Button)
            .aria_expanded(open)
            .when(!open, |line| line.text_color(colors.text_muted))
            .hover(|style| style.text_color(colors.text))
            .interactive(cx)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&key, cx)))
            .child(
                Icon::new(match open {
                    true => IconName::ChevronDown,
                    false => IconName::ChevronRight,
                })
                .size(px(14.))
                .color(colors.text_muted),
            )
            .children(self.status)
    }
}

fn step_icon(icon: IconName, cx: &App) -> AnyElement {
    let color = Theme::get(cx).colors.text_muted;
    let icon = Icon::new(icon).size(px(16.)).color(color);
    icon.into_any_element()
}

fn title(call: &ToolCall) -> String {
    match &call.preview {
        Some(preview) => preview.title.clone(),
        None => call.name.replace('_', " "),
    }
}

/// A tool call. In a closed turn, only questions are visible.
fn call(
    ix: usize,
    call: &ToolCall,
    turn_open: bool,
    pieces: &Pieces,
    view: &ChatView,
    cx: &mut Context<ChatView>,
) -> Option<AnyElement> {
    let question = view.question(&call.id, cx);
    let waits = question.is_some();
    if !turn_open && !waits {
        return None;
    }
    // Some services use the same ids in every answer.
    let key = format!("call-{ix}-{}", call.id);
    let open = waits || view.is_open(&key);
    let colors = Theme::get(cx).colors;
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
    let header = Header {
        icon: Some(step_icon(icon(&call.name), cx)),
        title: title(call),
        status,
        open,
        key: (!waits).then_some(key),
    };
    let step = v_flex()
        .id(SharedString::from(format!("call-{}", call.id)))
        .w_full()
        // Only a question is a card. What other steps show is as wide as the chat.
        .when(waits, |step| step.surface(cx).pt_1())
        .child(header.draw(cx).when(waits, |header| header.px_3()))
        .when(open, |step| {
            step.child(details(call, pieces, cx).when(waits, |details| details.px_3().pb_3()))
        })
        .children(question.map(|question| approval(question, cx)));
    Some(step.into_any_element())
}

fn details(call: &ToolCall, pieces: &Pieces, cx: &App) -> gpui::Div {
    let detail = call.preview.as_ref().map(|preview| preview.detail.as_str());
    let detail = detail.filter(|detail| !detail.is_empty());
    let changes_file = matches!(call.name.as_str(), "edit_file" | "write_file");
    let detail = detail.map(|detail| match changes_file {
        true => change("detail", detail, pieces, cx),
        false => output("detail", detail.to_owned(), pieces, cx),
    });
    // A saved file and a visible picture need no further words.
    let obvious = |outcome: &&Outcome| {
        outcome.status == Status::Done && (changes_file || outcome.picture.is_some())
    };
    let result = call.outcome.as_ref().filter(|outcome| !obvious(outcome));
    let result = result.map(|outcome| {
        let shown: String = outcome.text.chars().take(MAX_OUTPUT).collect();
        let cut = shown.len() < outcome.text.len();
        v_flex()
            .gap_1()
            .child(output("output", shown, pieces, cx))
            .when(cut, |output| {
                output.child(Text::caption("The rest is not shown"))
            })
    });
    v_flex()
        .w_full()
        .py_1()
        .gap_2()
        .children(detail)
        .children(result)
}

/// What a tool was given or has returned.
fn output(id: &'static str, text: String, pieces: &Pieces, cx: &App) -> AnyElement {
    let text = code_text(text, pieces).px_3().pt_2().pb_3();
    div()
        .w_full()
        .rounded(RADIUS)
        .bg(Theme::get(cx).colors.inset)
        .child(Scroller::new(id, text).max_height(MAX_OUTPUT_HEIGHT))
        .into_any_element()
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

fn pictures(paths: &[PathBuf], cx: &mut Context<ChatView>) -> Option<AnyElement> {
    let pictures = paths.iter().enumerate();
    let pictures: Vec<_> = pictures.map(|(ix, path)| painted(ix, path, cx)).collect();
    let column = v_flex().w_full().gap_3().children(pictures);
    (!paths.is_empty()).then(|| column.into_any_element())
}

fn painted(ix: usize, path: &Path, cx: &mut Context<ChatView>) -> AnyElement {
    let shown = path.to_owned();
    let picture = div()
        .id("open")
        .max_w_full()
        .overflow_hidden()
        .rounded(RADIUS)
        .aria_label("Open the picture")
        .interactive(cx)
        .on_click(move |_, _, cx| cx.open_with_system(&shown))
        .child(
            img(path.to_owned())
                // The width follows from it. A width in percent would win over
                // the height, and cover what is below.
                .h(PICTURE_HEIGHT)
                .max_w_full()
                .rounded(RADIUS)
                .object_fit(ObjectFit::ScaleDown),
        );
    // Only as wide as the picture, which has the button in its corner.
    let frame = div()
        .group(PICTURE)
        .relative()
        .max_w_full()
        // Known before the file is loaded, so the chat does not jump.
        .h(PICTURE_HEIGHT)
        .child(picture)
        .child(download(path, cx));
    h_flex()
        .id(("picture", ix))
        .not_selecting()
        .w_full()
        .pt_1()
        .child(frame)
        .into_any_element()
}

/// A round button that appears while the pointer is over the picture.
fn download(path: &Path, cx: &mut Context<ChatView>) -> AnyElement {
    let colors = Theme::get(cx).colors;
    let path = path.to_owned();
    h_flex()
        .id("download")
        .role(gpui::Role::Button)
        .aria_label("Download")
        .tooltip(Tooltip::text("Download"))
        .absolute()
        .top_2()
        .right_2()
        .size(px(32.))
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(colors.border)
        .bg(colors.surface)
        .cursor_pointer()
        .opacity(0.)
        .group_hover(PICTURE, |style| style.opacity(1.))
        // The other colors for this are translucent, and would show the picture.
        .hover(|style| style.bg(colors.surface.blend(colors.inset)))
        .tab_index(0)
        // The keyboard reaches it without a pointer.
        .focus_visible(|style| style.opacity(1.).border_color(colors.focus_ring))
        .on_click(cx.listener(move |this, _, window, cx| {
            // A click on the picture itself opens it.
            cx.stop_propagation();
            this.save_picture(path.clone(), window, cx);
        }))
        .child(Icon::new(IconName::Download).size(px(16.)))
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
    fn times_are_short() {
        let text = |seconds| duration(Duration::from_secs(seconds));
        assert_eq!((text(0), text(59)), ("1 s".into(), "59 s".into()));
        assert_eq!((text(60), text(125)), ("1 min".into(), "2 min 5 s".into()));
        assert_eq!((text(3600), text(7260)), ("1 h".into(), "2 h 1 min".into()));
    }
}
