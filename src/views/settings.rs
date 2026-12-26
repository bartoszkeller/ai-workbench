//! Connections and the model for pictures.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px,
};
use oxigen_ui::{
    Button, Clickable, Dialog, Disableable, Field, IconName, InputEvent, Page, Select, SelectItem,
    SettingsGroup, SettingsRow, Switch, Text, TextInput, h_flex, v_flex,
};

use crate::{
    chat::ConnectionId,
    conversation::Shared,
    provider::Secret,
    store::{Connection, Protocol, ThemeChoice},
};

/// A service whose address is filled in when its name is entered.
struct Service {
    name: &'static str,
    url: &'static str,
    protocol: Protocol,
    needs_key: bool,
}

const SERVICES: [Service; 6] = [
    Service::online("OpenAI", "https://api.openai.com/v1"),
    Service {
        protocol: Protocol::Anthropic,
        ..Service::online("Anthropic", "https://api.anthropic.com/v1")
    },
    Service::online(
        "Gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
    Service::online("OpenRouter", "https://openrouter.ai/api/v1"),
    Service::local("Ollama", "http://localhost:11434/v1"),
    Service::local("LM Studio", "http://localhost:1234/v1"),
];

impl Service {
    const fn online(name: &'static str, url: &'static str) -> Self {
        Self {
            name,
            url,
            protocol: Protocol::OpenAi,
            needs_key: true,
        }
    }

    const fn local(name: &'static str, url: &'static str) -> Self {
        Self {
            needs_key: false,
            ..Self::online(name, url)
        }
    }

    /// The service that is part of a name, such as "OpenAI (work)".
    fn named(name: &str) -> Option<&'static Service> {
        let name = name.to_lowercase();
        SERVICES
            .iter()
            .find(|service| name.contains(&service.name.to_lowercase()))
    }

    fn at(url: &str) -> Option<&'static Service> {
        let url = url.trim().trim_end_matches('/');
        SERVICES.iter().find(|service| service.url == url)
    }
}

impl SelectItem for Protocol {
    fn label(&self) -> SharedString {
        match self {
            Protocol::OpenAi => "Compatible with OpenAI",
            Protocol::Anthropic => "Anthropic",
        }
        .into()
    }
}

impl SelectItem for ThemeChoice {
    fn label(&self) -> SharedString {
        match self {
            ThemeChoice::System => "Same as the system",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
        .into()
    }
}

pub struct ChooseImageModel;

pub struct SettingsView {
    shared: Shared,
    form: Option<Form>,
    /// The connection that is about to be removed, with its name.
    removing: Option<(ConnectionId, String)>,
    _subscriptions: [Subscription; 2],
}

/// The dialog for a new connection or for changing one.
struct Form {
    /// The connection that is changed.
    known: Option<ConnectionId>,
    name: Entity<TextInput>,
    protocol: Protocol,
    url: Entity<TextInput>,
    key: Entity<TextInput>,
    /// Errors appear after the first attempt to connect.
    checked: bool,
    focused: bool,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<ChooseImageModel> for SettingsView {}

impl SettingsView {
    pub fn new(shared: Shared, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&shared.connections, |_, _, cx| cx.notify()),
            cx.observe(&shared.settings, |_, _, cx| cx.notify()),
        ];
        Self {
            shared,
            form: None,
            removing: None,
            _subscriptions: subscriptions,
        }
    }

    /// Opens the dialog, empty or with the connection that is to be changed.
    pub fn open_form(
        &mut self,
        known: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name, url, protocol) = match known {
            Some(known) => (Some(known.id), known.name, known.url, known.protocol),
            None => (None, String::new(), String::new(), Protocol::OpenAi),
        };
        let name = cx.new(|cx| TextInput::new(cx).placeholder("OpenAI").initial(name));
        let url = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("https://api.openai.com/v1")
                .initial(url)
        });
        let key = cx.new(|cx| TextInput::new(cx).password());
        let mut watch = |input: &Entity<TextInput>| {
            cx.subscribe_in(
                input,
                window,
                |this, input, event, window, cx| match event {
                    InputEvent::Submit => this.connect(window, cx),
                    InputEvent::Change => this.complete(input, window, cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            )
        };
        let subscriptions = [watch(&name), watch(&url), watch(&key)];
        self.form = Some(Form {
            known: id,
            name,
            protocol,
            url,
            key,
            checked: false,
            focused: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// Lets the person type at once when the dialog has opened.
    fn focus_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|form| !form.focused) else {
            return;
        };
        form.focused = true;
        let focus = form.name.focus_handle(cx);
        // The dialog itself takes the focus after this frame.
        window.defer(cx, move |window, cx| {
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        });
    }

    /// Fills in what follows from the name or the address of a known service.
    fn complete(
        &mut self,
        changed: &Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(form) = &mut self.form else { return };
        let url = form.url.read(cx).text();
        let service = if *changed == form.name {
            // An address that the person has entered stays.
            let replaceable = url.trim().is_empty() || Service::at(url).is_some();
            let new = form.known.is_none() && replaceable;
            Service::named(form.name.read(cx).text()).filter(|_| new)
        } else if *changed == form.url {
            Service::at(url)
        } else {
            None
        };
        let Some(service) = service else { return };
        form.protocol = service.protocol;
        if *changed == form.name {
            form.url
                .update(cx, |url, cx| url.reset_text(service.url, window, cx));
        }
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        form.checked = true;
        let wrong = [
            (form.name_error(cx), &form.name),
            (form.url_error(cx), &form.url),
            (form.key_error(cx), &form.key),
        ];
        if let Some((_, field)) = wrong.iter().find(|(error, _)| error.is_some()) {
            field.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let text = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let connection = Connection {
            id: form.known.clone().unwrap_or_else(ConnectionId::random),
            name: text(&form.name),
            protocol: form.protocol,
            url: text(&form.url),
        };
        let key = Secret::new(form.key.read(cx).text());
        let new = form.known.is_none();
        self.shared.connections.update(cx, |all, cx| match new {
            true => all.add(connection, key, cx),
            false => all.change(connection, key, cx),
        });
        self.close_form(cx);
    }

    fn connections(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let live = self.shared.connections.read(cx).all().iter();
        let known: Vec<_> = live
            .map(|live| (live.connection.clone(), live.catalog.summary()))
            .collect();
        let list = match known.is_empty() {
            true => v_flex()
                .gap_2()
                .child(Text::new("Connections").strong())
                .child(Text::new("Connect a service to use its models.").muted())
                .into_any_element(),
            false => known
                .into_iter()
                .fold(
                    SettingsGroup::new("Connections"),
                    |group, (known, state)| group.row(self.connection(known, state, cx)),
                )
                .into_any_element(),
        };
        let add = Button::new("add", "Add connection…")
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)));
        v_flex().gap_3().child(list).child(h_flex().child(add))
    }

    fn connection(
        &self,
        connection: Connection,
        state: String,
        cx: &mut Context<Self>,
    ) -> SettingsRow {
        let Connection { id, name, .. } = connection.clone();
        let title = name.clone();
        let button = |action: &str, icon, label: &'static str| {
            let id = SharedString::from(format!("{action}-{}", id.as_str()));
            Button::icon_only(id, icon, label)
        };
        let edit = button("edit", IconName::Edit, "Edit").on_click(cx.listener(
            move |this, _, window, cx| this.open_form(Some(connection.clone()), window, cx),
        ));
        let reload = button("reload", IconName::Refresh, "Load models again");
        let remove = button("remove", IconName::Trash, "Remove");
        let reload = reload.on_click(cx.listener({
            let id = id.clone();
            move |this, _, _, cx| {
                this.shared
                    .connections
                    .update(cx, |connections, cx| connections.reload(&id, cx));
            }
        }));
        let remove = remove.on_click(cx.listener(move |this, _, _, cx| {
            this.removing = Some((id.clone(), name.clone()));
            cx.notify();
        }));
        SettingsRow::new(
            title,
            h_flex().gap_1().child(reload).child(edit).child(remove),
        )
        .description(state)
    }

    fn pictures(&self, cx: &mut Context<Self>) -> SettingsGroup {
        let settings = self.shared.settings.read(cx);
        let (model, ask) = (settings.image_model.clone(), settings.ask_for_image_model);
        let missing = model.is_none();
        let name = match model {
            Some(model) => self.shared.connections.read(cx).info(&model).name,
            None => "Choose…".to_owned(),
        };
        let choose = Button::new("image-model", name)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChooseImageModel)));
        let switch = Switch::new("use-default", !ask && !missing)
            .disabled(missing)
            .on_change(cx.listener(|this, on: &bool, _, cx| {
                this.shared.settings.update(cx, |settings, cx| {
                    settings.ask_for_image_model = !on;
                    cx.notify();
                });
            }));
        SettingsGroup::new("Pictures")
            .row(SettingsRow::new("Default model", choose))
            .row(
                SettingsRow::new("Use the default model", switch)
                    .description("When off, you choose a model for every picture"),
            )
    }

    fn appearance(&self, cx: &mut Context<Self>) -> SettingsGroup {
        let choices = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];
        let theme = Select::new("theme", choices, self.shared.settings.read(cx).theme).on_change(
            cx.listener(|this, theme: &ThemeChoice, _, cx| {
                this.shared.settings.update(cx, |settings, cx| {
                    settings.theme = *theme;
                    cx.notify();
                });
            }),
        );
        SettingsGroup::new("Appearance")
            .row(SettingsRow::new("Theme", div().w(px(200.)).child(theme)))
    }

    /// The key is deleted too, so this cannot be undone.
    fn removal(&self, id: &ConnectionId, name: &str, cx: &mut Context<Self>) -> Dialog {
        let id = id.clone();
        let cancel = |this: &mut Self, cx: &mut Context<Self>| {
            this.removing = None;
            cx.notify();
        };
        Dialog::new("remove", format!("Remove {name}?"))
            .description("Its API key is deleted. Chats stay, but need another model.")
            .action(
                Button::new("cancel", "Cancel")
                    .on_click(cx.listener(move |this, _, _, cx| cancel(this, cx))),
            )
            .action(
                Button::new("confirm", "Remove")
                    .danger()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.shared
                            .connections
                            .update(cx, |connections, cx| connections.remove(&id, cx));
                        cancel(this, cx);
                    })),
            )
            .on_close(cx.listener(move |this, _: &(), _, cx| cancel(this, cx)))
    }

    fn dialog(&self, form: &Form, cx: &mut Context<Self>) -> Dialog {
        let protocol = [Protocol::OpenAi, Protocol::Anthropic];
        let protocol = Select::new("protocol", protocol, form.protocol).on_change(cx.listener(
            |this, protocol: &Protocol, _, cx| {
                if let Some(form) = &mut this.form {
                    form.protocol = *protocol;
                }
                cx.notify();
            },
        ));
        let [name_error, url_error, key_error] = match form.checked {
            true => [form.name_error(cx), form.url_error(cx), form.key_error(cx)],
            false => [None; 3],
        };
        let (title, action, key_hint) = match form.known {
            Some(_) => (
                "Edit connection",
                "Save",
                "Leave it empty to keep the saved key",
            ),
            None => (
                "Add connection",
                "Connect",
                "Kept in the password store of the system",
            ),
        };
        let name = Field::new("Name", form.name.clone()).error(name_error);
        let name = match form.known {
            Some(_) => name,
            None => name.hint("The names of well-known services fill in the address"),
        };
        Dialog::new("connect", title)
            .child(name)
            .child(Field::new("Address", form.url.clone()).error(url_error))
            .child(Field::new("Type", protocol))
            .child(
                Field::new("API key", form.key.clone())
                    .hint(key_hint)
                    .error(key_error),
            )
            .action(
                Button::new("cancel", "Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.close_form(cx))),
            )
            .action(
                Button::new("connect", action)
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .on_close(cx.listener(|this, _: &(), _, cx| this.close_form(cx)))
    }
}

impl Form {
    fn name_error(&self, cx: &App) -> Option<&'static str> {
        let empty = self.name.read(cx).text().trim().is_empty();
        empty.then_some("Enter a name")
    }

    fn url_error(&self, cx: &App) -> Option<&'static str> {
        let url = self.url.read(cx).text().trim();
        let host = ["https://", "http://"]
            .iter()
            .find_map(|s| url.strip_prefix(s));
        host.is_none_or(str::is_empty)
            .then_some("Enter a full address, such as http://localhost:8080/v1")
    }

    fn key_error(&self, cx: &App) -> Option<&'static str> {
        let missing = Secret::new(self.key.read(cx).text()).is_none();
        let service = Service::at(self.url.read(cx).text());
        let needed = self.known.is_none() && service.is_some_and(|service| service.needs_key);
        (needed && missing).then_some("This service needs an API key")
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_form(window, cx);
        let form = self.form.as_ref().map(|form| self.dialog(form, cx));
        let removal = self.removing.as_ref();
        let removal = removal.map(|(id, name)| self.removal(id, name, cx));
        Page::new("settings", "Settings")
            .max_width(px(704.))
            .child(self.connections(cx))
            .child(self.pictures(cx))
            .child(self.appearance(cx))
            .children(form)
            .children(removal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_are_known_by_name_and_address() {
        let url = |name| Service::named(name).map(|service| service.url);
        assert_eq!(url("openai (work)"), Some("https://api.openai.com/v1"));
        assert_eq!(url("My server"), None);
        assert!(Service::at("http://localhost:11434/v1/ ").is_some_and(|s| !s.needs_key));
    }
}
