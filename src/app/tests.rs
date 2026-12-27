use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_channel::{Receiver, Sender};
use gpui::{
    ClipboardItem, Image, ImageFormat, InputEvent as _, Modifiers, MouseButton, MouseMoveEvent,
    MouseUpEvent, TestAppContext, VisualTestContext, point,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::{
    access::AccessMode,
    chat::{Answer, ConnectionId, Entry, Status, ToolCall},
    conversation::Question,
    provider::{Event, ModelInfo, Provider, ProviderError, Reply, Request, Stop},
    store::{Connection, Protocol},
};

/// A service whose answers are written by the test.
#[derive(Default)]
struct Double {
    asked: Mutex<Vec<(Request, Sender<Event>)>>,
    /// The models that were asked for a picture.
    painted: Mutex<Vec<String>>,
}

impl Provider for Double {
    fn models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let painter = ModelInfo {
            writes: false,
            paints: true,
            ..ModelInfo::named("brush")
        };
        Ok(vec![
            ModelInfo::named("small"),
            ModelInfo::named("large"),
            painter,
        ])
    }

    fn stream(&self, request: Request) -> Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        self.asked.lock().unwrap().push((request, sender));
        receiver
    }

    fn picture(&self, model: &str, _: &str) -> Result<Vec<u8>, ProviderError> {
        self.painted.lock().unwrap().push(model.to_owned());
        Err(ProviderError::Unexpected("No pictures here".to_owned()))
    }
}

struct App {
    data: TempDir,
    model: Arc<Double>,
    workbench: Entity<Workbench>,
}

/// Opens the window with two models, of which "small" is chosen.
fn open(cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    cx.update(|cx| {
        oxigen_ui::init(cx);
        bind_keys(cx);
    });
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path().to_owned());
    let (workbench, cx) = cx.add_window_view(|window, cx| Workbench::new(store, window, cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let model = Arc::new(Double::default());
    let app = App {
        data,
        model,
        workbench,
    };
    let id = ConnectionId::random();
    let connection = Connection {
        id: id.clone(),
        name: "Double".to_owned(),
        protocol: Protocol::OpenAi,
        url: String::new(),
    };
    let shared = app.shared(cx);
    let double = app.model.clone();
    shared
        .connections
        .update(cx, |all, cx| all.add_double(connection, double, cx));
    let small = ModelRef {
        connection: id,
        model: "small".to_owned(),
    };
    app.workbench
        .update(cx, |this, cx| this.set_model(ModelUse::Chat, small, cx));
    cx.run_until_parked();
    (app, cx)
}

impl App {
    fn shared(&self, cx: &mut VisualTestContext) -> Shared {
        self.workbench
            .update(cx, |this, _| this.desk().unwrap().shared.clone())
    }

    fn chat(&self, cx: &mut VisualTestContext) -> Entity<Conversation> {
        self.workbench
            .update(cx, |this, cx| this.desk().unwrap().current(cx).unwrap())
    }

    fn entries(&self, cx: &mut VisualTestContext) -> Vec<Entry> {
        let chat = self.chat(cx);
        chat.read_with(cx, |chat, _| chat.chat().entries.clone())
    }

    fn last_answer(&self, cx: &mut VisualTestContext) -> Answer {
        match self.entries(cx).pop() {
            Some(Entry::Assistant(answer)) => answer,
            other => panic!("not an answer: {other:?}"),
        }
    }

    fn listed(&self, cx: &mut VisualTestContext) -> usize {
        self.workbench
            .update(cx, |this, _| this.desk().unwrap().chats.len())
    }

    fn saved(&self) -> Vec<Chat> {
        let store = Store::new(self.data.path().to_owned());
        store.load().unwrap().chats
    }

    fn requests(&self) -> usize {
        self.model.asked.lock().unwrap().len()
    }

    /// Lets the model say something.
    fn say(&self, event: Event, cx: &mut VisualTestContext) {
        let sender = self.model.asked.lock().unwrap().last().unwrap().1.clone();
        // Nobody listens after a stop.
        sender.try_send(event).ok();
        cx.run_until_parked();
    }

    fn finish(&self, calls: Vec<ToolCall>, cx: &mut VisualTestContext) {
        let reply = Reply {
            calls,
            blocks: None,
            stop: Stop::Complete,
        };
        self.say(Event::Finished(reply), cx);
    }

    fn work_in(&self, folder: &Path, cx: &mut VisualTestContext) {
        self.chat(cx)
            .update(cx, |chat, cx| chat.set_project(Some(folder.to_owned()), cx));
    }

    /// Waits for a tool that works on its own thread, until the model is asked
    /// for the next step.
    fn wait_for_request(&self, count: usize, cx: &mut VisualTestContext) {
        for _ in 0..500 {
            cx.run_until_parked();
            if self.requests() >= count {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the model was not asked again");
    }

    fn painted(&self) -> Vec<String> {
        self.model.painted.lock().unwrap().clone()
    }

    /// Lets the model ask for a picture.
    fn want_picture(&self, cx: &mut VisualTestContext) {
        // Pictures are made on a thread of their own.
        cx.executor().allow_parking();
        write(cx, "Paint a cat");
        self.finish(
            vec![call("generate_image", json!({ "prompt": "A cat" }))],
            cx,
        );
    }

    fn decide(&self, allowed: bool, cx: &mut VisualTestContext) {
        self.chat(cx)
            .update(cx, |chat, cx| chat.decide(allowed, cx));
        cx.run_until_parked();
    }
}

fn write(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall::new("1".to_owned(), name.to_owned(), arguments.to_string())
}

#[gpui::test]
fn an_answer_arrives_in_pieces_and_is_saved(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    assert_eq!(app.listed(cx), 0);
    write(cx, "Hello");
    assert_eq!((app.requests(), app.listed(cx)), (1, 1));
    app.say(Event::Text("Good ".to_owned()), cx);
    app.say(Event::Text("morning".to_owned()), cx);
    assert_eq!(app.last_answer(cx).text, "Good morning");
    assert!(app.chat(cx).read_with(cx, |chat, _| chat.is_working()));
    app.finish(Vec::new(), cx);
    assert!(!app.chat(cx).read_with(cx, |chat, _| chat.is_working()));
    let saved = app.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].entries, app.entries(cx));
}

#[gpui::test]
fn enter_sends_and_shift_enter_breaks_the_line(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("three".to_owned()));
    cx.simulate_input("one");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("two ");
    cx.simulate_keystrokes(shortcut!("v"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let entries = app.entries(cx);
    let Entry::User(prompt) = &entries[0] else {
        panic!("not a prompt")
    };
    assert_eq!(prompt.text, "one\ntwo three");
}

#[gpui::test]
fn a_change_waits_for_the_person(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let file = project.path().join("note.txt");
    let change = || {
        vec![call(
            "write_file",
            json!({ "path": "note.txt", "text": "hi" }),
        )]
    };
    let (app, cx) = open(cx);
    app.work_in(project.path(), cx);
    write(cx, "Write a note");
    app.finish(change(), cx);
    assert!(app.chat(cx).read_with(cx, |chat, _| chat.needs_attention()));
    assert!(!file.exists());
    app.decide(false, cx);
    assert!(!file.exists());
    // The model hears about it and may go on.
    assert_eq!(app.requests(), 2);
    app.finish(change(), cx);
    app.decide(true, cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hi");
    assert_eq!(app.requests(), 3);
}

#[gpui::test]
fn a_freer_mode_approves_what_is_waiting(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (app, cx) = open(cx);
    app.work_in(project.path(), cx);
    write(cx, "Write a note");
    let arguments = json!({ "path": "note.txt", "text": "hi" });
    app.finish(vec![call("write_file", arguments)], cx);
    app.chat(cx).update(cx, |chat, cx| {
        chat.set_access(AccessMode::EditFreely, cx);
    });
    cx.run_until_parked();
    assert!(project.path().join("note.txt").exists());
}

#[gpui::test]
fn stopping_ends_open_actions(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (app, cx) = open(cx);
    app.work_in(project.path(), cx);
    write(cx, "Write a note");
    let arguments = json!({ "path": "note.txt", "text": "hi" });
    app.finish(vec![call("write_file", arguments)], cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let chat = app.chat(cx);
    assert!(!chat.read_with(cx, |chat, _| chat.is_working() || chat.needs_attention()));
    let answer = app.last_answer(cx);
    let outcome = answer.calls[0].outcome.as_ref().unwrap();
    assert_ne!(outcome.status, Status::Done);
    assert!(!project.path().join("note.txt").exists());
}

#[gpui::test]
fn a_failed_answer_can_be_asked_for_again(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "Hello");
    app.say(Event::Text("Half".to_owned()), cx);
    app.say(
        Event::Failed(ProviderError::Unreachable("Offline".to_owned())),
        cx,
    );
    let chat = app.chat(cx);
    assert!(chat.read_with(cx, |chat, _| chat.problem().unwrap().can_retry));
    chat.update(cx, |chat, cx| chat.retry(cx));
    cx.run_until_parked();
    app.say(Event::Text("Whole".to_owned()), cx);
    app.finish(Vec::new(), cx);
    assert_eq!(app.entries(cx).len(), 2);
    assert_eq!(app.last_answer(cx).text, "Whole");
    assert!(chat.read_with(cx, |chat, _| chat.problem().is_none()));
}

#[gpui::test]
fn a_deleted_chat_can_be_brought_back(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "Hello");
    app.finish(Vec::new(), cx);
    let chat = app.saved().remove(0);
    cx.dispatch_action(DeleteChat);
    cx.run_until_parked();
    assert_eq!((app.listed(cx), app.saved().len()), (0, 0));
    for _ in 0..2 {
        app.workbench.update_in(cx, |this, window, cx| {
            this.restore(chat.clone(), true, window, cx);
        });
    }
    cx.run_until_parked();
    assert_eq!(app.listed(cx), 1);
    assert_eq!(app.saved(), [chat]);
}

#[gpui::test]
fn a_chat_can_be_renamed(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "Hello");
    app.finish(Vec::new(), cx);
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    cx.simulate_input("Greeting");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(app.saved()[0].title, "Greeting");
}

#[gpui::test]
fn the_palette_chooses_the_model(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    cx.simulate_keystrokes(shortcut!("m"));
    cx.run_until_parked();
    cx.simulate_input("large");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let chat = app.chat(cx);
    let model = chat.read_with(cx, |chat, _| chat.chat().model.clone().unwrap());
    assert_eq!(model.model, "large");
    let settings = app.shared(cx).settings;
    let next = settings.read_with(cx, |settings, _| settings.model.clone());
    assert_eq!(next, Some(model));
    write(cx, "Hello");
    assert_eq!(app.model.asked.lock().unwrap()[0].0.model.id, "large");
}

#[gpui::test]
fn every_chat_goes_on_while_another_one_is_open(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "First");
    let first = app.chat(cx);
    cx.simulate_keystrokes(shortcut!("n"));
    cx.run_until_parked();
    assert_ne!(app.chat(cx), first);
    app.say(Event::Text("Still here".to_owned()), cx);
    app.finish(Vec::new(), cx);
    let entries = first.read_with(cx, |chat, _| chat.chat().entries.clone());
    assert!(matches!(&entries[1], Entry::Assistant(answer) if answer.text == "Still here"));
}

#[gpui::test]
fn an_unsent_message_stays(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "First");
    app.finish(Vec::new(), cx);
    let first = app.chat(cx);
    cx.simulate_keystrokes(shortcut!("n"));
    cx.simulate_input("Half a thou");
    app.workbench
        .update_in(cx, |this, window, cx| this.show(first, window, cx));
    cx.simulate_keystrokes(shortcut!("n"));
    write(cx, "ght");
    let entries = app.entries(cx);
    assert!(matches!(&entries[0], Entry::User(prompt) if prompt.text == "Half a thought"));
}

#[gpui::test]
fn a_pasted_picture_is_sent(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    let png = b"\x89PNG\r\n\x1a\n".to_vec();
    let picture = Image::from_bytes(ImageFormat::Png, png.clone());
    cx.write_to_clipboard(ClipboardItem::new_image(&picture));
    cx.simulate_keystrokes(shortcut!("v"));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let Some(Entry::User(prompt)) = app.entries(cx).into_iter().next() else {
        panic!("nothing was sent")
    };
    let file = &prompt.attachments[0];
    assert_eq!(file.kind.picture_type(), Some("image/png"));
    assert_eq!(std::fs::read(&file.path).unwrap(), png);
    assert_eq!(app.requests(), 1);
}

#[gpui::test]
fn text_of_several_messages_can_be_copied(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "Question");
    app.say(Event::Text("First\n\nSecond".to_owned()), cx);
    app.finish(Vec::new(), cx);
    let copied = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(shortcut!("c"));
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    let size = cx.update(|window, _| window.viewport_size());
    let (top, bottom) = (
        point(px(250.), px(46.)),
        point(size.width - px(8.), px(400.)),
    );
    cx.simulate_mouse_down(top, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(bottom, MouseButton::Left, Modifiers::default());
    // Both arrive before the next frame.
    cx.update(|window, cx| {
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: bottom,
            modifiers: Modifiers::default(),
            click_count: 1,
        };
        window.dispatch_event(up.to_platform_input(), cx);
        let back = MouseMoveEvent {
            position: top,
            ..MouseMoveEvent::default()
        };
        window.dispatch_event(back.to_platform_input(), cx);
    });
    assert_eq!(copied(cx).as_deref(), Some("Question\n\nFirst\n\nSecond"));
    cx.write_to_clipboard(ClipboardItem::new_string("old".to_owned()));
    cx.simulate_click(top, Modifiers::default());
    assert_eq!(copied(cx).as_deref(), Some("old"));
    cx.simulate_keystrokes(shortcut!("a"));
    assert_eq!(copied(cx).as_deref(), Some("Question\n\nFirst\n\nSecond"));
}

#[gpui::test]
fn a_picture_without_a_default_model_waits_for_one(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.want_picture(cx);
    let chat = app.chat(cx);
    let question = chat.read_with(cx, |chat, _| chat.question("1"));
    assert_eq!(question, Some(Question::ImageModel));
    // More access does not choose a model.
    chat.update(cx, |chat, cx| chat.set_access(AccessMode::Full, cx));
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, _| chat.needs_attention()));
    app.workbench.update_in(cx, |this, window, cx| {
        this.choose_model(ModelUse::ThisPicture, window, cx);
    });
    cx.run_until_parked();
    // Only the model for pictures is offered, so it is the first one.
    cx.simulate_keystrokes("enter");
    app.wait_for_request(2, cx);
    assert_eq!(app.painted(), ["brush"]);
    let settings = app.shared(cx).settings;
    assert!(settings.read_with(cx, |settings, _| settings.image_model.is_none()));
}

#[gpui::test]
fn a_picture_can_be_declined(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    app.want_picture(cx);
    app.decide(false, cx);
    assert!(app.painted().is_empty());
    assert_eq!(app.requests(), 2);
}

#[gpui::test]
fn the_default_model_for_pictures_is_used_unless_switched_off(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    let shared = app.shared(cx);
    let brush = shared.connections.read_with(cx, |all, _| all.painters());
    let brush = brush[0].0.clone();
    app.workbench.update(cx, |this, cx| {
        this.set_model(ModelUse::Pictures, brush, cx);
    });
    app.want_picture(cx);
    app.wait_for_request(2, cx);
    assert_eq!(app.painted(), ["brush"]);
    app.finish(Vec::new(), cx);
    shared
        .settings
        .update(cx, |settings, _| settings.ask_for_image_model = true);
    app.want_picture(cx);
    assert_eq!(app.painted().len(), 1);
    assert!(app.chat(cx).read_with(cx, |chat, _| chat.needs_attention()));
}

#[gpui::test]
fn thoughts_and_the_time_of_every_step_are_kept(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (app, cx) = open(cx);
    app.work_in(project.path(), cx);
    write(cx, "What is here?");
    app.say(Event::Thinking("I should ".to_owned()), cx);
    app.say(Event::Thinking("look.".to_owned()), cx);
    std::thread::sleep(Duration::from_millis(5));
    app.finish(vec![call("list_files", json!({}))], cx);
    app.say(Event::Text("Nothing".to_owned()), cx);
    app.finish(Vec::new(), cx);
    let entries = app.entries(cx);
    let Entry::Assistant(step) = &entries[1] else {
        panic!("not an answer")
    };
    assert_eq!(step.thinking, "I should look.");
    assert!(step.worked >= 5);
    let turn = app
        .chat(cx)
        .read_with(cx, |chat, _| (chat.chat().turn(1), chat.busy_for()));
    assert!(turn.0.has_steps && turn.0.entries == (1..3));
    assert_eq!(turn.1, Duration::ZERO);
}

#[gpui::test]
fn the_sidebar_covers_a_narrow_window_until_it_is_closed(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    let covers = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        app.workbench
            .read_with(cx, |this, _| this.narrow && !this.collapsed)
    };
    cx.simulate_resize(gpui::size(px(500.), px(600.)));
    assert!(!covers(cx));
    cx.simulate_keystrokes(shortcut!("b"));
    assert!(covers(cx));
    cx.simulate_keystrokes("escape");
    assert!(!covers(cx));
    // The message field has the focus again.
    write(cx, "Hello");
    assert_eq!(app.requests(), 1);
    cx.simulate_keystrokes(shortcut!("b"));
    assert!(covers(cx));
    cx.simulate_click(point(px(450.), px(300.)), Modifiers::default());
    assert!(!covers(cx));
    cx.simulate_keystrokes(shortcut!("b"));
    cx.simulate_keystrokes(shortcut!("n"));
    assert!(!covers(cx));
}

#[gpui::test]
fn any_chat_in_the_list_can_be_renamed_and_deleted(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "First");
    app.finish(Vec::new(), cx);
    let first = app.chat(cx);
    cx.simulate_keystrokes(shortcut!("n"));
    write(cx, "Second");
    app.finish(Vec::new(), cx);
    let second = app.chat(cx);
    // Its row is below "New chat", the title of the group, and the latest chat.
    let row = point(px(100.), px(44. + 34. + 34. + 34. + 17.));
    let choose = |keys: &str, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };
    choose("down enter", cx);
    cx.simulate_input("Greeting");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let title = |chat: &Entity<Conversation>, cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.chat().title.clone())
    };
    assert_eq!(title(&first, cx), "Greeting");
    assert_eq!(title(&second, cx), "Second");
    choose("up enter", cx);
    assert_eq!(app.saved().len(), 1);
    assert_eq!(app.saved()[0].title, "Second");
    // The open chat stays open.
    assert!(app.chat(cx) == second);
}

#[gpui::test]
fn a_picture_opens_above_the_chat_until_it_is_closed(cx: &mut TestAppContext) {
    let (app, cx) = open(cx);
    write(cx, "Hello");
    app.finish(Vec::new(), cx);
    let shown = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        app.workbench
            .update(cx, |this, _| this.desk().unwrap().lightbox.is_some())
    };
    let show = |cx: &mut VisualTestContext| {
        app.workbench.update_in(cx, |this, window, cx| {
            this.show_picture(PathBuf::from("missing.png"), window, cx);
        });
    };
    show(cx);
    assert!(shown(cx));
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx));
    show(cx);
    assert!(shown(cx));
    cx.simulate_click(point(px(30.), px(300.)), Modifiers::default());
    assert!(!shown(cx));
    // The message field has the focus again.
    write(cx, "Again");
    assert_eq!(app.requests(), 2);
}
