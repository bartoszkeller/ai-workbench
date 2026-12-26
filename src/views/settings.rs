//! Connections and the model for pictures.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px,
};
use oxigen_ui::{
    Button, Clickable, Dialog, Field, IconName, InputEvent, Page, Select, SelectItem,
    SettingsGroup, SettingsRow, Text, TextInput, h_flex, v_flex,
};

use crate::{
    chat::ConnectionId,
    conversation::Shared,
    provider::Secret,
    store::{Connection, Protocol, ThemeChoice},
};

/// A service whose address is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Service {
    name: &'static str,
    url: &'static str,
    protocol: Protocol,
    needs_key: bool,
}

const SERVICES: [Service; 7] = [
    Service::online("OpenAI", "https://api.openai.com/v1"),
    Service {
        protocol: Protocol::Anthropic,
        ..Service::online("Anthropic", "https://api.anthropic.com/v1")
    },
    Service::online(
        "Google Gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
    Service::online("OpenRouter", "https://openrouter.ai/api/v1"),
    Service::local("Ollama", "http://localhost:11434/v1"),
    Service::local("LM Studio", "http://localhost:1234/v1"),
    Service::local("Other, compatible with OpenAI", ""),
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

    /// The name of a connection. Unknown services are called by their address.
    fn name_for(&self, url: &str) -> String {
        if !self.url.is_empty() {
            return self.name.to_owned();
        }
        let host = url.split_once("://").map_or(url, |(_, rest)| rest);
        host.split('/').next().unwrap_or(host).to_owned()
    }
}

impl SelectItem for Service {
    fn label(&self) -> SharedString {
        self.name.into()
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

/// The dialog for a new connection.
struct Form {
    service: Service,
    url: Entity<TextInput>,
    key: Entity<TextInput>,
    /// Errors appear after the first attempt to connect.
    checked: bool,
    _subscriptions: [Subscription; 2],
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

    pub fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = SERVICES[0];
        let url = cx.new(|cx| TextInput::new(cx).initial(service.url));
        let key = cx.new(|cx| TextInput::new(cx).password());
        let mut watch = |input: &Entity<TextInput>| {
            cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                InputEvent::Submit => this.connect(window, cx),
                InputEvent::Change => cx.notify(),
                InputEvent::Focus | InputEvent::Blur => {}
            })
        };
        let subscriptions = [watch(&url), watch(&key)];
        self.form = Some(Form {
            service,
            url,
            key,
            checked: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        form.checked = true;
        let wrong = match (form.url_error(cx), form.key_error(cx)) {
            (Some(_), _) => Some(&form.url),
            (None, Some(_)) => Some(&form.key),
            (None, None) => None,
        };
        if let Some(field) = wrong {
            field.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let url = form.url.read(cx).text().trim().to_owned();
        let connection = Connection {
            id: ConnectionId::random(),
            name: form.service.name_for(&url),
            protocol: form.service.protocol,
            url,
        };
        let key = Secret::new(form.key.read(cx).text());
        self.shared
            .connections
            .update(cx, |connections, cx| connections.add(connection, key, cx));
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
            .on_click(cx.listener(|this, _, window, cx| this.open_form(window, cx)));
        v_flex().gap_3().child(list).child(h_flex().child(add))
    }

    fn connection(
        &self,
        connection: Connection,
        state: String,
        cx: &mut Context<Self>,
    ) -> SettingsRow {
        let Connection { id, name, .. } = connection;
        let title = name.clone();
        let button = |action: &str, icon, label: &'static str| {
            let id = SharedString::from(format!("{action}-{}", id.as_str()));
            Button::icon_only(id, icon, label)
        };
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
        SettingsRow::new(title, h_flex().gap_1().child(reload).child(remove)).description(state)
    }

    fn pictures(&self, cx: &mut Context<Self>) -> SettingsGroup {
        let model = self.shared.settings.read(cx).image_model.clone();
        let name = match model {
            Some(model) => self.shared.connections.read(cx).info(&model).name,
            None => "Choose…".to_owned(),
        };
        let choose = Button::new("image-model", name)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChooseImageModel)));
        SettingsGroup::new("Pictures").row(
            SettingsRow::new("Model for pictures", choose)
                .description("Every chat model can use it when a picture is wanted"),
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
        let service = Select::new("service", SERVICES, form.service).on_change(cx.listener(
            |this, service: &Service, window, cx| {
                if let Some(form) = &mut this.form {
                    form.service = *service;
                    form.checked = false;
                    form.url
                        .update(cx, |url, cx| url.reset_text(service.url, window, cx));
                }
                cx.notify();
            },
        ));
        let key_label = match form.service.needs_key {
            true => "API key",
            false => "API key (optional)",
        };
        let (url_error, key_error) = match form.checked {
            true => (form.url_error(cx), form.key_error(cx)),
            false => (None, None),
        };
        Dialog::new("connect", "Add connection")
            .child(Field::new("Service", service))
            .child(Field::new("Address", form.url.clone()).error(url_error))
            .child(
                Field::new(key_label, form.key.clone())
                    .hint("Kept in the password store of the system")
                    .error(key_error),
            )
            .action(
                Button::new("cancel", "Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.close_form(cx))),
            )
            .action(
                Button::new("connect", "Connect")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .on_close(cx.listener(|this, _: &(), _, cx| this.close_form(cx)))
    }
}

impl Form {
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
        (self.service.needs_key && missing).then_some("This service needs an API key")
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
    fn unknown_services_are_called_by_their_address() {
        let [openai, .., other] = SERVICES;
        assert_eq!(openai.name_for("https://proxy.example/v1"), "OpenAI");
        assert_eq!(other.name_for("http://localhost:8080/v1"), "localhost:8080");
    }
}
