//! The chat completions of OpenAI and of everything compatible with them.

use async_channel::Receiver;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::{Value, json};

use super::{
    Event, Loaded, ModelInfo, Provider, ProviderError, Reply, Request, Secret, Stop,
    http::{Client, Decoder},
};
use crate::chat::{Answer, Entry, Outcome, Prompt, ToolCall};

pub struct OpenAi {
    url: String,
    client: Client,
}

impl OpenAi {
    pub fn new(url: String, key: Option<Secret>) -> Self {
        let headers = key.map(|key| ("authorization", format!("Bearer {}", key.expose())));
        Self {
            url,
            client: Client::new(headers.into_iter().collect()),
        }
    }
}

impl Provider for OpenAi {
    fn models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        // OpenRouter leaves out models that do not write unless it is asked.
        let query = match self.url.contains("//openrouter.ai/") {
            true => "?output_modalities=all",
            false => "",
        };
        let list = self.client.get(&format!("{}/models{query}", self.url))?;
        let models = list["data"]
            .as_array()
            .ok_or_else(|| ProviderError::Unexpected("There is no list of models.".into()))?;
        let models = models.iter().filter_map(info);
        Ok(models.filter(|info| info.writes || info.paints).collect())
    }

    fn stream(&self, request: Request) -> Receiver<Event> {
        let url = format!("{}/chat/completions", self.url);
        self.client
            .stream(url, move || body(&request), OpenAiDecoder::default())
    }

    fn picture(&self, model: &str, prompt: &str) -> Result<Vec<u8>, ProviderError> {
        let url = format!("{}/images/generations", self.url);
        let mut body = json!({ "model": model, "prompt": prompt, "n": 1 });
        // Others send this by themselves, and new models of OpenAI reject it.
        if self.url.contains("//generativelanguage.googleapis.com/") {
            body["response_format"] = "b64_json".into();
        }
        let answer = self.client.post(&url, &body)?;
        let picture = &answer["data"][0];
        if let Some(data) = picture["b64_json"].as_str() {
            return BASE64_STANDARD
                .decode(data)
                .map_err(|error| ProviderError::Unexpected(error.to_string()));
        }
        match picture["url"].as_str() {
            Some(url) => self.client.download(url),
            None => Err(ProviderError::Unexpected(
                "There is no picture in it.".into(),
            )),
        }
    }
}

fn info(model: &Value) -> Option<ModelInfo> {
    let id = model["id"].as_str()?;
    // Gemini puts the kind of the resource in front.
    let name = id.strip_prefix("models/").unwrap_or(id);
    let (writes, paints) = match model["architecture"]["output_modalities"].as_array() {
        Some(kinds) => {
            let has = |kind: &str| kinds.iter().any(|known| known == kind);
            (has("text"), has("image"))
        }
        None => (true, sounds_like_painter(name)),
    };
    Some(ModelInfo {
        name: name.to_owned(),
        writes,
        paints,
        ..ModelInfo::named(id)
    })
}

/// Most services tell nothing but the name of a model.
fn sounds_like_painter(name: &str) -> bool {
    const WORDS: [&str; 14] = [
        "image",
        "images",
        "imagen",
        "dall",
        "flux",
        "flux1",
        "flux2",
        "diffusion",
        "sdxl",
        "sd3",
        "seedream",
        "recraft",
        "ideogram",
        "midjourney",
    ];
    let name = name.to_lowercase();
    name.split(|sign: char| !sign.is_alphanumeric())
        .any(|word| WORDS.contains(&word))
}

fn body(request: &Request) -> Value {
    let mut messages = vec![json!({
        "role": "system",
        "content": request.setup.instructions,
    })];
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
        "messages": messages,
        "stream": true,
    });
    if !request.setup.tools.is_empty() {
        let tools = request.setup.tools.iter().map(|tool| {
            json!({ "type": "function", "function": {
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            }})
        });
        body["tools"] = tools.collect();
    }
    body
}

fn content(prompt: &Prompt) -> Value {
    if prompt.attachments.is_empty() {
        return prompt.text.as_str().into();
    }
    let text = |text: &str| json!({ "type": "text", "text": text });
    let mut parts: Vec<Value> = prompt
        .attachments
        .iter()
        .map(|attachment| match attachment.load() {
            Loaded::Text(content) => text(&content),
            Loaded::Picture { media_type, data } => json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{media_type};base64,{data}") },
            }),
        })
        .collect();
    if !prompt.text.is_empty() {
        parts.push(text(&prompt.text));
    }
    parts.into()
}

/// An answer, followed by the results of its calls.
fn answered(answer: &Answer) -> Vec<Value> {
    if answer.text.is_empty() && answer.calls.is_empty() {
        return Vec::new();
    }
    let mut message = json!({ "role": "assistant", "content": answer.text });
    if !answer.calls.is_empty() {
        let calls = answer.calls.iter().map(|call| {
            let mut value = json!({
                "id": call.id,
                "type": "function",
                "function": { "name": call.name, "arguments": call.arguments },
            });
            if let Some(extra) = &call.extra {
                value["extra_content"] = extra.clone();
            }
            value
        });
        message["tool_calls"] = calls.collect();
    }
    let results = answer.calls.iter().map(|call| {
        let outcome = call.outcome.clone().unwrap_or_else(Outcome::stopped);
        json!({ "role": "tool", "tool_call_id": call.id, "content": outcome.text })
    });
    std::iter::once(message).chain(results).collect()
}

#[derive(Default)]
struct OpenAiDecoder {
    /// The calls with the index the service gave them.
    calls: Vec<(u64, ToolCall)>,
    stop: Option<Stop>,
}

impl OpenAiDecoder {
    /// Pieces of a call follow each other. Only the first one has an id, and
    /// some services give every call the same index.
    fn call(&mut self, piece: &Value) -> Option<&mut ToolCall> {
        let index = piece["index"].as_u64().unwrap_or(0);
        let id = piece["id"].as_str().unwrap_or_default();
        let known = match id {
            "" => self.calls.iter().rposition(|(ix, _)| *ix == index),
            _ => self.calls.iter().position(|(_, call)| call.id == id),
        };
        let at = match known {
            Some(at) => at,
            None => {
                let id = match id {
                    "" => format!("call_{}", uuid::Uuid::new_v4().simple()),
                    id => id.to_owned(),
                };
                self.calls.push((index, ToolCall::new(id, "", "")));
                self.calls.len() - 1
            }
        };
        self.calls.get_mut(at).map(|(_, call)| call)
    }
}

impl Decoder for OpenAiDecoder {
    fn read(&mut self, event: Value) -> Result<Vec<Event>, ProviderError> {
        if let Some(error) = event.get("error").filter(|error| !error.is_null()) {
            let message = error["message"].as_str().unwrap_or("Unknown reason");
            return Err(ProviderError::Unexpected(message.to_owned()));
        }
        let choice = &event["choices"][0];
        let delta = &choice["delta"];
        for piece in delta["tool_calls"].as_array().into_iter().flatten() {
            let Some(call) = self.call(piece) else {
                continue;
            };
            let function = &piece["function"];
            if let Some(name) = function["name"].as_str().filter(|_| call.name.is_empty()) {
                call.name = name.to_owned();
            }
            call.arguments
                .push_str(function["arguments"].as_str().unwrap_or_default());
            if let Some(extra) = piece.get("extra_content") {
                call.extra = Some(extra.clone());
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.stop = Some(match reason {
                "length" => Stop::LengthLimit,
                "content_filter" => Stop::Refused,
                _ => Stop::Complete,
            });
        }
        // OpenAI itself does not tell the thoughts. The others use two names.
        let piece = |name: &str| {
            let text = delta[name].as_str().filter(|text| !text.is_empty());
            text.map(str::to_owned)
        };
        let thinking = piece("reasoning_content").or_else(|| piece("reasoning"));
        let thinking = thinking.map(Event::Thinking);
        Ok(thinking
            .into_iter()
            .chain(piece("content").map(Event::Text))
            .collect())
    }

    fn finish(self) -> Option<Reply> {
        Some(Reply {
            calls: self.calls.into_iter().map(|(_, call)| call).collect(),
            blocks: None,
            stop: self.stop?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chat::Setup, provider::http::replay};

    #[test]
    fn text_and_calls_are_put_together_from_pieces() {
        let source = concat!(
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Za\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"żółć\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\":1}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"b\",\"function\":{\"name\":\"search\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{}}\n\n",
            "data: [DONE]\n\n",
        );
        let (answer, reply) = replay(source, OpenAiDecoder::default());
        let reply = reply.unwrap();
        assert_eq!(answer.text, "Zażółć");
        assert_eq!(reply.stop, Stop::Complete);
        let calls: Vec<_> = reply
            .calls
            .iter()
            .map(|call| (&*call.id, &*call.name, &*call.arguments))
            .collect();
        assert_eq!(
            calls,
            [("a", "read_file", "{\"path\":1}"), ("b", "search", "{}")]
        );
    }

    #[test]
    fn thoughts_are_kept_apart_from_the_answer() {
        for name in ["reasoning", "reasoning_content"] {
            let source = format!(
                "data: {{\"choices\":[{{\"delta\":{{\"{name}\":\"Hm\",\"content\":\"\"}}}}]}}\n\n\
                 data: {{\"choices\":[{{\"delta\":{{\"content\":\"Yes\"}},\"finish_reason\":\"stop\"}}]}}\n\n"
            );
            let (answer, _) = replay(&source, OpenAiDecoder::default());
            assert_eq!((&*answer.thinking, &*answer.text), ("Hm", "Yes"));
        }
    }

    #[test]
    fn an_answer_that_breaks_off_is_an_error() {
        let source = "data: {\"choices\":[{\"delta\":{\"content\":\"Hal\"}}]}\n\n";
        let (answer, reply) = replay(source, OpenAiDecoder::default());
        assert_eq!(answer.text, "Hal");
        assert!(matches!(reply, Err(ProviderError::Unexpected(_))));
        let source = "data: {\"error\":{\"message\":\"Overloaded\"}}\n\n";
        let (_, reply) = replay(source, OpenAiDecoder::default());
        assert_eq!(reply, Err(ProviderError::Unexpected("Overloaded".into())));
    }

    #[test]
    fn every_call_is_followed_by_a_result() {
        let answer = Answer {
            calls: vec![ToolCall {
                extra: Some(json!({ "google": { "thought_signature": "x" } })),
                ..ToolCall::new("a", "search", "{}")
            }],
            ..Answer::default()
        };
        let body = body(&Request {
            model: ModelInfo::named("m"),
            setup: Setup {
                instructions: "Be brief.".into(),
                tools: Vec::new(),
            },
            entries: vec![
                Entry::User(Prompt {
                    text: "Hi".into(),
                    attachments: Vec::new(),
                }),
                Entry::Assistant(answer),
                Entry::Assistant(Answer::default()),
            ],
        });
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1]["content"], "Hi");
        assert_eq!(
            messages[2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "x"
        );
        assert_eq!(messages[3]["tool_call_id"], "a");
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn painters_are_found_by_what_is_known_about_them() {
        let painter = |model: Value| {
            let info = info(&model).unwrap();
            (info.writes, info.paints)
        };
        for id in [
            "gpt-image-1",
            "dall-e-3",
            "models/imagen-4.0",
            "black-forest-labs/FLUX.1-dev",
        ] {
            assert!(painter(json!({ "id": id })).1, "{id}");
        }
        for id in ["gpt-5", "llama-3.2-vision", "imagination-7b"] {
            assert_eq!(painter(json!({ "id": id })), (true, false), "{id}");
        }
        let told = json!({ "id": "x/image", "architecture": { "output_modalities": ["text"] } });
        assert_eq!(painter(told), (true, false));
        let told = json!({ "id": "x/y", "architecture": { "output_modalities": ["image"] } });
        assert_eq!(painter(told), (false, true));
    }
}
