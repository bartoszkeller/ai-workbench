//! The connected services and the models they offer.

use std::sync::Arc;

use gpui::{Context, Entity, EventEmitter, Task};

use crate::{
    chat::{ConnectionId, ModelRef},
    provider::{self, ModelInfo, Provider, ProviderError, Secret},
    store::{Connection, Protocol, Settings},
};

pub enum Catalog {
    Loading,
    Failed(ProviderError),
    Ready(Vec<ModelInfo>),
}

impl Catalog {
    /// The state in words for the person.
    pub fn summary(&self) -> String {
        match self {
            Catalog::Loading => "Loading models…".to_owned(),
            Catalog::Failed(error) => format!("{}. {}", error.title(), error.detail()),
            Catalog::Ready(models) => match models.len() {
                0 => "No models".to_owned(),
                1 => "1 model".to_owned(),
                count => format!("{count} models"),
            },
        }
    }
}

pub struct Live {
    pub connection: Connection,
    pub catalog: Catalog,
    /// Known once the key was read.
    provider: Option<Arc<dyn Provider>>,
    /// Replaced by a newer attempt, which cancels this one.
    _loading: Task<()>,
}

/// The credential store of the system did not take a key.
pub struct KeyNotSaved;

pub struct Connections {
    settings: Entity<Settings>,
    live: Vec<Live>,
}

impl EventEmitter<KeyNotSaved> for Connections {}

impl Connections {
    pub fn new(settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        let known = settings.read(cx).connections.clone();
        let mut connections = Self {
            settings,
            live: Vec::new(),
        };
        for connection in known {
            connections.open(connection, cx);
        }
        connections
    }

    pub fn all(&self) -> &[Live] {
        &self.live
    }

    pub fn add(&mut self, connection: Connection, key: Option<Secret>, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| {
            settings.connections.push(connection.clone());
            cx.notify();
        });
        self.save_key(&connection, key.as_ref(), cx);
        let provider = provider::connect(&connection, key);
        let loading = self.load(connection.id.clone(), provider.clone(), cx);
        self.live.push(Live {
            connection,
            catalog: Catalog::Loading,
            provider: Some(provider),
            _loading: loading,
        });
        cx.notify();
    }

    /// Replaces a connection that has the same id. Without a key, the saved one
    /// stays in use.
    pub fn change(&mut self, connection: Connection, key: Option<Secret>, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| {
            let mut known = settings.connections.iter_mut();
            if let Some(known) = known.find(|known| known.id == connection.id) {
                *known = connection.clone();
            }
            cx.notify();
        });
        self.save_key(&connection, key.as_ref(), cx);
        let provider = key.map(|key| provider::connect(&connection, Some(key)));
        let loading = match provider.clone() {
            Some(provider) => self.load(connection.id.clone(), provider, cx),
            None => self.unlock(connection.clone(), cx),
        };
        if let Some(live) = self.find_mut(&connection.id) {
            *live = Live {
                connection,
                catalog: Catalog::Loading,
                provider,
                _loading: loading,
            };
        }
        cx.notify();
    }

    fn save_key(&self, connection: &Connection, key: Option<&Secret>, cx: &mut Context<Self>) {
        if let Some(key) = key {
            let saving = cx.write_credentials(
                &credential(&connection.id),
                &connection.name,
                key.expose().as_bytes(),
            );
            cx.spawn(async move |this, cx| {
                if saving.await.is_err() {
                    // The app is closing if there is nobody left to tell.
                    this.update(cx, |_, cx| cx.emit(KeyNotSaved)).ok();
                }
            })
            .detach();
        }
    }

    pub fn remove(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        self.live.retain(|live| live.connection.id != *id);
        self.settings.update(cx, |settings, cx| {
            settings.connections.retain(|known| known.id != *id);
            cx.notify();
        });
        // A local server has no key, which is reported as an error too.
        cx.delete_credentials(&credential(id)).detach();
        cx.notify();
    }

    /// Asks again which models there are.
    pub fn reload(&mut self, id: &ConnectionId, cx: &mut Context<Self>) {
        let Some(ix) = self.live.iter().position(|l| l.connection.id == *id) else {
            return;
        };
        let connection = self.live[ix].connection.clone();
        let loading = match self.live[ix].provider.clone() {
            Some(provider) => self.load(connection.id, provider, cx),
            None => self.unlock(connection, cx),
        };
        self.live[ix].catalog = Catalog::Loading;
        self.live[ix]._loading = loading;
        cx.notify();
    }

    pub fn provider(&self, id: &ConnectionId) -> Option<Arc<dyn Provider>> {
        self.find(id)?.provider.clone()
    }

    /// What is known about a model. The list may still be loading.
    pub fn info(&self, model: &ModelRef) -> ModelInfo {
        self.models(&model.connection)
            .iter()
            .find(|info| info.id == model.model)
            .cloned()
            .unwrap_or_else(|| ModelInfo::named(&model.model))
    }

    /// The models for chats, with the names of their services.
    pub fn writers(&self) -> Vec<(ModelRef, String)> {
        self.choices(|_, info| info.writes)
    }

    /// The models for pictures. If none is known, every model that could be one.
    pub fn painters(&self) -> Vec<(ModelRef, String)> {
        let known = self.choices(|_, info| info.paints);
        match known.is_empty() {
            true => self.choices(|protocol, _| protocol != Protocol::Anthropic),
            false => known,
        }
    }

    fn choices(&self, fits: impl Fn(Protocol, &ModelInfo) -> bool) -> Vec<(ModelRef, String)> {
        let mut choices = Vec::new();
        for live in &self.live {
            let Connection {
                id, name, protocol, ..
            } = &live.connection;
            for info in self.models(id).iter().filter(|info| fits(*protocol, info)) {
                let model = ModelRef {
                    connection: id.clone(),
                    model: info.id.clone(),
                };
                choices.push((model, format!("{} ({name})", info.name)));
            }
        }
        choices
    }

    fn find(&self, id: &ConnectionId) -> Option<&Live> {
        self.live.iter().find(|live| live.connection.id == *id)
    }

    fn models(&self, id: &ConnectionId) -> &[ModelInfo] {
        match self.find(id).map(|live| &live.catalog) {
            Some(Catalog::Ready(models)) => models,
            Some(Catalog::Loading | Catalog::Failed(_)) | None => &[],
        }
    }

    fn open(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let loading = self.unlock(connection.clone(), cx);
        self.live.push(Live {
            connection,
            catalog: Catalog::Loading,
            provider: None,
            _loading: loading,
        });
    }

    /// Reads the key, connects and loads the models.
    fn unlock(&self, connection: Connection, cx: &mut Context<Self>) -> Task<()> {
        let reading = cx.read_credentials(&credential(&connection.id));
        cx.spawn(async move |this, cx| {
            // Without a key, the service explains what is missing.
            let key = reading.await.ok().flatten();
            let key = key.and_then(|(_, key)| Secret::new(&String::from_utf8_lossy(&key)));
            // The connection may have been removed in the meantime.
            this.update(cx, |this, cx| {
                let provider = provider::connect(&connection, key);
                let loading = this.load(connection.id.clone(), provider.clone(), cx);
                if let Some(live) = this.find_mut(&connection.id) {
                    live.provider = Some(provider);
                    // Replacing the running task would cancel it halfway.
                    std::mem::replace(&mut live._loading, loading).detach();
                }
            })
            .ok();
        })
    }

    fn load(
        &self,
        id: ConnectionId,
        provider: Arc<dyn Provider>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let models = cx
            .background_executor()
            .spawn(async move { provider.models() });
        cx.spawn(async move |this, cx| {
            let models = models.await;
            // The connection may have been removed in the meantime.
            this.update(cx, |this, cx| {
                if let Some(live) = this.find_mut(&id) {
                    live.catalog = match models {
                        Ok(mut models) => {
                            models.sort_by_key(|model| model.name.to_lowercase());
                            Catalog::Ready(models)
                        }
                        Err(error) => Catalog::Failed(error),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
    }

    fn find_mut(&mut self, id: &ConnectionId) -> Option<&mut Live> {
        self.live.iter_mut().find(|live| live.connection.id == *id)
    }

    /// Connects something that is not on the network.
    #[cfg(test)]
    pub fn add_double(
        &mut self,
        connection: Connection,
        provider: Arc<dyn Provider>,
        cx: &mut Context<Self>,
    ) {
        let loading = self.load(connection.id.clone(), provider.clone(), cx);
        self.live.push(Live {
            connection,
            catalog: Catalog::Loading,
            provider: Some(provider),
            _loading: loading,
        });
    }
}

/// The name under which the system keeps the key.
fn credential(id: &ConnectionId) -> String {
    format!("ai-workbench://connections/{}", id.as_str())
}
