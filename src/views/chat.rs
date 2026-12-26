//! One chat with its message field.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{
    AnyElement, App, AppContext, ClipboardEntry, Context, Entity, EventEmitter, ExternalPaths,
    Focusable, FollowMode, InteractiveElement, IntoElement, KeyBinding, ListAlignment, ListState,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, Subscription, Window, actions,
    div, list, prelude::*, px, relative,
};
use oxigen_ui::{
    Button, Clickable, Disableable, EmptyState, IconName, InfoBar, Menu, MenuButton, MenuItem,
    Select, Severity, Sizable, Spinner, Text, TextInput, Theme, Toast, h_flex, v_flex,
};

use super::entry::{self, AnswerPlace};
use crate::{
    access::AccessMode,
    chat::{Attachment, Entry, Prompt},
    conversation::{Conversation, Shared},
    markdown::{self, Block},
    store::AttachError,
};

const COMPOSER: &str = "Composer";
/// Text gets hard to read in longer lines.
const COLUMN: gpui::Pixels = px(760.);

actions!(chat, [SendMessage, StopAnswer, PasteFiles]);

pub fn bind_keys(cx: &mut App) {
    // The message field is a text field inside of the composer.
    let field = Some("Composer > TextInput");
    cx.bind_keys([
        KeyBinding::new("enter", SendMessage, field),
        KeyBinding::new("shift-enter", oxigen_ui::Enter, field),
        KeyBinding::new(shortcut!("v"), PasteFiles, field),
        KeyBinding::new("escape", StopAnswer, Some(COMPOSER)),
    ]);
}

/// What the chat asks the window to do.
pub enum ChatRequest {
    ChooseModel,
    OpenSettings,
}

pub struct ChatView {
    conversation: Entity<Conversation>,
    shared: Shared,
    text: Entity<TextInput>,
    attachments: Vec<Attachment>,
    list: ListState,
    /// The answers in parsed form, with the length of the text they came from.
    parsed: HashMap<usize, (usize, Rc<Vec<Block>>)>,
    /// The calls whose details are visible.
    open: HashSet<String>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<ChatRequest> for ChatView {}

impl ChatView {
    pub fn new(conversation: Entity<Conversation>, shared: Shared, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("Write a message")
                .multiline(3)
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

    pub fn waits_for_approval(&self, call: &str, cx: &App) -> bool {
        self.conversation.read(cx).waits_for_approval(call)
    }

    pub fn is_working(&self, cx: &App) -> bool {
        self.conversation.read(cx).is_working()
    }

    pub fn is_open(&self, call: &str) -> bool {
        self.open.contains(call)
    }

    pub fn toggle(&mut self, call: &str, cx: &mut Context<Self>) {
        if !self.open.remove(call) {
            self.open.insert(call.to_owned());
        }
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
        } else {
            self.list.splice(known..known, rows - known);
        }
        self.list.remeasure_items(rows.saturating_sub(3)..rows);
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
        self.prompt(true, window, cx, |this, paths, _, cx| {
            if let Some(path) = paths.into_iter().next() {
                this.set_project(Some(path), cx);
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

    fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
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
    fn parsed(&mut self, ix: usize, text: &str) -> Rc<Vec<Block>> {
        match self.parsed.get(&ix) {
            Some((length, blocks)) if *length == text.len() => blocks.clone(),
            _ => {
                let blocks = Rc::new(markdown::parse(text));
                self.parsed.insert(ix, (text.len(), blocks.clone()));
                blocks
            }
        }
    }

    fn row(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.conversation.read(cx);
        let last = chat.chat().entries.len();
        let working = chat.is_working();
        let entry = chat.chat().entries.get(ix).cloned();
        let content = match &entry {
            Some(Entry::User(prompt)) => entry::prompt(ix, prompt, cx),
            Some(Entry::Assistant(answer)) => {
                let blocks = self.parsed(ix, &answer.text);
                let is_last = ix + 1 == last;
                let place = AnswerPlace {
                    ix,
                    complete: !is_last || !working,
                    last: is_last,
                };
                entry::answer(place, answer, &blocks, self, cx)
            }
            None => self.progress(cx),
        };
        div()
            .w_full()
            .px(px(24.))
            .pt(px(if ix == 0 { 12. } else { 16. }))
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
            return row.child(bar).into_any_element();
        }
        let answer = match chat.chat().entries.last() {
            Some(Entry::Assistant(answer)) => Some(answer),
            Some(Entry::User(_)) | None => None,
        };
        // Growing text and running actions show by themselves that work goes on.
        let visible = answer.is_some_and(|answer| {
            let running = answer.calls.iter().any(|call| call.outcome.is_none());
            running || (!answer.text.is_empty() && answer.calls.is_empty())
        });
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

    fn content(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.conversation.read(cx).chat().entries.is_empty() {
            return div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(list(self.list.clone(), cx.processor(Self::row)).size_full())
                .children(self.scroll_position(cx))
                .into_any_element();
        }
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

    fn composer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let files: Vec<_> = self.attachments.iter().enumerate().collect();
        let files: Vec<_> = files
            .into_iter()
            .map(|(ix, file)| {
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
            })
            .collect();
        v_flex()
            .key_context(COMPOSER)
            .on_action(cx.listener(|this, _: &SendMessage, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &StopAnswer, _, cx| this.stop(cx)))
            .on_action(cx.listener(|this, _: &PasteFiles, window, cx| this.paste(window, cx)))
            .flex_none()
            .w_full()
            .max_w(COLUMN + px(48.))
            .mx_auto()
            .px(px(24.))
            .pt_2()
            .pb_4()
            .gap_2()
            .when(!files.is_empty(), |composer| {
                composer.child(h_flex().flex_wrap().gap_3().children(files))
            })
            .child(self.text.clone())
            .child(self.controls(cx))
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

        let attach = Button::icon_only("attach", IconName::Attachment, "Attach files")
            .on_click(cx.listener(|this, _, window, cx| this.choose_files(window, cx)));
        let access = access.map(|access| {
            let select = Select::new("access", AccessMode::ALL, access).on_change(cx.listener(
                |this, access: &AccessMode, _, cx| {
                    let access = *access;
                    this.conversation
                        .update(cx, |chat, cx| chat.set_access(access, cx));
                    // The next chat begins with the same choice. Full access
                    // is given to one chat only, so nobody has it by surprise.
                    if access != AccessMode::Full {
                        this.shared.settings.update(cx, |settings, cx| {
                            settings.access = access;
                            cx.notify();
                        });
                    }
                },
            ));
            div().flex_none().w(px(190.)).child(select)
        });
        let model = Button::new("model", model)
            .ghost()
            .trailing_icon(IconName::ChevronDown)
            .tooltip("Choose a model")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatRequest::ChooseModel)));
        let main = match working {
            true => Button::new("stop", "Stop")
                .icon(IconName::Stop)
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            false => Button::new("send", "Send")
                .primary()
                .disabled(empty)
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
        };
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(attach)
            .child(self.project(cx))
            .children(access)
            .child(h_flex().ml_auto().gap_2().child(model).child(main))
    }

    /// The folder of the chat. It can be chosen until the chat has begun.
    fn project(&self, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.conversation.read(cx).chat();
        let project = chat.project.clone();
        let name = project.as_deref().map(name_of);
        if chat.setup.is_some() {
            let Some((name, project)) = name.zip(project) else {
                return div().into_any_element();
            };
            return Button::new("folder", name)
                .ghost()
                .icon(IconName::Folder)
                .tooltip("Show the folder")
                .on_click(move |_, _, cx| cx.reveal_path(&project))
                .into_any_element();
        }
        let mut menu = Menu::new().item(
            MenuItem::new("No folder")
                .checked(project.is_none())
                .on_select(cx.listener(|this, _: &(), _, cx| this.set_project(None, cx))),
        );
        for known in self.shared.settings.read(cx).projects.clone() {
            let item = MenuItem::new(name_of(&known)).checked(project.as_ref() == Some(&known));
            menu = menu.item(item.on_select(cx.listener(move |this, _: &(), _, cx| {
                this.set_project(Some(known.clone()), cx);
            })));
        }
        let menu = menu
            .separator()
            .item(MenuItem::new("Open folder…").on_select(
                cx.listener(|this, _: &(), window, cx| this.choose_project(window, cx)),
            ));
        let trigger = Button::new("project", name.unwrap_or_else(|| "No folder".to_owned()))
            .icon(IconName::Folder)
            .trailing_icon(IconName::ChevronDown);
        MenuButton::new("projects", trigger, menu).into_any_element()
    }
}

/// The last part of a path, as people call the file or the folder.
pub fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = Theme::get(cx).colors.accent_soft;
        v_flex()
            .id("chat")
            .flex_1()
            .min_h_0()
            .w_full()
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(accent))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.attach_files(files.paths().to_vec(), window, cx);
            }))
            .child(self.content(cx))
            .child(self.composer(cx))
    }
}
