//! The window: the list of chats, and the chat or the settings next to it.

use std::{collections::HashMap, io, path::PathBuf, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, ClickEvent, Context, DismissEvent,
    Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent,
    ParentElement, Pixels, Render, SharedString, Styled, Subscription, Task, Window, actions, div,
    px,
};
use oxigen_ui::{
    AppFrame, Button, Clickable, ColorMode, Command, CommandPalette, Dialog, EmptyState, Field,
    IconName, InputEvent, Menu, MenuButton, MenuItem, Selectable, Severity, Sidebar, SidebarIcons,
    SidebarItem, SidebarLayout, Spinner, TextInput, Theme, TitleBar, Toast, v_flex,
};

use crate::{
    chat::{Chat, ChatId, ModelRef},
    connections::{Connections, KeyNotSaved},
    conversation::{Changed, Conversation, Shared},
    store::{Saved, Store, ThemeChoice},
    views::{
        chat::{ChatRequest, ChatView, name_of},
        chat_list::{ChatList, ChatRow},
        picture::Lightbox,
        settings::{ChooseImageModel, SettingsView},
    },
};

/// Commands need a moment to end before the app is gone.
const QUIT_DELAY: Duration = Duration::from_millis(120);
const NARROW: Pixels = px(720.);
const DRAWER: Pixels = px(260.);
const DRAWER_TIME: Duration = Duration::from_millis(160);

actions!(
    workbench,
    [
        NewChat,
        OpenSettings,
        ToggleSidebar,
        ChooseModel,
        RenameChat,
        DeleteChat,
        Quit
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(shortcut!("n"), NewChat, None),
        KeyBinding::new(shortcut!(","), OpenSettings, None),
        KeyBinding::new(shortcut!("b"), ToggleSidebar, None),
        KeyBinding::new(shortcut!("m"), ChooseModel, None),
        KeyBinding::new("f2", RenameChat, None),
        KeyBinding::new(shortcut!("q"), Quit, None),
    ]);
    if cfg!(target_os = "macos") {
        bind_mac_text_keys(cx);
    }
    crate::views::chat::bind_keys(cx);
}

/// The library binds the keys of text fields to Ctrl only.
fn bind_mac_text_keys(cx: &mut App) {
    let field = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("cmd-a", oxigen_ui::SelectAll, field),
        KeyBinding::new("cmd-c", oxigen_ui::Copy, field),
        KeyBinding::new("cmd-x", oxigen_ui::Cut, field),
        KeyBinding::new("cmd-v", oxigen_ui::Paste, field),
        KeyBinding::new("cmd-z", oxigen_ui::Undo, field),
        KeyBinding::new("cmd-shift-z", oxigen_ui::Redo, field),
        KeyBinding::new("cmd-left", oxigen_ui::Home, field),
        KeyBinding::new("cmd-right", oxigen_ui::End, field),
        KeyBinding::new("alt-left", oxigen_ui::WordLeft, field),
        KeyBinding::new("alt-right", oxigen_ui::WordRight, field),
        KeyBinding::new("alt-backspace", oxigen_ui::DeleteWordLeft, field),
    ]);
}

enum Content {
    Loading,
    Failed(SharedString),
    Ready(Box<Desk>),
}

pub struct Workbench {
    store: Store,
    content: Content,
    collapsed: bool,
    /// Whether the window has little room for the sidebar. It covers the chat
    /// then while it is not collapsed.
    narrow: bool,
    drawer: FocusHandle,
    /// The latest write. Each one waits for the one before.
    saving: Option<Task<()>>,
    failures: async_channel::Sender<io::Error>,
    _reporting: Task<()>,
    _quitting: Subscription,
    _resizing: Subscription,
}

/// Everything that exists once the data was read.
struct Desk {
    shared: Shared,
    /// The chats that have begun, the latest first.
    chats: Vec<Entity<Conversation>>,
    views: HashMap<ChatId, Entity<ChatView>>,
    place: Place,
    settings: Entity<SettingsView>,
    palette: Option<(Entity<CommandPalette>, Subscription)>,
    renaming: Option<Renaming>,
    lightbox: Option<(Entity<Lightbox>, Subscription)>,
    /// Watches the chats by their id.
    watching: HashMap<ChatId, [Subscription; 2]>,
    _subscriptions: [Subscription; 3],
}

/// The dialog for a new name.
struct Renaming {
    conversation: Entity<Conversation>,
    input: Entity<TextInput>,
    focused: bool,
    _submit: Subscription,
}

#[derive(Clone)]
enum Place {
    Chat(Entity<ChatView>),
    Settings,
}

#[derive(Clone, Copy)]
enum ModelUse {
    Chat,
    /// The default for pictures.
    Pictures,
    /// Only the picture that waits in the current chat.
    ThisPicture,
}

impl Workbench {
    pub fn new(store: Store, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (failures, reports) = async_channel::unbounded::<io::Error>();
        let reporting = cx.spawn_in(window, async move |this, cx| {
            while let Ok(error) = reports.recv().await {
                let shown = this.update_in(cx, |_, window, cx| {
                    Toast::new(Severity::Danger, "Could not save the latest changes")
                        .description(error.to_string())
                        .show(window, cx);
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        let quitting = cx.on_app_quit(|this, cx| {
            this.stop_all(cx);
            let saving = this.saving.take();
            let delay = cx.background_executor().timer(QUIT_DELAY);
            async move {
                if let Some(saving) = saving {
                    saving.await;
                }
                delay.await;
            }
        });
        let mut workbench = Self {
            store,
            content: Content::Loading,
            collapsed: false,
            narrow: false,
            drawer: cx.focus_handle(),
            saving: None,
            failures,
            _reporting: reporting,
            _quitting: quitting,
            _resizing: cx.observe_window_bounds(window, Self::fit),
        };
        workbench.load(window, cx);
        workbench
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content = Content::Loading;
        cx.notify();
        let store = self.store.clone();
        let loading = cx.background_executor().spawn(async move { store.load() });
        cx.spawn_in(window, async move |this, cx| {
            let saved = loading.await;
            // The window may have been closed in the meantime.
            this.update_in(cx, |this, window, cx| {
                match saved {
                    Ok(saved) => this.open(saved, window, cx),
                    Err(error) => this.content = Content::Failed(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open(&mut self, saved: Saved, window: &mut Window, cx: &mut Context<Self>) {
        if saved.unreadable > 0 {
            Toast::new(Severity::Warning, "Some data could not be read")
                .description("The files were kept with the ending “broken”.")
                .show(window, cx);
        }
        apply_theme(saved.settings.theme, cx);
        let settings = cx.new(|_| saved.settings);
        let connections = cx.new(|cx| Connections::new(settings.clone(), cx));
        let shared = Shared {
            store: self.store.clone(),
            settings,
            connections,
        };
        let page = cx.new(|cx| SettingsView::new(shared.clone(), cx));
        let subscriptions = [
            cx.observe(&shared.settings, |this, settings, cx| {
                let settings = settings.read(cx).clone();
                apply_theme(settings.theme, cx);
                this.save(cx, move |store| store.save_settings(&settings));
            }),
            cx.subscribe_in(
                &shared.connections,
                window,
                |_, _, _: &KeyNotSaved, window, cx| {
                    Toast::new(Severity::Warning, "The API key could not be saved")
                        .description("It works until the app is closed.")
                        .show(window, cx);
                },
            ),
            cx.subscribe_in(
                &page,
                window,
                |this, _, _: &ChooseImageModel, window, cx| {
                    this.choose_model(ModelUse::Pictures, window, cx);
                },
            ),
        ];
        let mut desk = Desk {
            shared,
            chats: Vec::new(),
            views: HashMap::new(),
            place: Place::Settings,
            settings: page,
            palette: None,
            renaming: None,
            lightbox: None,
            watching: HashMap::new(),
            _subscriptions: subscriptions,
        };
        for chat in saved.chats {
            let conversation = desk.watch(chat, window, cx);
            desk.chats.push(conversation);
        }
        desk.sort(cx);
        self.content = Content::Ready(Box::new(desk));
        self.new_chat(window, cx);
    }

    fn desk(&mut self) -> Option<&mut Desk> {
        match &mut self.content {
            Content::Ready(desk) => Some(desk),
            Content::Loading | Content::Failed(_) => None,
        }
    }

    /// Writes in the background, in the order of the calls.
    fn save(
        &mut self,
        cx: &mut Context<Self>,
        write: impl FnOnce(&Store) -> io::Result<()> + Send + 'static,
    ) {
        let before = self.saving.take();
        let (store, failures) = (self.store.clone(), self.failures.clone());
        self.saving = Some(cx.background_executor().spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            if let Err(error) = write(&store) {
                // Without a window there is nobody to tell.
                failures.send(error).await.ok();
            }
        }));
    }

    fn save_chat(&mut self, conversation: &Entity<Conversation>, cx: &mut Context<Self>) {
        let chat = conversation.read(cx).chat().clone();
        // An empty chat is not worth keeping.
        if chat.setup.is_none() {
            return;
        }
        if let Some(desk) = self.desk() {
            if !desk.chats.contains(conversation) {
                desk.chats.push(conversation.clone());
            }
            desk.sort(cx);
        }
        self.save(cx, move |store| store.save_chat(&chat));
        cx.notify();
    }

    fn stop_all(&mut self, cx: &mut Context<Self>) {
        let chats = self.desk().map(|desk| desk.chats.clone());
        for conversation in chats.unwrap_or_default() {
            if conversation.read(cx).is_working() {
                conversation.update(cx, |chat, cx| chat.stop(cx));
                let chat = conversation.read(cx).chat().clone();
                self.save(cx, move |store| store.save_chat(&chat));
            }
        }
    }

    /// Opens an empty chat in the folder of the current one. A message that was
    /// not sent yet stays where it is.
    fn new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk() else { return };
        let settings = desk.shared.settings.read(cx);
        let (model, access) = (settings.model.clone(), settings.access);
        let conversation = match desk.draft(cx) {
            Some(draft) => {
                if let (None, Some(model)) = (&draft.read(cx).chat().model, model) {
                    draft.update(cx, |chat, cx| chat.set_model(model, cx));
                }
                draft
            }
            None => {
                let current = desk.current(cx);
                let project = current.and_then(|chat| chat.read(cx).chat().project.clone());
                desk.watch(Chat::new(project, model, access), window, cx)
            }
        };
        self.show(conversation, window, cx);
    }

    fn show(
        &mut self,
        conversation: Entity<Conversation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(desk) = self.desk() else { return };
        let id = conversation.read(cx).chat().id.clone();
        let shared = desk.shared.clone();
        let view = desk.views.entry(id.clone()).or_insert_with(|| {
            let view = cx.new(|cx| ChatView::new(conversation, shared, cx));
            let requests =
                cx.subscribe_in(
                    &view,
                    window,
                    |this, _, request, window, cx| match request {
                        ChatRequest::ChooseModel => this.choose_model(ModelUse::Chat, window, cx),
                        ChatRequest::ChooseImageModel => {
                            this.choose_model(ModelUse::ThisPicture, window, cx);
                        }
                        ChatRequest::OpenSettings => this.connect(window, cx),
                        ChatRequest::ShowPicture(path) => {
                            this.show_picture(path.clone(), window, cx);
                        }
                    },
                );
            // Lives as long as the view, which is the only one that sends.
            requests.detach();
            view
        });
        let view = view.clone();
        desk.place = Place::Chat(view.clone());
        self.collapsed |= self.narrow;
        view.update(cx, |view, cx| view.focus(window, cx));
        cx.notify();
    }

    fn show_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(desk) = self.desk() {
            desk.place = Place::Settings;
            self.collapsed |= self.narrow;
            cx.notify();
        }
    }

    /// Shows the settings with the dialog for a new connection.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(cx);
        if let Some(desk) = self.desk() {
            desk.settings
                .update(cx, |settings, cx| settings.open_form(None, window, cx));
        }
    }

    fn choose_model(&mut self, purpose: ModelUse, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk() else { return };
        let connections = desk.shared.connections.read(cx);
        let choices = match purpose {
            ModelUse::Chat => connections.writers(),
            ModelUse::Pictures | ModelUse::ThisPicture => connections.painters(),
        };
        if choices.is_empty() {
            Toast::new(Severity::Info, "There are no models yet")
                .description("Add a connection, or wait until its models are loaded.")
                .show(window, cx);
            return self.show_settings(cx);
        }
        let commands: Vec<_> = choices
            .into_iter()
            .map(|(model, name)| {
                Command::new(
                    name,
                    cx.listener(move |this, _: &(), _, cx| {
                        this.set_model(purpose, model.clone(), cx);
                    }),
                )
            })
            .collect();
        let palette = cx.new(|cx| CommandPalette::new(commands, window, cx));
        let closing = cx.subscribe_in(&palette, window, |this, _, _: &DismissEvent, window, cx| {
            if let Some(desk) = this.desk() {
                desk.palette = None;
                if let Place::Chat(view) = &desk.place {
                    view.update(cx, |view, cx| view.write_next(window, cx));
                }
            }
            cx.notify();
        });
        if let Some(desk) = self.desk() {
            desk.palette = Some((palette, closing));
        }
        cx.notify();
    }

    fn show_picture(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let lightbox = cx.new(|cx| Lightbox::new(path, window, cx));
        let closing = cx.subscribe_in(
            &lightbox,
            window,
            |this, _, _: &DismissEvent, window, cx| {
                if let Some(desk) = this.desk() {
                    desk.lightbox = None;
                }
                this.focus_place(window, cx);
                cx.notify();
            },
        );
        if let Some(desk) = self.desk() {
            desk.lightbox = Some((lightbox, closing));
        }
        cx.notify();
    }

    fn set_model(&mut self, purpose: ModelUse, model: ModelRef, cx: &mut Context<Self>) {
        let Some(desk) = self.desk() else { return };
        let conversation = desk.current(cx);
        desk.shared.settings.update(cx, |settings, cx| {
            match purpose {
                ModelUse::Chat => settings.model = Some(model.clone()),
                ModelUse::Pictures => settings.image_model = Some(model.clone()),
                ModelUse::ThisPicture => return,
            }
            cx.notify();
        });
        let Some(conversation) = conversation else {
            return;
        };
        conversation.update(cx, |chat, cx| match purpose {
            ModelUse::Chat => chat.set_model(model, cx),
            ModelUse::ThisPicture => chat.paint_with(model, cx),
            ModelUse::Pictures => {}
        });
    }

    fn begun(&mut self, cx: &App) -> Option<Entity<Conversation>> {
        self.desk()?.begun(cx)
    }

    fn begin_rename(&mut self, conversation: Entity<Conversation>, cx: &mut Context<Self>) {
        let title = conversation.read(cx).chat().title.clone();
        let input = cx.new(|cx| TextInput::new(cx).initial(title));
        let submit = cx.subscribe(&input, |this, _, event, cx| {
            if *event == InputEvent::Submit {
                this.finish_rename(cx);
            }
        });
        if let Some(desk) = self.desk() {
            desk.renaming = Some(Renaming {
                conversation,
                input,
                focused: false,
                _submit: submit,
            });
        }
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.desk().and_then(|desk| desk.renaming.take()) else {
            return;
        };
        let title = renaming.input.read(cx).text().trim().to_owned();
        if !title.is_empty() {
            renaming
                .conversation
                .update(cx, |chat, cx| chat.rename(title, cx));
        }
        cx.notify();
    }

    /// Moves the focus into the dialog, once it is drawn for the first time.
    fn focus_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let renaming = self.desk().and_then(|desk| desk.renaming.as_mut());
        let Some(renaming) = renaming.filter(|open| !open.focused) else {
            return;
        };
        renaming.focused = true;
        let focus = renaming.input.focus_handle(cx);
        // The dialog itself takes the focus after this frame.
        window.defer(cx, move |window, cx| {
            window.defer(cx, move |window, cx| {
                focus.focus(window, cx);
                window.dispatch_action(Box::new(oxigen_ui::SelectAll), cx);
            });
        });
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(desk) = self.desk() {
            desk.renaming = None;
        }
        cx.notify();
    }

    /// Deletes at once and offers to undo.
    fn delete_chat(
        &mut self,
        conversation: &Entity<Conversation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(desk) = self.desk() else { return };
        let open = desk.current(cx).as_ref() == Some(conversation);
        if conversation.read(cx).is_working() {
            conversation.update(cx, |chat, cx| chat.stop(cx));
        }
        let chat = conversation.read(cx).chat().clone();
        desk.chats.retain(|known| known != conversation);
        desk.views.remove(&chat.id);
        desk.watching.remove(&chat.id);
        let id = chat.id.clone();
        self.save(cx, move |store| store.delete_chat(&id));
        if open {
            self.new_chat(window, cx);
        }
        cx.notify();
        let undo = cx.listener(move |this, _: &(), window, cx| {
            this.restore(chat.clone(), open, window, cx);
        });
        Toast::new(Severity::Info, "Chat deleted")
            .action("Undo", undo)
            .show(window, cx);
    }

    /// Brings a deleted chat back, and opens it if it was `open` before.
    fn restore(&mut self, chat: Chat, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk() else { return };
        // The button can be pressed twice.
        if desk.watching.contains_key(&chat.id) {
            return;
        }
        let conversation = desk.watch(chat, window, cx);
        self.save_chat(&conversation, cx);
        if open {
            self.show(conversation, window, cx);
        }
    }

    /// Folds the sidebar when the window gets narrow, and unfolds it again.
    fn fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let narrow = window.viewport_size().width < NARROW;
        if narrow != self.narrow {
            self.narrow = narrow;
            self.collapsed = narrow;
            cx.notify();
        }
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.collapsed = !self.collapsed;
        if self.narrow {
            match self.collapsed {
                true => self.focus_place(window, cx),
                false => self.drawer.focus(window, cx),
            }
        }
        cx.notify();
    }

    /// Goes back from the drawer to what it covered.
    fn focus_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.desk().map(|desk| desk.place.clone());
        if let Some(Place::Chat(view)) = place {
            view.update(cx, |view, cx| view.focus(window, cx));
        }
    }

    /// The whole sidebar above the darkened content of a narrow window.
    fn drawer(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.narrow || self.collapsed {
            return None;
        }
        let colors = Theme::get(cx).colors;
        let sidebar = self.sidebar(false, window, cx).width(DRAWER);
        // A sidebar comes only with a title bar next to it. The panel cuts it off.
        let layout = div()
            .flex()
            .flex_none()
            .h_full()
            .w(DRAWER + NARROW)
            .child(SidebarLayout::new(sidebar, TitleBar::new()));
        let panel = div()
            .id("panel")
            .track_focus(&self.drawer)
            // A key binding would win over a menu that is open in the panel.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.toggle_sidebar(window, cx);
                }
            }))
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .absolute()
            .top_0()
            .bottom_0()
            .w(DRAWER)
            .flex()
            .overflow_hidden()
            .bg(colors.background)
            .shadow_lg()
            .child(layout)
            .with_animation(
                "slide",
                Animation::new(DRAWER_TIME).with_easing(gpui::ease_out_quint()),
                |panel, progress| panel.left(DRAWER * (progress - 1.)),
            );
        let scrim = div()
            .id("drawer")
            .occlude()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(colors.scrim)
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_sidebar(window, cx);
            }));
        Some(scrim.child(panel))
    }

    fn sidebar(&self, collapsed: bool, window: &Window, cx: &mut Context<Self>) -> Sidebar {
        let sidebar = Sidebar::new()
            .title(IconName::Workspaces, "AI Workbench")
            // The chats are things of the person, so colors would suggest a meaning.
            .icons(SidebarIcons::Plain)
            .collapsed(collapsed)
            .on_toggle(cx.listener(|this, _: &bool, window, cx| this.toggle_sidebar(window, cx)));
        let sidebar = match collapsed {
            true => self.rail(sidebar, cx),
            false => sidebar.header(self.chat_list(cx).render(window)),
        };
        let Content::Ready(desk) = &self.content else {
            return sidebar;
        };
        let settings = SidebarItem::new(IconName::Settings, "Settings")
            .selected(matches!(desk.place, Place::Settings))
            .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx)));
        sidebar.footer([settings])
    }

    /// The chats as icons only.
    fn rail(&self, sidebar: Sidebar, cx: &mut Context<Self>) -> Sidebar {
        let new = SidebarItem::new(IconName::Plus, "New chat")
            .on_click(cx.listener(|this, _, window, cx| this.new_chat(window, cx)));
        let mut sidebar = sidebar.items([new]);
        let Content::Ready(desk) = &self.content else {
            return sidebar;
        };
        let current = desk.current(cx);
        for (project, chats) in desk.groups(cx) {
            let items: Vec<_> = chats
                .into_iter()
                .map(|conversation| {
                    let state = conversation.read(cx);
                    SidebarItem::new(chat_icon(state), state.chat().title.clone())
                        .selected(current.as_ref() == Some(&conversation))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show(conversation.clone(), window, cx);
                        }))
                })
                .collect();
            sidebar = sidebar.section(group_title(project), items);
        }
        sidebar
    }

    /// The chats with their titles and menus.
    fn chat_list(&self, cx: &mut Context<Self>) -> ChatList {
        let new = cx.listener(|this, _: &ClickEvent, window, cx| this.new_chat(window, cx));
        let mut list = ChatList::new(ChatRow::new("new", IconName::Plus, "New chat", new));
        let Content::Ready(desk) = &self.content else {
            return list;
        };
        let current = desk.current(cx);
        for (project, chats) in desk.groups(cx) {
            let rows: Vec<_> = chats
                .into_iter()
                .map(|conversation| {
                    let state = conversation.read(cx);
                    let id = SharedString::from(state.chat().id.as_str().to_owned());
                    let (icon, title) = (chat_icon(state), state.chat().title.clone());
                    let selected = current.as_ref() == Some(&conversation);
                    let menu = chat_menu(&conversation, cx);
                    let open = cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show(conversation.clone(), window, cx);
                    });
                    ChatRow::new(id, icon, title, open)
                        .selected(selected)
                        .menu(menu)
                })
                .collect();
            list = list.section(group_title(project), rows);
        }
        list
    }

    fn title_bar(&self, cx: &App) -> TitleBar {
        let bar = TitleBar::new();
        let Content::Ready(desk) = &self.content else {
            return bar;
        };
        let Some(conversation) = desk.begun(cx) else {
            return bar;
        };
        let menu = Menu::new()
            .item(MenuItem::action("Rename…", RenameChat))
            .separator()
            .item(MenuItem::action("Delete", DeleteChat).danger());
        let more = Button::icon_only("more", IconName::More, "More");
        bar.title(conversation.read(cx).chat().title.clone())
            .trailing(MenuButton::new("chat-menu", more, menu).align_end())
    }

    fn main(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.content {
            Content::Loading => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Content::Failed(reason) => v_flex()
                .flex_1()
                .justify_center()
                .child(
                    EmptyState::new(
                        IconName::TriangleAlert,
                        "Could not open your chats",
                        reason.clone(),
                    )
                    .action(
                        Button::new("retry", "Try again")
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
                )
                .into_any_element(),
            Content::Ready(desk) => match &desk.place {
                Place::Chat(view) => view.clone().into_any_element(),
                Place::Settings => desk.settings.clone().into_any_element(),
            },
        }
    }

    fn rename_dialog(&self, input: &Entity<TextInput>, cx: &mut Context<Self>) -> Dialog {
        Dialog::new("rename", "Rename chat")
            .child(Field::new("Name", input.clone()))
            .action(
                Button::new("cancel", "Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx))),
            )
            .action(
                Button::new("rename", "Rename")
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.finish_rename(cx))),
            )
            .on_close(cx.listener(|this, _: &(), _, cx| this.cancel_rename(cx)))
    }
}

fn chat_icon(conversation: &Conversation) -> IconName {
    match (conversation.needs_attention(), conversation.is_working()) {
        (true, _) => IconName::Hand,
        (false, true) => IconName::MessageDots,
        (false, false) => IconName::Message,
    }
}

fn group_title(project: Option<PathBuf>) -> String {
    project.map_or_else(|| "Chats".to_owned(), |path| name_of(&path))
}

/// The menu of a chat in the list, which need not be the one that is open.
fn chat_menu(conversation: &Entity<Conversation>, cx: &Context<Workbench>) -> Menu {
    let (renamed, deleted) = (conversation.clone(), conversation.clone());
    let rename = MenuItem::new("Rename…").on_select(cx.listener(move |this, _: &(), _, cx| {
        this.begin_rename(renamed.clone(), cx);
    }));
    let delete =
        MenuItem::new("Delete")
            .danger()
            .on_select(cx.listener(move |this, _: &(), window, cx| {
                this.delete_chat(&deleted, window, cx);
            }));
    Menu::new().item(rename).separator().item(delete)
}

fn apply_theme(choice: ThemeChoice, cx: &mut App) {
    let mode = match choice {
        ThemeChoice::System => ColorMode::System,
        ThemeChoice::Light => ColorMode::Light,
        ThemeChoice::Dark => ColorMode::Dark,
    };
    Theme::update(cx, |appearance| appearance.mode = mode);
}

impl Desk {
    /// Saves the chat and updates the list whenever it changes.
    fn watch(
        &mut self,
        chat: Chat,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Entity<Conversation> {
        let id = chat.id.clone();
        let shared = self.shared.clone();
        let conversation = cx.new(|_| Conversation::new(chat, shared));
        let subscriptions = [
            cx.subscribe_in(&conversation, window, |this, chat, _: &Changed, _, cx| {
                this.save_chat(chat, cx);
            }),
            cx.observe(&conversation, |_, _, cx| cx.notify()),
        ];
        self.watching.insert(id, subscriptions);
        conversation
    }

    fn current(&self, cx: &App) -> Option<Entity<Conversation>> {
        match &self.place {
            Place::Chat(view) => Some(view.read(cx).conversation().clone()),
            Place::Settings => None,
        }
    }

    /// The current chat, if it has a message.
    fn begun(&self, cx: &App) -> Option<Entity<Conversation>> {
        self.current(cx)
            .filter(|current| self.chats.contains(current))
    }

    /// The chat that was opened but has no message yet.
    fn draft(&self, cx: &App) -> Option<Entity<Conversation>> {
        let open = self.views.values();
        open.map(|view| view.read(cx).conversation().clone())
            .find(|conversation| !self.chats.contains(conversation))
    }

    fn sort(&mut self, cx: &App) {
        self.chats
            .sort_by_key(|chat| std::cmp::Reverse(chat.read(cx).chat().updated));
    }

    /// The chats by folder, in the order of their latest message.
    fn groups(&self, cx: &App) -> Vec<(Option<PathBuf>, Vec<Entity<Conversation>>)> {
        let mut groups: Vec<(Option<PathBuf>, Vec<Entity<Conversation>>)> = Vec::new();
        for conversation in &self.chats {
            let project = &conversation.read(cx).chat().project;
            match groups.iter_mut().find(|(known, _)| known == project) {
                Some((_, chats)) => chats.push(conversation.clone()),
                None => groups.push((project.clone(), vec![conversation.clone()])),
            }
        }
        groups
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_name(window, cx);
        let (palette, renaming, lightbox) = match &self.content {
            Content::Ready(desk) => (
                desk.palette.as_ref().map(|(palette, _)| palette.clone()),
                desk.renaming.as_ref().map(|open| open.input.clone()),
                desk.lightbox.as_ref().map(|(lightbox, _)| lightbox.clone()),
            ),
            Content::Loading | Content::Failed(_) => (None, None, None),
        };
        let dialog = renaming.map(|input| self.rename_dialog(&input, cx));
        let content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(self.main(cx));
        let sidebar = self.sidebar(self.collapsed || self.narrow, window, cx);
        AppFrame::new()
            .on_action(cx.listener(|this, _: &NewChat, window, cx| this.new_chat(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.show_settings(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ChooseModel, window, cx| {
                this.choose_model(ModelUse::Chat, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameChat, _, cx| {
                if let Some(conversation) = this.begun(cx) {
                    this.begin_rename(conversation, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteChat, window, cx| {
                if let Some(conversation) = this.begun(cx) {
                    this.delete_chat(&conversation, window, cx);
                }
            }))
            .on_action(|_: &Quit, _, cx| cx.quit())
            .child(SidebarLayout::new(sidebar, self.title_bar(cx)).child(content))
            .children(self.drawer(window, cx))
            .children(lightbox)
            .children(dialog)
            .children(palette)
    }
}

#[cfg(test)]
mod tests;
