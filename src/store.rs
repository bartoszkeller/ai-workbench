//! Settings and chats on disk. Every function may block.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    access::AccessMode,
    chat::{Attachment, AttachmentKind, Chat, ChatId, ConnectionId, ModelRef},
};

/// Larger files would not fit into a request.
const MAX_ATTACHMENT: u64 = 5 * 1024 * 1024;
const RECENT_PROJECTS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub connections: Vec<Connection>,
    /// Used for the next chat.
    pub model: Option<ModelRef>,
    /// The default for pictures.
    pub image_model: Option<ModelRef>,
    /// Whether to ask for a model for every picture, in spite of the default.
    pub ask_for_image_model: bool,
    pub access: AccessMode,
    pub theme: ThemeChoice,
    /// The latest first.
    pub projects: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl Settings {
    pub fn remember_project(&mut self, project: &Path) {
        self.projects.retain(|known| known != project);
        self.projects.insert(0, project.to_owned());
        self.projects.truncate(RECENT_PROJECTS);
    }
}

/// An account or a server. Its key is kept in the credential store of the
/// system and never written here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: ConnectionId,
    pub name: String,
    pub protocol: Protocol,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// The chat completions of OpenAI, which most services and local servers offer.
    OpenAi,
    Anthropic,
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

/// Everything that could be read at startup.
#[derive(Debug, Default)]
pub struct Saved {
    pub settings: Settings,
    pub chats: Vec<Chat>,
    /// Files that are broken. They were kept under another name.
    pub unreadable: usize,
}

#[derive(Debug)]
pub enum AttachError {
    Unreadable,
    TooLarge,
    Unsupported,
}

impl AttachError {
    pub fn message(&self, name: &str) -> String {
        match self {
            AttachError::Unreadable => format!("Could not read “{name}”"),
            AttachError::TooLarge => format!("“{name}” is larger than 5 MB"),
            AttachError::Unsupported => format!("“{name}” is neither a picture nor text"),
        }
    }
}

impl From<io::Error> for AttachError {
    fn from(_: io::Error) -> Self {
        AttachError::Unreadable
    }
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The usual place for data of an app on this system.
    pub fn default_root(app: &str) -> Option<PathBuf> {
        let dirs = directories::ProjectDirs::from("", "", app)?;
        Some(dirs.data_dir().to_owned())
    }

    pub fn load(&self) -> io::Result<Saved> {
        fs::create_dir_all(self.chats())?;
        let mut saved = Saved::default();
        match read(&self.settings())? {
            Found::Value(settings) => saved.settings = settings,
            Found::Broken => saved.unreadable += 1,
            Found::Nothing => {}
        }
        for file in fs::read_dir(self.chats())? {
            let path = file?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match read::<Chat>(&path)? {
                Found::Value(mut chat) => {
                    // The app may have been closed during a call.
                    chat.settle();
                    saved.chats.push(chat);
                }
                Found::Broken => saved.unreadable += 1,
                Found::Nothing => {}
            }
        }
        Ok(saved)
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        write(&self.settings(), settings)
    }

    pub fn save_chat(&self, chat: &Chat) -> io::Result<()> {
        write(&self.chat(&chat.id), chat)
    }

    pub fn delete_chat(&self, id: &ChatId) -> io::Result<()> {
        match fs::remove_file(self.chat(id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Copies a file, so that the chat stays complete when the original changes.
    pub fn attach_file(&self, path: &Path) -> Result<Attachment, AttachError> {
        if fs::metadata(path)?.len() > MAX_ATTACHMENT {
            return Err(AttachError::TooLarge);
        }
        let name = path.file_name().unwrap_or(path.as_os_str());
        self.attach(name.to_string_lossy().into_owned(), &fs::read(path)?)
    }

    pub fn attach(&self, name: String, bytes: &[u8]) -> Result<Attachment, AttachError> {
        if bytes.len() as u64 > MAX_ATTACHMENT {
            return Err(AttachError::TooLarge);
        }
        let kind = AttachmentKind::detect(bytes).ok_or(AttachError::Unsupported)?;
        let path = self.save_file(bytes, kind.extension())?;
        Ok(Attachment { name, path, kind })
    }

    /// Keeps content that belongs to a chat under a new name.
    pub fn save_file(&self, bytes: &[u8], extension: &str) -> io::Result<PathBuf> {
        let folder = self.root.join("files");
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{}.{extension}", uuid::Uuid::new_v4()));
        fs::write(&path, bytes)?;
        Ok(path)
    }

    fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    fn chats(&self) -> PathBuf {
        self.root.join("chats")
    }

    fn chat(&self, id: &ChatId) -> PathBuf {
        self.chats().join(format!("{}.json", id.as_str()))
    }
}

enum Found<T> {
    Value(T),
    Broken,
    Nothing,
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Found<T>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Nothing),
        Err(error) => return Err(error),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok(Found::Value(value)),
        Err(_) => {
            fs::rename(path, path.with_extension("broken"))?;
            Ok(Found::Broken)
        }
    }
}

/// Replaces the file in one step, so that a crash never leaves half of it.
fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("new");
    let mut file = fs::File::create(&temporary)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Answer, Entry, Prompt, Status, ToolCall};

    fn store() -> (tempfile::TempDir, Store) {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().join("data"));
        (folder, store)
    }

    fn chat(text: &str) -> Chat {
        let mut chat = Chat::new(None, None, AccessMode::default());
        chat.ask(Prompt {
            text: text.into(),
            attachments: Vec::new(),
        });
        chat
    }

    #[test]
    fn chats_and_settings_come_back() {
        let (_folder, store) = store();
        assert_eq!(store.load().unwrap().settings, Settings::default());
        let chat = chat("Zażółć gęślą jaźń 🙂");
        let mut settings = Settings::default();
        settings.remember_project(Path::new("one"));
        store.save_chat(&chat).unwrap();
        store.save_settings(&settings).unwrap();
        let saved = store.load().unwrap();
        assert_eq!(saved.chats, std::slice::from_ref(&chat));
        assert_eq!(saved.settings, settings);
        store.delete_chat(&chat.id).unwrap();
        store.delete_chat(&chat.id).unwrap();
        assert!(store.load().unwrap().chats.is_empty());
    }

    #[test]
    fn a_broken_file_is_kept_and_does_not_stop_the_start() {
        let (_folder, store) = store();
        store.save_chat(&chat("Fine")).unwrap();
        fs::write(store.chats().join("x.json"), "{").unwrap();
        fs::write(store.settings(), "nonsense").unwrap();
        let saved = store.load().unwrap();
        assert_eq!((saved.chats.len(), saved.unreadable), (1, 2));
        assert!(store.chats().join("x.broken").exists());
        assert_eq!(store.load().unwrap().unreadable, 0);
    }

    #[test]
    fn calls_that_were_running_are_stopped_after_a_restart() {
        let (_folder, store) = store();
        let mut chat = chat("Build it");
        chat.entries.push(Entry::Assistant(Answer {
            calls: vec![ToolCall::new("1", "run_command", "{}")],
            ..Answer::default()
        }));
        store.save_chat(&chat).unwrap();
        let mut saved = store.load().unwrap();
        let call = saved.chats[0].call_mut("1").unwrap();
        assert_eq!(call.outcome.as_ref().unwrap().status, Status::Stopped);
    }

    #[test]
    fn the_latest_projects_come_first_without_repetition() {
        let mut settings = Settings::default();
        for name in ["a", "b", "a"] {
            settings.remember_project(Path::new(name));
        }
        assert_eq!(settings.projects, [PathBuf::from("a"), PathBuf::from("b")]);
    }

    #[test]
    fn attachments_are_copies() {
        let (folder, store) = store();
        let original = folder.path().join("notes.md");
        fs::write(&original, "Hello").unwrap();
        let attachment = store.attach_file(&original).unwrap();
        fs::remove_file(&original).unwrap();
        assert_eq!(attachment.name, "notes.md");
        assert_eq!(fs::read(attachment.path).unwrap(), b"Hello");
        assert!(matches!(
            store.attach("a.exe".into(), b"MZ\0"),
            Err(AttachError::Unsupported)
        ));
    }
}
