//! Requests, and answers that arrive as server-sent events.

use std::{
    io::{BufRead, BufReader, Read},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use serde_json::Value;
use ureq::{Agent, http::Response};

use super::{Event, ProviderError, Reply};
#[cfg(test)]
use crate::chat::Answer;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const LIST_TIMEOUT: Duration = Duration::from_secs(60);
/// No list of models and no picture is larger.
const MAX_BODY: u64 = 64 * 1024 * 1024;
/// Error messages are shown, so they are cut.
const MAX_MESSAGE: usize = 600;

pub type Headers = Vec<(&'static str, String)>;

/// Turns the events of one protocol into an answer.
pub trait Decoder: Send + 'static {
    /// Reads one event and returns the text and the thoughts in it.
    fn read(&mut self, event: Value) -> Result<Vec<Event>, ProviderError>;

    /// Returns `None` if the answer is not complete.
    fn finish(self) -> Option<Reply>;
}

#[derive(Clone, Debug)]
pub struct Client {
    agent: Agent,
    headers: Headers,
}

impl Client {
    pub fn new(headers: Headers) -> Self {
        let agent = Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .http_status_as_error(false)
            // The key must not follow a redirect to another server.
            .max_redirects(0)
            .build()
            .into();
        Self { agent, headers }
    }

    pub fn get(&self, url: &str) -> Result<Value, ProviderError> {
        let request = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(LIST_TIMEOUT))
            .build();
        json(
            self.headers
                .iter()
                .fold(request, |r, (k, v)| r.header(*k, v))
                .call(),
        )
    }

    pub fn post(&self, url: &str, body: &Value) -> Result<Value, ProviderError> {
        json(self.send(url, body))
    }

    pub fn download(&self, url: &str) -> Result<Vec<u8>, ProviderError> {
        // The address comes from the answer, so it gets no key.
        let response = accept(ureq::get(url).call())?;
        read_all(response)
    }

    /// Reads the answer on a thread of its own, which ends when nobody listens.
    pub fn stream<D: Decoder>(
        &self,
        url: String,
        body: impl FnOnce() -> Value + Send + 'static,
        decoder: D,
    ) -> Receiver<Event> {
        let (events, receiver) = async_channel::unbounded();
        let client = self.clone();
        thread::spawn(move || {
            let result = accept(client.send(&url, &body()))
                .and_then(|response| decode(response.into_body().into_reader(), decoder, &events));
            let last = match result {
                Ok(Some(reply)) => Event::Finished(reply),
                Ok(None) => return,
                Err(error) => Event::Failed(error),
            };
            // Nobody listens any more if the answer was stopped.
            events.send_blocking(last).ok();
        });
        receiver
    }

    fn send(&self, url: &str, body: &Value) -> Result<Response<ureq::Body>, ureq::Error> {
        self.headers
            .iter()
            .fold(self.agent.post(url), |r, (k, v)| r.header(*k, v))
            .header("content-type", "application/json")
            .send(body.to_string())
    }
}

/// Returns `None` if the receiver is gone.
fn decode(
    source: impl Read,
    mut decoder: impl Decoder,
    events: &Sender<Event>,
) -> Result<Option<Reply>, ProviderError> {
    let broken = |error: std::io::Error| ProviderError::Unexpected(error.to_string());
    let mut data = String::new();
    for line in BufReader::new(source).lines() {
        let line = line.map_err(broken)?;
        if let Some(piece) = line.strip_prefix("data:") {
            data.push_str(piece.strip_prefix(' ').unwrap_or(piece));
            continue;
        }
        if !line.is_empty() || data.is_empty() {
            continue;
        }
        let event = std::mem::take(&mut data);
        if event == "[DONE]" {
            break;
        }
        let event = serde_json::from_str(&event)
            .map_err(|error| ProviderError::Unexpected(error.to_string()))?;
        for piece in decoder.read(event)? {
            if events.send_blocking(piece).is_err() {
                return Ok(None);
            }
        }
        if events.is_closed() {
            return Ok(None);
        }
    }
    let cut = || ProviderError::Unexpected("The connection was closed too early.".into());
    decoder.finish().ok_or_else(cut).map(Some)
}

fn json(response: Result<Response<ureq::Body>, ureq::Error>) -> Result<Value, ProviderError> {
    let body = read_all(accept(response)?)?;
    serde_json::from_slice(&body).map_err(|error| ProviderError::Unexpected(error.to_string()))
}

fn read_all(mut response: Response<ureq::Body>) -> Result<Vec<u8>, ProviderError> {
    let body = response.body_mut().with_config().limit(MAX_BODY);
    body.read_to_vec()
        .map_err(|error| ProviderError::Unexpected(error.to_string()))
}

fn accept(
    response: Result<Response<ureq::Body>, ureq::Error>,
) -> Result<Response<ureq::Body>, ProviderError> {
    let response = response.map_err(|error| {
        ProviderError::Unreachable(match error {
            ureq::Error::Io(error) => error.to_string(),
            error => error.to_string(),
        })
    })?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // Without a readable body, the status alone has to explain the error.
    let body = read_all(response).unwrap_or_default();
    Err(ProviderError::Rejected {
        status: status.as_u16(),
        message: message_in(&body).unwrap_or_else(|| status.to_string()),
    })
}

/// Finds the explanation in the common forms of an error.
fn message_in(body: &[u8]) -> Option<String> {
    let text = match serde_json::from_slice::<Value>(body) {
        Ok(value) => {
            // Gemini wraps the error in a list.
            let value = value.get(0).unwrap_or(&value);
            let error = value.get("error").unwrap_or(value);
            let message = error.get("message").unwrap_or(error);
            message.as_str()?.to_owned()
        }
        Err(_) => String::from_utf8_lossy(body).trim().to_owned(),
    };
    // A web page explains nothing.
    let useful = !text.is_empty() && !text.starts_with('<');
    useful.then(|| text.chars().take(MAX_MESSAGE).collect())
}

/// Feeds recorded events to a decoder. The answer holds the text and thoughts.
#[cfg(test)]
pub fn replay(source: &str, decoder: impl Decoder) -> (Answer, Result<Reply, ProviderError>) {
    let (sender, receiver) = async_channel::unbounded();
    let result = decode(source.as_bytes(), decoder, &sender).map(|reply| reply.unwrap());
    let mut answer = Answer::default();
    while let Ok(event) = receiver.try_recv() {
        match event {
            Event::Text(piece) => answer.text.push_str(&piece),
            Event::Thinking(piece) => answer.thinking.push_str(&piece),
            Event::Finished(_) | Event::Failed(_) => break,
        }
    }
    (answer, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_found_in_every_common_form() {
        let find = |body: &str| message_in(body.as_bytes());
        assert_eq!(
            find(r#"{"error":{"message":"No credit"}}"#).unwrap(),
            "No credit"
        );
        assert_eq!(
            find(r#"[{"error":{"message":"Bad key"}}]"#).unwrap(),
            "Bad key"
        );
        assert_eq!(
            find(r#"{"error":"model not found"}"#).unwrap(),
            "model not found"
        );
        assert_eq!(find("Not Found").unwrap(), "Not Found");
        assert_eq!(find("<html></html>"), None);
        assert_eq!(find(""), None);
    }
}
