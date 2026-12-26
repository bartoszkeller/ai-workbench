//! The content of a chat, independent of any provider and of the interface.

use std::{ops::Range, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{access::AccessMode, provider::ToolSpec};

/// Titles made from the first message are cut to this many characters.
const TITLE_LENGTH: usize = 48;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident,)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn random() -> Self {
                Self(uuid::Uuid::new_v4().to_string())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    )*};
}

ids! {
    ChatId,
    /// Identifies an account or a server that offers models.
    ConnectionId,
}

/// A model of one connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub connection: ConnectionId,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    /// Milliseconds since 1970.
    pub updated: i64,
    pub project: Option<PathBuf>,
    pub model: Option<ModelRef>,
    pub access: AccessMode,
    /// Fixed when the first message is sent.
    pub setup: Option<Setup>,
    pub entries: Vec<Entry>,
}

/// What a model is told before the conversation. It never changes within a
/// chat: providers reuse what they have already read, and some reject a
/// conversation whose beginning was rewritten.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub instructions: String,
    pub tools: Vec<ToolSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    User(Prompt),
    Assistant(Answer),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// A copy of a file that belongs to the chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub path: PathBuf,
    pub kind: AttachmentKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Text,
}

impl AttachmentKind {
    /// Recognizes the content by itself, because names can be wrong.
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() => Some(Self::Text),
            _ => None,
        }
    }

    /// The media type of a picture, or `None` for text.
    pub fn picture_type(self) -> Option<&'static str> {
        match self {
            Self::Png => Some("image/png"),
            Self::Jpeg => Some("image/jpeg"),
            Self::Webp => Some("image/webp"),
            Self::Gif => Some("image/gif"),
            Self::Text => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Text => "txt",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    /// What the model thought before, if the service tells it.
    #[serde(default)]
    pub thinking: String,
    /// Milliseconds spent on the answer and its calls, without the time in
    /// which the person was asked.
    #[serde(default)]
    pub worked: u64,
    #[serde(default)]
    pub calls: Vec<ToolCall>,
    /// The answer exactly as an Anthropic model gave it. It contains signed
    /// reasoning that has to be sent back unchanged.
    #[serde(default)]
    pub blocks: Option<Vec<Value>>,
}

impl Answer {
    pub fn has_thinking(&self) -> bool {
        !self.thinking.trim().is_empty()
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.calls.is_empty() && !self.has_thinking()
    }
}

/// All answers that follow one message.
#[derive(Debug, PartialEq, Eq)]
pub struct Turn {
    pub entries: Range<usize>,
    /// Whether the model did more than to answer.
    pub has_steps: bool,
    pub worked: Duration,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The JSON written by the model. It can be invalid.
    pub arguments: String,
    /// Data of the provider that has to be sent back with the call.
    #[serde(default)]
    pub extra: Option<Value>,
    /// How the call is shown, known once it has been understood.
    #[serde(default)]
    pub preview: Option<Preview>,
    #[serde(default)]
    pub outcome: Option<Outcome>,
}

impl ToolCall {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            extra: None,
            preview: None,
            outcome: None,
        }
    }
}

/// What a tool call is about to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub title: String,
    /// The command, the prompt or the change of a file.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    /// What the model gets to read.
    pub text: String,
    #[serde(default)]
    pub picture: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Done,
    Failed,
    Declined,
    Stopped,
}

impl Outcome {
    pub fn done(text: impl Into<String>) -> Self {
        Self::new(Status::Done, text)
    }

    pub fn failed(text: impl Into<String>) -> Self {
        Self::new(Status::Failed, text)
    }

    pub fn declined() -> Self {
        Self::new(
            Status::Declined,
            "The user declined this action. Do not try it again in another way. \
             Ask what to do instead, or go on without it.",
        )
    }

    pub fn stopped() -> Self {
        Self::new(Status::Stopped, "The user stopped this action.")
    }

    fn new(status: Status, text: impl Into<String>) -> Self {
        Self {
            status,
            text: text.into(),
            picture: None,
        }
    }
}

impl Chat {
    pub fn new(project: Option<PathBuf>, model: Option<ModelRef>, access: AccessMode) -> Self {
        Self {
            id: ChatId::random(),
            title: String::new(),
            updated: 0,
            project,
            model,
            access,
            setup: None,
            entries: Vec::new(),
        }
    }

    /// Adds a message, which also names a chat without a title.
    pub fn ask(&mut self, prompt: Prompt) {
        if self.title.is_empty() {
            self.title = title_of(&prompt);
        }
        self.entries.push(Entry::User(prompt));
        self.touch();
    }

    /// The answers around an entry. There are none around a message.
    pub fn turn(&self, ix: usize) -> Turn {
        let answer = |entry: &Entry| matches!(entry, Entry::Assistant(_));
        let end = (ix + 1).min(self.entries.len());
        let before = self.entries[..end].iter().rev();
        let start = end - before.take_while(|entry| answer(entry)).count();
        let after = self.entries[start..].iter();
        let entries = start..start + after.take_while(|entry| answer(entry)).count();
        let mut turn = Turn {
            entries: entries.clone(),
            has_steps: false,
            worked: Duration::ZERO,
        };
        for entry in &self.entries[entries] {
            if let Entry::Assistant(answer) = entry {
                turn.has_steps |= !answer.calls.is_empty() || answer.has_thinking();
                turn.worked += Duration::from_millis(answer.worked);
            }
        }
        turn
    }

    pub fn pictures(&self, turn: &Turn) -> Vec<PathBuf> {
        let calls = self.entries[turn.entries.clone()]
            .iter()
            .flat_map(|entry| match entry {
                Entry::Assistant(answer) => answer.calls.as_slice(),
                Entry::User(_) => &[],
            });
        calls
            .filter_map(|call| call.outcome.as_ref()?.picture.clone())
            .collect()
    }

    pub fn touch(&mut self) {
        self.updated = jiff::Timestamp::now().as_millisecond();
    }

    /// Removes an answer that ends the chat, so that it can be given again.
    /// Actions that were carried out stay, because they cannot be taken back.
    pub fn drop_last_answer(&mut self) {
        if self
            .answer_mut()
            .is_some_and(|answer| answer.calls.is_empty())
        {
            self.entries.pop();
        }
    }

    pub fn answer_mut(&mut self) -> Option<&mut Answer> {
        match self.entries.last_mut() {
            Some(Entry::Assistant(answer)) => Some(answer),
            Some(Entry::User(_)) | None => None,
        }
    }

    pub fn call_mut(&mut self, id: &str) -> Option<&mut ToolCall> {
        self.answer_mut()?
            .calls
            .iter_mut()
            .find(|call| call.id == id)
    }

    /// Closes calls that nothing will finish any more, and removes an answer
    /// that did not even begin.
    pub fn settle(&mut self) {
        if self.answer_mut().is_some_and(|answer| answer.is_empty()) {
            self.entries.pop();
        }
        if let Some(answer) = self.answer_mut() {
            for call in &mut answer.calls {
                call.outcome.get_or_insert_with(Outcome::stopped);
            }
        }
    }
}

fn title_of(prompt: &Prompt) -> String {
    let line = prompt.text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = match (line, prompt.attachments.first()) {
        (Some(line), _) => line,
        (None, Some(attachment)) => &attachment.name,
        (None, None) => return "New chat".to_owned(),
    };
    match line.char_indices().nth(TITLE_LENGTH) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(text: &str) -> Prompt {
        Prompt {
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn titles_come_from_the_first_line_with_text() {
        assert_eq!(
            title_of(&prompt("\n  Plan a trip to Łódź \nby bus")),
            "Plan a trip to Łódź"
        );
        assert_eq!(title_of(&prompt(" ")), "New chat");
        let long = title_of(&prompt(&"ż".repeat(100)));
        assert_eq!(long.chars().count(), TITLE_LENGTH + 1);
    }

    #[test]
    fn answers_can_be_given_again_but_actions_stay() {
        let mut chat = Chat::new(None, None, AccessMode::default());
        chat.ask(prompt("One"));
        chat.entries.push(Entry::Assistant(Answer::default()));
        chat.drop_last_answer();
        chat.drop_last_answer();
        assert_eq!(chat.entries, [Entry::User(prompt("One"))]);
        let call = ToolCall::new("1", "search", "{}");
        chat.entries.push(Entry::Assistant(Answer {
            calls: vec![call],
            ..Answer::default()
        }));
        chat.drop_last_answer();
        assert_eq!(chat.entries.len(), 2);
    }

    #[test]
    fn a_turn_is_everything_between_two_messages() {
        let mut chat = Chat::new(None, None, AccessMode::default());
        let step = Answer {
            calls: vec![ToolCall::new("1", "search", "{}")],
            worked: 1500,
            ..Answer::default()
        };
        chat.ask(prompt("One"));
        chat.entries.push(Entry::Assistant(step.clone()));
        chat.entries.push(Entry::Assistant(Answer {
            text: "Found".into(),
            worked: 500,
            ..Answer::default()
        }));
        chat.ask(prompt("Two"));
        let turn = Turn {
            entries: 1..3,
            has_steps: true,
            worked: Duration::from_secs(2),
        };
        assert_eq!(chat.turn(1), turn);
        assert_eq!(chat.turn(2), turn);
        assert_eq!(chat.turn(3).entries, 4..4);
        assert!(!chat.turn(3).has_steps);
    }

    #[test]
    fn content_decides_about_the_kind_of_a_file() {
        assert_eq!(
            AttachmentKind::detect(b"\x89PNG\r\n"),
            Some(AttachmentKind::Png)
        );
        assert_eq!(
            AttachmentKind::detect("zażółć".as_bytes()),
            Some(AttachmentKind::Text)
        );
        assert_eq!(AttachmentKind::detect(b""), Some(AttachmentKind::Text));
        assert_eq!(AttachmentKind::detect(b"MZ\0\x01"), None);
    }
}
