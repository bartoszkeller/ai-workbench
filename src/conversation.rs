//! A chat in progress: asks the model, carries out what it wants to do and
//! waits for approvals.

use std::path::PathBuf;

use async_channel::Sender;
use gpui::{AsyncApp, Context, Entity, EventEmitter, SharedString, Task, WeakEntity};

use crate::{
    access::{AccessMode, Risk},
    chat::{Answer, Chat, Entry, ModelRef, Outcome, Prompt},
    connections::Connections,
    provider::{Event, ProviderError, Reply, Request, Stop},
    store::{Settings, Store},
    tools::{self, Action, Services},
};

/// What every part of the app works with.
#[derive(Clone)]
pub struct Shared {
    pub store: Store,
    pub settings: Entity<Settings>,
    pub connections: Entity<Connections>,
}

pub struct Conversation {
    chat: Chat,
    shared: Shared,
    /// Dropping it stops the model and its actions.
    work: Option<Task<()>>,
    approval: Option<Approval>,
    problem: Option<Problem>,
}

/// An action that waits for the person.
struct Approval {
    call: String,
    risk: Risk,
    answer: Sender<bool>,
}

/// Why there is no complete answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub title: SharedString,
    pub detail: SharedString,
    pub can_retry: bool,
}

/// The chat has reached a state that is worth keeping.
pub struct Changed;

impl EventEmitter<Changed> for Conversation {}

enum Halt {
    /// The chat was closed. Nobody needs the result.
    Gone,
    Problem(Problem),
}

impl Problem {
    fn new(title: &'static str, detail: &'static str) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            can_retry: false,
        }
    }
}

impl From<ProviderError> for Problem {
    fn from(error: ProviderError) -> Self {
        Self {
            title: error.title().into(),
            detail: error.detail().to_owned().into(),
            can_retry: true,
        }
    }
}

impl Conversation {
    pub fn new(chat: Chat, shared: Shared) -> Self {
        Self {
            chat,
            shared,
            work: None,
            approval: None,
            problem: None,
        }
    }

    pub fn chat(&self) -> &Chat {
        &self.chat
    }

    pub fn is_working(&self) -> bool {
        self.work.is_some()
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    /// Whether the call with this id waits for the person.
    pub fn waits_for_approval(&self, call: &str) -> bool {
        self.approval.as_ref().is_some_and(|open| open.call == call)
    }

    pub fn needs_attention(&self) -> bool {
        self.approval.is_some()
    }

    pub fn send(&mut self, prompt: Prompt, cx: &mut Context<Self>) {
        if self.is_working() {
            return;
        }
        let project = self.chat.project.as_deref();
        self.chat.setup.get_or_insert_with(|| tools::setup(project));
        self.chat.ask(prompt);
        self.start(cx);
    }

    /// Asks for the last answer once more.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if !self.is_working() {
            self.chat.drop_last_answer();
            self.start(cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.work = None;
        self.approval = None;
        self.chat.settle();
        self.changed(cx);
    }

    /// Answers the open question about an action.
    pub fn decide(&mut self, allowed: bool, cx: &mut Context<Self>) {
        if let Some(approval) = self.approval.take() {
            // The other side is gone if the chat was stopped at the same time.
            approval.answer.try_send(allowed).ok();
            cx.notify();
        }
    }

    pub fn set_access(&mut self, access: AccessMode, cx: &mut Context<Self>) {
        self.chat.access = access;
        if self
            .approval
            .as_ref()
            .is_some_and(|open| access.allows(open.risk))
        {
            self.decide(true, cx);
        }
        self.changed(cx);
    }

    pub fn set_model(&mut self, model: ModelRef, cx: &mut Context<Self>) {
        self.chat.model = Some(model);
        self.changed(cx);
    }

    /// Chooses the folder to work in, until the chat has begun.
    pub fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.chat.setup.is_none() {
            self.chat.project = project;
            cx.notify();
        }
    }

    pub fn rename(&mut self, title: String, cx: &mut Context<Self>) {
        self.chat.title = title;
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.work = Some(cx.spawn(async move |this, cx| {
            let problem = match work(&this, cx).await {
                Ok(()) => None,
                Err(Halt::Problem(problem)) => Some(problem),
                Err(Halt::Gone) => return,
            };
            // Fails only if the chat is gone.
            this.update(cx, |this, cx| {
                this.chat.settle();
                this.chat.touch();
                this.problem = problem;
                // The task ends right after this, so nothing is canceled.
                if let Some(work) = this.work.take() {
                    work.detach();
                }
                this.changed(cx);
            })
            .ok();
        }));
        self.changed(cx);
    }

    fn request(&self, cx: &Context<Self>) -> Result<async_channel::Receiver<Event>, Halt> {
        let missing = |title, detail| Halt::Problem(Problem::new(title, detail));
        let connections = self.shared.connections.read(cx);
        let model =
            self.chat.model.as_ref().ok_or_else(|| {
                missing("No model is chosen", "Choose one below the message field.")
            })?;
        let provider = connections.provider(&model.connection).ok_or_else(|| {
            missing(
                "The connection of this model is not available",
                "Choose another model, or add the connection in the settings.",
            )
        })?;
        let setup = self.chat.setup.clone();
        Ok(provider.stream(Request {
            model: connections.info(model),
            setup: setup.unwrap_or_else(|| tools::setup(self.chat.project.as_deref())),
            entries: self.chat.entries.clone(),
        }))
    }

    fn services(&self, cx: &Context<Self>) -> Services {
        let painter = self.shared.settings.read(cx).image_model.clone();
        let connections = self.shared.connections.read(cx);
        Services {
            store: self.shared.store.clone(),
            painter: painter
                .and_then(|model| Some((connections.provider(&model.connection)?, model.model))),
        }
    }

    fn append(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(answer) = self.chat.answer_mut() {
            answer.text.push_str(text);
            cx.notify();
        }
    }

    fn complete(&mut self, reply: Reply, cx: &mut Context<Self>) -> Vec<String> {
        let Some(answer) = self.chat.answer_mut() else {
            return Vec::new();
        };
        answer.calls = reply.calls;
        // A refused answer must not be sent back as if it were complete.
        answer.blocks = reply.blocks.filter(|_| reply.stop != Stop::Refused);
        let ids = answer.calls.iter().map(|call| call.id.clone()).collect();
        self.changed(cx);
        ids
    }

    fn finish_call(&mut self, id: &str, outcome: Outcome, cx: &mut Context<Self>) {
        if let Some(call) = self.chat.call_mut(id) {
            call.outcome = Some(outcome);
        }
        self.changed(cx);
    }

    /// Returns where the decision arrives, or `None` if there is nothing to ask.
    fn ask(
        &mut self,
        id: &str,
        action: &Action,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<bool>> {
        if let Some(call) = self.chat.call_mut(id) {
            call.preview = Some(action.preview());
        }
        cx.notify();
        let risk = action.risk();
        if self.chat.access.allows(risk) {
            return None;
        }
        let (answer, decision) = async_channel::bounded(1);
        self.approval = Some(Approval {
            call: id.to_owned(),
            risk,
            answer,
        });
        Some(decision)
    }
}

/// Lets model and tools take turns until the model has nothing left to do.
async fn work(this: &WeakEntity<Conversation>, cx: &mut AsyncApp) -> Result<(), Halt> {
    loop {
        let reply = answer(this, cx).await?;
        let stop = reply.stop;
        let calls = update(this, cx, |this, cx| this.complete(reply, cx))?;
        match stop {
            Stop::Complete if calls.is_empty() => return Ok(()),
            Stop::Complete => {
                for call in calls {
                    act(this, &call, cx).await?;
                }
            }
            Stop::LengthLimit if calls.is_empty() => {
                return Err(Halt::Problem(Problem::new(
                    "The answer is incomplete",
                    "It reached the greatest length of this model. Ask it to go on.",
                )));
            }
            // The last call may be cut off in the middle of its arguments.
            Stop::LengthLimit => {
                for call in calls {
                    let outcome = Outcome::failed(
                        "Not carried out, because your answer was too long. Use smaller steps.",
                    );
                    update(this, cx, |this, cx| this.finish_call(&call, outcome, cx))?;
                }
            }
            Stop::Refused => {
                return Err(Halt::Problem(Problem::new(
                    "The model refused to answer",
                    "Change the message, or choose another model.",
                )));
            }
        }
    }
}

/// Receives one answer of the model.
async fn answer(this: &WeakEntity<Conversation>, cx: &mut AsyncApp) -> Result<Reply, Halt> {
    let events = update(this, cx, |this, cx| {
        let events = this.request(cx)?;
        this.chat.entries.push(Entry::Assistant(Answer::default()));
        cx.notify();
        Ok(events)
    })??;
    let closed = || {
        let reason = "The connection was closed too early.".to_owned();
        Halt::Problem(ProviderError::Unexpected(reason).into())
    };
    loop {
        let mut event = events.recv().await.map_err(|_| closed())?;
        let mut text = String::new();
        // Everything that has arrived already is drawn at once.
        while let Event::Text(piece) = &event {
            text.push_str(piece);
            match events.try_recv() {
                Ok(next) => event = next,
                Err(_) => break,
            }
        }
        update(this, cx, |this, cx| this.append(&text, cx))?;
        match event {
            Event::Text(_) => {}
            Event::Finished(reply) => return Ok(reply),
            Event::Failed(error) => return Err(Halt::Problem(error.into())),
        }
    }
}

/// Carries out one call, if the mode or the person allows it.
async fn act(this: &WeakEntity<Conversation>, id: &str, cx: &mut AsyncApp) -> Result<(), Halt> {
    let (call, project, services) = update(this, cx, |this, cx| {
        let services = this.services(cx);
        (
            this.chat.call_mut(id).cloned(),
            this.chat.project.clone(),
            services,
        )
    })?;
    let Some(call) = call else { return Ok(()) };
    let background = cx.background_executor().clone();
    let action = background.spawn(async move { Action::parse(&call, project.as_deref()) });
    let outcome = match action.await {
        Err(reason) => Outcome::failed(reason),
        Ok(action) => {
            let allowed = match update(this, cx, |this, cx| this.ask(id, &action, cx))? {
                Some(decision) => decision.recv().await.unwrap_or(false),
                None => true,
            };
            match allowed {
                true => background.spawn(action.run(services)).await,
                false => Outcome::declined(),
            }
        }
    };
    update(this, cx, |this, cx| this.finish_call(id, outcome, cx))
}

fn update<R>(
    this: &WeakEntity<Conversation>,
    cx: &mut AsyncApp,
    change: impl FnOnce(&mut Conversation, &mut Context<Conversation>) -> R,
) -> Result<R, Halt> {
    this.update(cx, change).map_err(|_| Halt::Gone)
}
