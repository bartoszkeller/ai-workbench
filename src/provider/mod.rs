//! Services that offer models.

mod anthropic;
mod http;
mod openai;

use std::{fmt, sync::Arc};

use async_channel::Receiver;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    chat::{Attachment, Entry, Setup, ToolCall},
    store::{Connection, Protocol},
};

pub trait Provider: Send + Sync + 'static {
    /// The models on offer. Blocks.
    fn models(&self) -> Result<Vec<ModelInfo>, ProviderError>;

    /// Continues a conversation in the background. Dropping the receiver
    /// cancels the answer.
    fn stream(&self, request: Request) -> Receiver<Event>;

    /// Makes a picture and returns the content of its file. Blocks.
    fn picture(&self, model: &str, prompt: &str) -> Result<Vec<u8>, ProviderError>;
}

/// Connects to a service. Local servers usually need no key.
pub fn connect(connection: &Connection, key: Option<Secret>) -> Arc<dyn Provider> {
    let url = connection.url.trim().trim_end_matches('/').to_owned();
    match connection.protocol {
        Protocol::OpenAi => Arc::new(openai::OpenAi::new(url, key)),
        Protocol::Anthropic => Arc::new(anthropic::Anthropic::new(url, key)),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Returns `None` for blank text.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Secret")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// The most tokens the model can write at once, if the service tells it.
    pub max_output: Option<u64>,
    /// Whether the model can decide by itself how long to think.
    pub adaptive_thinking: bool,
    /// Whether the model answers with text.
    pub writes: bool,
    /// Whether the model makes pictures, as far as that is known.
    pub paints: bool,
}

impl ModelInfo {
    /// A model of which only the id is known.
    pub fn named(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: id.clone(),
            id,
            max_output: None,
            adaptive_thinking: false,
            writes: true,
            paints: false,
        }
    }
}

/// A tool as it is described to the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// A JSON schema.
    pub parameters: Value,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub model: ModelInfo,
    pub setup: Setup,
    pub entries: Vec<Entry>,
}

#[derive(Debug)]
pub enum Event {
    /// The next piece of the visible answer.
    Text(String),
    /// The next piece of what the model thinks.
    Thinking(String),
    /// Always the last event of a complete answer.
    Finished(Reply),
    /// Always the last event of an answer that broke off.
    Failed(ProviderError),
}

/// What is known only at the end of an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub calls: Vec<ToolCall>,
    pub blocks: Option<Vec<Value>>,
    pub stop: Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Complete,
    /// The answer is as long as the model can write.
    LengthLimit,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    Unreachable(String),
    Rejected {
        status: u16,
        message: String,
    },
    /// The answer broke off or could not be understood.
    Unexpected(String),
}

impl ProviderError {
    /// What failed, in words for the person.
    pub fn title(&self) -> &'static str {
        match self {
            Self::Unreachable(_) => "Could not reach the service",
            Self::Rejected { status, .. } => match status {
                401 | 403 => "The service did not accept the API key",
                404 => "The service does not know this address or model",
                429 => "The service allows no more requests at the moment",
                500.. => "The service has a problem",
                _ => "The service rejected the request",
            },
            Self::Unexpected(_) => "The answer broke off",
        }
    }

    /// The explanation given by the service or the system.
    pub fn detail(&self) -> &str {
        match self {
            Self::Unreachable(detail) | Self::Unexpected(detail) => detail,
            Self::Rejected { message, .. } => message,
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {}", self.title(), self.detail())
    }
}

impl std::error::Error for ProviderError {}

/// An attachment in the form that a request needs.
enum Loaded {
    Text(String),
    Picture {
        media_type: &'static str,
        /// Encoded as Base64.
        data: String,
    },
}

impl Attachment {
    /// Reads the file. Blocks.
    fn load(&self) -> Loaded {
        let name = &self.name;
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) => return Loaded::Text(format!("The file {name} is missing: {error}")),
        };
        match self.kind.picture_type() {
            Some(media_type) => Loaded::Picture {
                media_type,
                data: BASE64_STANDARD.encode(bytes),
            },
            None => {
                let text = String::from_utf8_lossy(&bytes);
                Loaded::Text(format!("Attached file {name}:\n\n{text}"))
            }
        }
    }
}
