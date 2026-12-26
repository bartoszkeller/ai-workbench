//! The Messages API of Anthropic.

use async_channel::Receiver;
use serde_json::{Value, json};

use super::{
    Event, Loaded, ModelInfo, Provider, ProviderError, Reply, Request, Secret, Stop,
    http::{Client, Decoder},
};
use crate::chat::{Answer, Entry, Outcome, Prompt, Status, ToolCall};

const VERSION: &str = "2026-10-21";
/// Used if the service does not tell the limit of a model.
const DEFAULT_MAX_OUTPUT: u64 = 32_000;

pub struct Anthropic {
    url: String,
    client: Client,
}

impl Anthropic {
    pub fn new(url: String, key: Option<Secret>) -> Self {
        let key = key.map(|key| ("x-api-key", key.expose().to_owned()));
        let version = ("anthropic-version", VERSION.to_owned());
        Self {
            url,
            client: Client::new(key.into_iter().chain([version]).collect()),
        }
    }
}

impl Provider for Anthropic {
    fn models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let list = self
            .client
            .get(&format!("{}/models?limit=1000", self.url))?;
        let models = list["data"]
            .as_array()
            .ok_or_else(|| ProviderError::Unexpected("There is no list of models.".into()))?;
        Ok(models.iter().filter_map(model_info).collect())
    }

    fn stream(&self, request: Request) -> Receiver<Event> {
        let url = format!("{}/messages", self.url);
        self.client
            .stream(url, move || body(&request), AnthropicDecoder::default())
    }

    fn picture(&self, _: &str, _: &str) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::Unexpected(
            "Anthropic offers no pictures.".into(),
        ))
    }
}

fn model_info(model: &Value) -> Option<ModelInfo> {
    let id = model["id"].as_str()?;
    let thinking = &model["capabilities"]["thinking"]["types"]["adaptive"]["supported"];
    Some(ModelInfo {
        id: id.to_owned(),
        name: model["display_name"].as_str().unwrap_or(id).to_owned(),
        max_output: model["max_tokens"].as_u64(),
        adaptive_thinking: thinking.as_bool().unwrap_or(false),
        ..ModelInfo::named(id)
    })
}

fn body(request: &Request) -> Value {
    let mut messages = Vec::new();
    for entry in &request.entries {
        match entry {
            Entry::User(prompt) => messages.push(json!({
                "role": "user",
                "content": content(prompt),
            })),
            Entry::Assistant(answer) => messages.extend(answered(answer)),
        }
    }
    let mut body = json!({
        "model": request.model.id,
        "max_tokens": request.model.max_output.unwrap_or(DEFAULT_MAX_OUTPUT),
        "system": request.setup.instructions,
        "messages": messages,
        "stream": true,
        // Every step of a task repeats the conversation. This makes it cheap.
        "cache_control": { "type": "ephemeral" },
    });
    if request.model.adaptive_thinking {
        body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
    }
    if !request.setup.tools.is_empty() {
        let tools = request.setup.tools.iter().map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        });
        body["tools"] = tools.collect();
    }
    body
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn content(prompt: &Prompt) -> Vec<Value> {
    let files = prompt
        .attachments
        .iter()
        .map(|attachment| match attachment.load() {
            Loaded::Text(text) => text_block(&text),
            Loaded::Picture { media_type, data } => json!({
                "type": "image",
                "source": { "type": "base64", "media_type": media_type, "data": data },
            }),
        });
    let text = (!prompt.text.is_empty()).then(|| text_block(&prompt.text));
    files.chain(text).collect()
}

/// An answer, followed by one message with the results of all its calls.
fn answered(answer: &Answer) -> Vec<Value> {
    let blocks = answer.blocks.clone().unwrap_or_else(|| {
        let text = (!answer.text.is_empty()).then(|| text_block(&answer.text));
        let calls = answer.calls.iter().map(|call| {
            json!({
                "type": "tool_use",
                "id": call.id,
                "name": call.name,
                "input": input(&call.arguments),
            })
        });
        text.into_iter().chain(calls).collect()
    });
    if blocks.is_empty() {
        return Vec::new();
    }
    let mut messages = vec![json!({ "role": "assistant", "content": blocks })];
    if !answer.calls.is_empty() {
        let results = answer.calls.iter().map(|call| {
            let outcome = call.outcome.clone().unwrap_or_else(Outcome::stopped);
            json!({
                "type": "tool_result",
                "tool_use_id": call.id,
                "is_error": outcome.status != Status::Done,
                "content": outcome.text,
            })
        });
        messages.push(json!({ "role": "user", "content": results.collect::<Value>() }));
    }
    messages
}

/// The input of a call has to be an object, even if the model wrote something else.
fn input(arguments: &str) -> Value {
    match serde_json::from_str(arguments) {
        Ok(Value::Object(input)) => Value::Object(input),
        _ if arguments.trim().is_empty() => json!({}),
        _ => json!({ "INVALID_JSON": arguments }),
    }
}

#[derive(Default)]
struct AnthropicDecoder {
    blocks: Vec<Value>,
    /// The JSON of the call that is being written.
    arguments: String,
    calls: Vec<ToolCall>,
    stop: Option<Stop>,
}

impl AnthropicDecoder {
    /// Appends to a text field of the current block.
    fn append(&mut self, field: &str, piece: &Value) {
        let piece = piece.as_str().unwrap_or_default();
        if let Some(block) = self.blocks.last_mut() {
            let text = block[field].as_str().unwrap_or_default();
            block[field] = format!("{text}{piece}").into();
        }
    }

    fn close_block(&mut self) {
        let arguments = std::mem::take(&mut self.arguments);
        let Some(block) = self.blocks.last_mut() else {
            return;
        };
        if block["type"] != "tool_use" {
            return;
        }
        block["input"] = input(&arguments);
        let id = block["id"].as_str().unwrap_or_default();
        let name = block["name"].as_str().unwrap_or_default();
        self.calls.push(ToolCall::new(id, name, arguments));
    }
}

impl Decoder for AnthropicDecoder {
    fn read(&mut self, event: Value) -> Result<Vec<Event>, ProviderError> {
        match event["type"].as_str().unwrap_or_default() {
            "content_block_start" => {
                let block = &event["content_block"];
                let thinks = |block: &Value| block["type"] == "thinking";
                let further = thinks(block) && self.blocks.iter().any(thinks);
                self.blocks.push(block.clone());
                if further {
                    return Ok(vec![Event::Thinking("\n\n".to_owned())]);
                }
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                match delta["type"].as_str().unwrap_or_default() {
                    "text_delta" => {
                        self.append("text", &delta["text"]);
                        let text = delta["text"].as_str().map(str::to_owned);
                        return Ok(text.map(Event::Text).into_iter().collect());
                    }
                    "thinking_delta" => {
                        self.append("thinking", &delta["thinking"]);
                        let text = delta["thinking"].as_str().map(str::to_owned);
                        return Ok(text.map(Event::Thinking).into_iter().collect());
                    }
                    "signature_delta" => self.append("signature", &delta["signature"]),
                    "input_json_delta" => self
                        .arguments
                        .push_str(delta["partial_json"].as_str().unwrap_or_default()),
                    _ => {}
                }
            }
            "content_block_stop" => self.close_block(),
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop = Some(match reason {
                        "max_tokens" | "model_context_window_exceeded" => Stop::LengthLimit,
                        "refusal" => Stop::Refused,
                        _ => Stop::Complete,
                    });
                }
            }
            "error" => {
                let message = event["error"]["message"].as_str();
                let message = message.unwrap_or("Unknown reason").to_owned();
                return Err(ProviderError::Unexpected(message));
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn finish(mut self) -> Option<Reply> {
        // The service gives empty text sometimes, but does not take it back.
        self.blocks
            .retain(|block| block["type"] != "text" || block["text"] != "");
        Some(Reply {
            calls: self.calls,
            blocks: Some(self.blocks),
            stop: self.stop?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::http::replay;

    const ANSWER: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1"}}

data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Hm"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Let me "}}

data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"look."}}

data: {"type":"content_block_stop","index":1}

data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t1","name":"read_file","input":{}}}

data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}

data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}

data: {"type":"content_block_stop","index":2}

data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}

data: {"type":"message_stop"}

"#;

    #[test]
    fn signed_reasoning_is_sent_back_unchanged() {
        let (mut answer, reply) = replay(ANSWER, AnthropicDecoder::default());
        let reply = reply.unwrap();
        assert_eq!(answer.text, "Let me look.");
        assert_eq!(answer.thinking, "Hm");
        assert_eq!(reply.calls[0].arguments, r#"{"path":"a.rs"}"#);
        answer.calls = reply.calls;
        answer.blocks = reply.blocks;
        answer.calls[0].outcome = Some(Outcome::done("fn main() {}"));
        let messages = answered(&answer);
        assert_eq!(
            messages[0]["content"],
            json!([
                { "type": "thinking", "thinking": "Hm", "signature": "abc" },
                { "type": "text", "text": "Let me look." },
                { "type": "tool_use", "id": "t1", "name": "read_file", "input": { "path": "a.rs" } },
            ])
        );
        assert_eq!(messages[1]["content"][0]["content"], "fn main() {}");
        assert_eq!(messages[1]["content"][0]["is_error"], false);
    }

    #[test]
    fn answers_of_other_services_can_be_continued() {
        let answer = Answer {
            calls: vec![ToolCall::new("a", "search", "{broken")],
            ..Answer::default()
        };
        let messages = answered(&answer);
        assert_eq!(
            messages[0]["content"][0]["input"]["INVALID_JSON"],
            "{broken"
        );
        assert_eq!(messages[1]["content"][0]["is_error"], true);
        assert!(answered(&Answer::default()).is_empty());
    }

    #[test]
    fn limits_come_from_the_list_of_models() {
        let info = model_info(&json!({
            "id": "m",
            "display_name": "Model",
            "max_tokens": 128000,
            "capabilities": { "thinking": { "types": { "adaptive": { "supported": true } } } },
        }));
        let info = info.unwrap();
        assert_eq!(
            (info.max_output, info.adaptive_thinking),
            (Some(128_000), true)
        );
    }
}
