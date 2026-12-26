//! One chat with its message field.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{
    AnyElement, App, AppContext, ClipboardEntry, ClipboardItem, Context, DispatchPhase, Entity,
    EventEmitter, ExternalPaths, FocusHandle, Focusable, FollowMode, InteractiveElement,
    IntoElement, KeyBinding, ListAlignment, ListState, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PathPromptOptions, Pixels, Point, Render, SharedString, Styled,
    Subscription, Window, actions, canvas, div, list, prelude::*, px, relative,
};
use oxigen_ui::{
    Button, ButtonStyle, Clickable, Disableable, EmptyState, IconName, InfoBar, Menu, MenuButton,
    MenuItem, RADIUS_CARD, RADIUS_OVERLAY, SelectItem, Severity, Sizable, Spinner, Text, TextInput,
    Theme, Toast, h_flex, v_flex,
};

use super::{
    entry::{self, AnswerPlace, Written},
    selection::{NotSelecting, Pieces, Selection},
};
use crate::{
    access::AccessMode,
    chat::{Attachment, Entry, Prompt},
    conversation::{Conversation, Question, Shared},
    markdown::{self, Block},
    store::AttachError,
};

const COMPOSER: &str = "Composer";
/// Text gets hard to read in longer lines.
const COLUMN: Pixels = px(720.);
/// The space on both sides of the column.
const MARGIN: Pixels = px(24.);
const MESSAGES: &str = "Messages";
/// The message field grows with its text between these numbers of lines.
const LINES: std::ops::RangeInclusive<usize> = 2..=9;

actions!(chat, [SendMessage, StopAnswer, PasteFiles]);

pub fn bind_keys(cx: &mut App) {
    // The message field is a text field inside of the composer.
    let field = Some("Composer > TextInput");
    cx.bind_keys([
        KeyBinding::new("enter", SendMessage, field),
        KeyBinding::new("shift-enter", oxigen_ui::Enter, field),
        KeyBinding::new(shortcut!("v"), PasteFiles, field),
        KeyBinding::new("escape", StopAnswer, Some(COMPOSER)),
        KeyBinding::new("escape", StopAnswer, Some(MESSAGES)),
        KeyBinding::new(shortcut!("c"), oxigen_ui::Copy, Some(MESSAGES)),
        KeyBinding::new(shortcut!("a"), oxigen_ui::SelectAll, Some(MESSAGES)),
    ]);
}

/// What the chat asks the window to do.
pub enum ChatRequest {
    ChooseModel,
    /// For the picture that waits for one.
    ChooseImageModel,
    OpenSettings,
}

pub struct ChatView {
    conversation: Entity<Conversation>,
    shared: Shared,
    text: Entity<TextInput>,
    attachments: Vec<Attachment>,
    list: ListState,
    /// The answers in parsed form, with the length of the text they came from.
    parsed: HashMap<(usize, Part), Parsed>,
    /// The turns and steps whose details are visible.
    open: HashSet<String>,
    selection: Rc<RefCell<Selection>>,
    /// Where the pointer is while text is being selected.
    pointer: Point<Pixels>,
    reading: FocusHandle,
    lines: usize,
    /// The width of the whole view when it was drawn last.
    width: Rc<Cell<Pixels>>,
    _subscriptions: [Subscription; 3],
}

/// Blocks with the length of the text they came from.
type Parsed = (usize, Rc<Vec<Block>>);

/// The parts of an answer that are written in Markdown.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Text,
    Thinking,
}

impl EventEmitter<ChatRequest> for ChatView {}

impl ChatView {
    pub fn new(conversation: Entity<Conversation>, shared: Shared, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("Write a message")
                .multiline(*LINES.start())
        });
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let subscriptions = [
            cx.observe(&conversation, |this, _, cx| {
                this.sync(cx);
                cx.notify();
            }),
            cx.observe(&shared.connections, |_, _, cx| cx.notify()),
            cx.observe(&text, |_, _, cx| cx.notify()),
        ];
        let view = Self {
            conversation,
            shared,
            text,
            attachments: Vec::new(),
            list,
            parsed: HashMap::new(),
            open: HashSet::new(),
            selection: Rc::default(),
            pointer: Point::default(),
            reading: cx.focus_handle(),
            lines: *LINES.start(),
            width: Rc::default(),
            _subscriptions: subscriptions,
        };
        view.sync(cx);
        view
    }

    pub fn conversation(&self) -> &Entity<Conversation> {
        &self.conversation
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.text.focus_handle(cx).focus(window, cx);
    }

    /// Moves to the message field, after the open menu has given the focus back.
    pub fn write_next(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |this, window, cx| this.focus(window, cx));
    }

    pub fn question(&self, call: &str, cx: &App) -> Option<Question> {
        self.conversation.read(cx).question(call)
    }

    pub fn is_working(&self, cx: &App) -> bool {
        self.conversation.read(cx).is_working()
    }

    pub fn is_open(&self, step: &str) -> bool {
        self.open.contains(step)
    }

    pub fn toggle(&mut self, step: &str, cx: &mut Context<Self>) {
        if !self.open.remove(step) {
            self.open.insert(step.to_owned());
        }
        // The texts of the row are others now.
        self.selection.borrow_mut().clear();
        self.list.remeasure();
        cx.notify();
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.conversation.update(cx, |chat, cx| chat.retry(cx));
    }

    pub fn decide(&mut self, allowed: bool, cx: &mut Context<Self>) {
        self.conversation
            .update(cx, |chat, cx| chat.decide(allowed, cx));
    }

    /// Tells the list which rows are new and which may have another height.
    fn sync(&self, cx: &App) {
        let entries = self.conversation.read(cx).chat().entries.len();
        // The last row shows what is going on.
        let (rows, known) = (entries + 1, self.list.item_count());
        if rows < known {
            self.list.splice(rows..known, 0);
            self.selection.borrow_mut().clear();
        } else {
            self.list.splice(known..known, rows - known);
        }
        self.list.remeasure_items(rows.saturating_sub(3)..rows);
    }

    /// The selected text of the messages.
    fn selected(&self, cx: &App) -> Option<String> {
        let chat = self.conversation.read(cx).chat();
        let entries = &chat.entries;
        self.selection.borrow().text(|row| match entries.get(row) {
            Some(Entry::User(prompt)) => prompt.text.clone(),
            Some(Entry::Assistant(answer))
                if answer.calls.is_empty() || self.is_open(&entry::turn_key(&chat.turn(row))) =>
            {
                answer.text.clone()
            }
            Some(Entry::Assistant(_)) | None => String::new(),
        })
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        match self.selected(cx) {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let rows = self.conversation.read(cx).chat().entries.len();
        self.selection.borrow_mut().select_all(rows);
        cx.notify();
    }

    fn press(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = event.position;
        let (clicks, extend) = (event.click_count, event.modifiers.shift);
        self.selection
            .borrow_mut()
            .press(event.position, clicks, extend);
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.pointer = event.position;
        self.selection.borrow_mut().drag(event.position);
        cx.notify();
    }

    fn release(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let link = self.selection.borrow_mut().release(event.position);
        if let Some(address) = link {
            cx.open_url(&address);
        }
        cx.notify();
    }

    /// Scrolls while text is selected beyond the visible part of the chat.
    fn scroll_with_pointer(&mut self, window: &Window) {
        let mut selection = self.selection.borrow_mut();
        let view = self.list.viewport_bounds();
        let beyond = match self.pointer.y {
            y if y < view.top() => y - view.top(),
            y if y > view.bottom() => y - view.bottom(),
            _ => return,
        };
        if selection.is_dragging() {
            self.list.scroll_by((beyond / 4.).clamp(px(-24.), px(24.)));
            selection.drag(self.pointer);
            window.request_animation_frame();
        }
    }

    /// Follows the pointer beyond the messages while text is selected.
    fn watch_pointer(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let dragging = self.selection.borrow().is_dragging();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        moved.update(cx, |this, cx| this.drag(event, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        view.update(cx, |this, cx| this.release(event, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).text().trim().to_owned();
        let empty = text.is_empty() && self.attachments.is_empty();
        if empty || self.is_working(cx) {
            return;
        }
        if self.conversation.read(cx).chat().model.is_none() {
            cx.emit(ChatRequest::ChooseModel);
            return;
        }
        let attachments = std::mem::take(&mut self.attachments);
        self.text
            .update(cx, |input, cx| input.reset_text("", window, cx));
        self.conversation
            .update(cx, |chat, cx| chat.send(Prompt { text, attachments }, cx));
        self.list.set_follow_mode(FollowMode::Tail);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.is_working(cx) {
            self.conversation.update(cx, |chat, cx| chat.stop(cx));
        } else {
            cx.propagate();
        }
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = cx.read_from_clipboard().map(|item| item.into_entries());
        let mut pictures = Vec::new();
        let mut paths = Vec::new();
        for entry in entries.into_iter().flatten() {
            match entry {
                // Office programs add a picture of the text that was copied.
                ClipboardEntry::String(_) => return cx.propagate(),
                ClipboardEntry::Image(image) => pictures.push(image.bytes),
                ClipboardEntry::ExternalPaths(files) => paths.extend(files.paths().to_vec()),
            }
        }
        if pictures.is_empty() && paths.is_empty() {
            return cx.propagate();
        }
        self.attach(
            move |store| {
                let pictures = pictures.iter().map(|bytes| {
                    let name = "Pasted picture".to_owned();
                    (name.clone(), store.attach(name, bytes))
                });
                let files = paths
                    .iter()
                    .map(|path| (name_of(path), store.attach_file(path)));
                pictures.chain(files).collect()
            },
            window,
            cx,
        );
    }

    fn attach_files(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.attach(
            move |store| {
                let files = paths.iter();
                files
                    .map(|path| (name_of(path), store.attach_file(path)))
                    .collect()
            },
            window,
            cx,
        );
    }

    /// Copies files in the background and adds those that can be used.
    fn attach(
        &mut self,
        copy: impl FnOnce(&crate::store::Store) -> Vec<(String, Result<Attachment, AttachError>)>
        + Send
        + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.shared.store.clone();
        let copying = cx.background_executor().spawn(async move { copy(&store) });
        cx.spawn_in(window, async move |this, cx| {
            let files = copying.await;
            // The chat may have been closed in the meantime.
            this.update_in(cx, |this, window, cx| {
                for (name, file) in files {
                    match file {
                        Ok(file) => this.attachments.push(file),
                        Err(error) => {
                            Toast::new(Severity::Danger, error.message(&name)).show(window, cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt(false, window, cx, |this, paths, window, cx| {
            this.attach_files(paths, window, cx);
        });
    }

    fn choose_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt(true, window, cx, |this, paths, window, cx| {
            if let Some(path) = paths.into_iter().next() {
                this.set_project(Some(path), window, cx);
            }
        });
    }

    fn prompt(
        &mut self,
        folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: !folders,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = chosen.await;
            // The chat may have been closed in the meantime.
            this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => then(this, paths, window, cx),
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => {
                    Toast::new(Severity::Danger, "Could not open the file dialog")
                        .description("Drag the file into the window instead.")
                        .show(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_project(
        &mut self,
        project: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write_next(window, cx);
        if let Some(project) = &project {
            self.shared.settings.update(cx, |settings, cx| {
                settings.remember_project(project);
                cx.notify();
            });
        }
        self.conversation
            .update(cx, |chat, cx| chat.set_project(project, cx));
    }

    pub fn save_picture(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let folder = directories::UserDirs::new()
            .and_then(|dirs| dirs.picture_dir().map(Path::to_owned))
            .unwrap_or_default();
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        let chosen = cx.prompt_for_new_path(&folder, Some(&format!("Picture.{extension}")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(target))) = chosen.await else {
                return;
            };
            let copying = cx
                .background_executor()
                .spawn(async move { std::fs::copy(path, target) });
            let result = copying.await;
            // The chat may have been closed in the meantime.
            this.update_in(cx, |_, window, cx| {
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

    /// Parses an answer again only if it has grown.
    fn parsed(&mut self, ix: usize, part: Part, text: &str) -> Rc<Vec<Block>> {
        match self.parsed.get(&(ix, part)) {
            Some((length, blocks)) if *length == text.len() => blocks.clone(),
            _ => {
                let blocks = Rc::new(markdown::parse(text));
                self.parsed.insert((ix, part), (text.len(), blocks.clone()));
                blocks
            }
        }
    }

    fn row(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.conversation.read(cx);
        let last = chat.chat().entries.len();
        let working = chat.is_working();
        let entry = chat.chat().entries.get(ix).cloned();
        let turn = chat.chat().turn(ix);
        let pictures = chat.chat().pictures(&turn);
        let begins = turn.entries.start == ix;
        let pieces = Pieces::new(ix, self.selection.clone());
        let content = match &entry {
            Some(Entry::User(prompt)) => Some(entry::prompt(ix, prompt, &pieces, cx)),
            Some(Entry::Assistant(answer)) => {
                let text = self.parsed(ix, Part::Text, &answer.text);
                let thinking = self.parsed(ix, Part::Thinking, &answer.thinking);
                let is_last = ix + 1 == last;
                let place = AnswerPlace {
                    ix,
                    complete: !is_last || !working,
                    last: is_last,
                    pictures: match ix + 1 == turn.entries.end {
                        true => pictures,
                        false => Vec::new(),
                    },
                    turn,
                };
                let written = Written { text, thinking };
                entry::answer(place, answer, &written, &pieces, self, cx)
            }
            None => Some(self.progress(cx)),
        };
        // The steps of a closed turn take no room.
        let Some(content) = content else {
            return div().into_any_element();
        };
        div()
            .w_full()
            .px(MARGIN)
            .pt(px(match entry {
                _ if ix == 0 => 12.,
                // A new question begins a new part of the chat.
                Some(Entry::User(_)) => 28.,
                Some(Entry::Assistant(_)) if !begins => 4.,
                Some(Entry::Assistant(_)) | None => 16.,
            }))
            .child(div().w_full().max_w(COLUMN).mx_auto().child(content))
            .into_any_element()
    }

    /// The last row: what is going on, or why it does not go on.
    fn progress(&self, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.conversation.read(cx);
        let row = div().w_full().pb(px(12.));
        if let Some(problem) = chat.problem() {
            let bar = InfoBar::new(Severity::Danger, problem.title.clone())
                .description(problem.detail.clone());
            let bar = match problem.can_retry {
                true => bar.action(
                    Button::new("retry", "Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                ),
                false => bar,
            };
            return row.not_selecting().child(bar).into_any_element();
        }
        let answer = match chat.chat().entries.last() {
            Some(Entry::Assistant(answer)) => Some(answer),
            Some(Entry::User(_)) | None => None,
        };
        // Growing text and the line above the steps show that work goes on.
        let entries = &chat.chat().entries;
        let steps = chat.chat().turn(entries.len().saturating_sub(1)).has_steps;
        let visible = steps || answer.is_some_and(|answer| !answer.text.is_empty());
        if chat.is_working() && !visible {
            return row
                .child(
                    h_flex()
                        .gap_2()
                        .child(Spinner::new())
                        .child(Text::new("Thinking…").muted()),
                )
                .into_any_element();
        }
        row.into_any_element()
    }

    fn messages(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("messages")
            .key_context(MESSAGES)
            .track_focus(&self.reading)
            .on_action(cx.listener(|this, _: &oxigen_ui::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &oxigen_ui::SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &StopAnswer, _, cx| this.stop(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.watch_pointer(cx))
            .child(list(self.list.clone(), cx.processor(Self::row)).size_full())
            .children(self.scroll_position(cx))
            .children(self.jump(cx))
            .into_any_element()
    }

    /// Leads back to the latest message.
    fn jump(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let below =
            self.list.max_offset_for_scrollbar().y + self.list.scroll_px_offset_for_scrollbar().y;
        let away = below > px(40.) && !self.list.is_following_tail();
        let button = Button::icon_only("jump", IconName::ArrowDown, "Show the latest message")
            .style(ButtonStyle::Secondary)
            .on_click(cx.listener(|this, _, _, cx| {
                this.list.set_follow_mode(FollowMode::Tail);
                cx.notify();
            }));
        away.then(|| {
            h_flex()
                .absolute()
                .bottom(px(8.))
                .w_full()
                .justify_center()
                .child(div().not_selecting().child(button))
        })
    }

    /// What an empty chat shows above the message field.
    fn start(&self, cx: &mut Context<Self>) -> AnyElement {
        let start = if self.shared.connections.read(cx).all().is_empty() {
            EmptyState::new(
                IconName::Plug,
                "No models yet",
                "Connect a service with its API key, or a server on this computer.",
            )
            .action(
                Button::new("connect", "Add connection")
                    .primary()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatRequest::OpenSettings))),
            )
        } else {
            EmptyState::new(
                IconName::Message,
                "New chat",
                "Choose a folder if the model should work with your files.",
            )
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .justify_center()
            .child(start)
            .into_any_element()
    }

    /// Shows which part of a long chat is visible.
    fn scroll_position(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let height = self.list.viewport_bounds().size.height;
        let hidden = self.list.max_offset_for_scrollbar().y;
        if hidden <= px(1.) || height <= px(0.) {
            return None;
        }
        let length = (height / (height + hidden)).max(0.06);
        let progress = -self.list.scroll_px_offset_for_scrollbar().y / hidden;
        Some(
            div()
                .absolute()
                .right(px(3.))
                .w(px(5.))
                .top(relative(progress.clamp(0., 1.) * (1. - length)))
                .h(relative(length))
                .rounded_full()
                .bg(Theme::get(cx).colors.border_strong),
        )
    }

    /// The message field in a frame, with the folder above it.
    fn composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Theme::get(cx).colors;
        let focused = self.text.focus_handle(cx).is_focused(window);
        let files = self.attachments.iter().enumerate();
        let files: Vec<_> = files
            .map(|(ix, file)| self.attached(ix, file, cx))
            .collect();
        let field = v_flex()
            .w_full()
            .rounded(RADIUS_CARD)
            .border_1()
            .border_color(match focused {
                true => colors.accent,
                false => colors.border_strong,
            })
            .bg(colors.control)
            .when(!files.is_empty(), |field| {
                field.child(h_flex().flex_wrap().gap_2().px_3().pt_3().children(files))
            })
            .child(
                // Cuts off the outline of the text field with its round corners,
                // because the frame has one already.
                div().px(px(10.)).py(px(2.)).child(
                    div()
                        .overflow_hidden()
                        .child(div().mx(px(-8.)).my(px(-1.)).child(self.text.clone())),
                ),
            )
            .child(self.controls(cx));
        let frame = v_flex()
            .w_full()
            .p_1()
            .rounded(RADIUS_OVERLAY)
            .border_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .children(
                self.project(cx)
                    .map(|project| h_flex().pb_1().child(project)),
            )
            .child(field);
        v_flex()
            .key_context(COMPOSER)
            .on_action(cx.listener(|this, _: &SendMessage, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &StopAnswer, _, cx| this.stop(cx)))
            .on_action(cx.listener(|this, _: &PasteFiles, window, cx| this.paste(window, cx)))
            .flex_none()
            .w_full()
            .max_w(COLUMN + MARGIN * 2.)
            .mx_auto()
            .px(MARGIN)
            .pt_2()
            .pb_4()
            .child(frame)
    }

    fn attached(
        &self,
        ix: usize,
        file: &Attachment,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let remove = Button::icon_only(("remove", ix), IconName::Close, "Remove")
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.attachments.remove(ix);
                cx.notify();
            }));
        h_flex()
            .gap_1()
            .child(entry::attachment(ix, file, cx))
            .child(remove)
    }

    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let conversation = self.conversation.read(cx);
        let chat = conversation.chat();
        let working = conversation.is_working();
        let access = chat.project.as_ref().map(|_| chat.access);
        let model: SharedString = match &chat.model {
            Some(model) => self.shared.connections.read(cx).info(model).name.into(),
            None => "Choose a model".into(),
        };
        let empty = self.text.read(cx).text().trim().is_empty() && self.attachments.is_empty();

        let attach = Button::icon_only("attach", IconName::Plus, "Attach files")
            .on_click(cx.listener(|this, _, window, cx| this.choose_files(window, cx)));
        let model = Button::new("model", model)
            .ghost()
            .trailing_icon(IconName::ChevronDown)
            .tooltip("Choose a model")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatRequest::ChooseModel)));
        let main = match working {
            true => Button::icon_only("stop", IconName::Stop, "Stop")
                .danger()
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            false => Button::icon_only("send", IconName::ArrowUp, "Send")
                .primary()
                .disabled(empty)
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
        };
        let end = h_flex()
            .ml_auto()
            .gap_1()
            .children(access.map(|access| self.access(access, cx)))
            .child(main);
        h_flex()
            .w_full()
            .flex_wrap()
            .p(px(6.))
            .gap_1()
            .child(attach)
            .child(model)
            .child(end)
    }

    /// How much the model may do without asking.
    fn access(&self, current: AccessMode, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let menu = AccessMode::ALL.into_iter().fold(Menu::new(), |menu, mode| {
            let item = MenuItem::new(mode.label()).checked(mode == current);
            menu.item(item.on_select(
                cx.listener(move |this, _: &(), window, cx| this.set_access(mode, window, cx)),
            ))
        });
        let trigger = Button::new("access", current.label())
            .ghost()
            .trailing_icon(IconName::ChevronDown)
            .tooltip("What the model may do alone");
        let trigger = match current.icon() {
            Some(icon) => trigger.icon(icon),
            None => trigger,
        };
        MenuButton::new("access-menu", trigger, menu).align_end()
    }

    fn set_access(&mut self, access: AccessMode, window: &mut Window, cx: &mut Context<Self>) {
        self.write_next(window, cx);
        self.conversation
            .update(cx, |chat, cx| chat.set_access(access, cx));
        // The next chat begins with the same choice. Full access is given to
        // one chat only, so nobody has it by surprise.
        if access != AccessMode::Full {
            self.shared.settings.update(cx, |settings, cx| {
                settings.access = access;
                cx.notify();
            });
        }
    }

    /// Makes the message field as high as its text needs.
    fn fit_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        let width = self.text_width(window) - px(32.);
        let text = self.text.read(cx).text().to_owned();
        let run = window.text_style().to_run(text.len());
        let shaped =
            window
                .text_system()
                .shape_text(text.into(), px(13.), &[run], Some(width), None);
        // Text that cannot be measured can still be scrolled.
        let lines = shaped.map_or(0, |lines| {
            lines
                .iter()
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum()
        });
        let lines = lines.clamp(*LINES.start(), *LINES.end());
        if lines != self.lines {
            self.lines = lines;
            self.text.update(cx, |input, cx| {
                let current = std::mem::replace(input, TextInput::new(cx));
                *input = current.multiline(lines);
                cx.notify();
            });
        }
    }

    /// The width of the message field.
    fn text_width(&self, window: &Window) -> Pixels {
        let measured = self.width.get();
        let known = if measured > px(0.) {
            measured
        } else {
            window.viewport_size().width
        };
        (known - MARGIN * 2.).min(COLUMN)
    }

    /// The folder of the chat. It can be chosen until the chat has begun.
    fn project(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat = self.conversation.read(cx).chat();
        let project = chat.project.clone();
        let name = project.as_deref().map(name_of);
        if chat.setup.is_some() {
            let (name, project) = name.zip(project)?;
            let button = Button::new("folder", name)
                .ghost()
                .small()
                .icon(IconName::Folder)
                .tooltip("Show the folder")
                .on_click(move |_, _, cx| cx.reveal_path(&project));
            return Some(button.into_any_element());
        }
        let mut menu = Menu::new().item(
            MenuItem::new("No folder")
                .checked(project.is_none())
                .on_select(
                    cx.listener(|this, _: &(), window, cx| this.set_project(None, window, cx)),
                ),
        );
        for known in self.shared.settings.read(cx).projects.clone() {
            let item = MenuItem::new(name_of(&known)).checked(project.as_ref() == Some(&known));
            menu = menu.item(item.on_select(cx.listener(move |this, _: &(), window, cx| {
                this.set_project(Some(known.clone()), window, cx);
            })));
        }
        let menu = menu
            .separator()
            .item(MenuItem::new("Open folder…").on_select(
                cx.listener(|this, _: &(), window, cx| this.choose_project(window, cx)),
            ));
        let trigger = Button::new("project", name.unwrap_or_else(|| "No folder".to_owned()))
            .ghost()
            .small()
            .icon(IconName::Folder)
            .trailing_icon(IconName::ChevronDown)
            .tooltip("The folder the model works in");
        Some(MenuButton::new("projects", trigger, menu).into_any_element())
    }
}

/// The last part of a path, as people call the file or the folder.
pub fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scroll_with_pointer(window);
        self.selection.borrow_mut().begin_frame();
        self.fit_text(window, cx);
        let accent = Theme::get(cx).colors.accent_soft;
        let begun = !self.conversation.read(cx).chat().entries.is_empty();
        let width = self.width.clone();
        v_flex()
            .id("chat")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(accent))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.attach_files(files.paths().to_vec(), window, cx);
            }))
            .child(
                canvas(
                    move |bounds, _, _| width.set(bounds.size.width),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(match begun {
                true => self.messages(cx),
                false => self.start(cx),
            })
            .child(self.composer(window, cx))
    }
}
