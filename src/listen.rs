//! The civilization, as this tool asks of it: a listen opened, what is heard
//! on it, an answer put, and its agent told.
//!
//! A listen is the civilization's list of the requests made of this tool,
//! kept open: it lists every request that waits when it opens, then
//! each made after, and each that waits no longer. An answer is put
//! by the request's id, and the civilization takes it from any connection.
//!
//! The rules:
//!
//! 1. **A listen is open once the civilization has answered on it.** Its
//!    first word is a request that waits, or that the list is whole, and
//!    the listen is authorized; or it is why it is not. That word is
//!    waited for, however long the authorizer takes: see [`begun`].
//! 2. **What is heard is told in order**: a request, with what names
//!    it to the civilization; that one is withdrawn, since another answered
//!    it or its asker stopped waiting; and, last, that the listen
//!    ended, and why.
//! 3. **Letting go of what is heard closes the listen.** The civilization
//!    then lists this tool nothing, and what waits for it waits on.
//! 4. **An answer is put by the request's id**, and the civilization says
//!    whether it took it: it does not where the request is no longer
//!    waiting.
//! 5. **An agent is told something by a message**, as a chat message
//!    from anyone is: one that is not running is started by it.
//! 6. **Each request says why it is made**, for the authorizer that
//!    decides it: [`LISTENING`], [`ANSWERING`] and [`TELLING`].

use std::fmt::Display;

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::civilization::creator::Creator;
use diverge_sdk::civilization::endpoints::agents::message;
use diverge_sdk::civilization::client::Cancel;
use diverge_sdk::civilization::endpoints::requests::RequestId;
use diverge_sdk::civilization::endpoints::requests::{list, respond};
use diverge_sdk::civilization::key;
use diverge_sdk::civilization::reference;
use futures_util::{Stream, StreamExt as _};
use diverge_sdk::wire::client::handle::Handle;
use rmcp::model::ContentBlock;
use tokio::sync::mpsc;

use crate::civilization::Civilization;

/// Why the tool lists its requests: rule 6.
const LISTENING: &str = "Listening for the requests made of this Responses, as its agent asked";

/// Why the tool answers a request: rule 6.
const ANSWERING: &str = "Giving its agent's answer to a request made of this Responses";

/// Why the tool messages its agent that a request came: rule 6.
pub const TELLING: &str = "Telling the agent that a request has come to its Responses";

/// Why the tool messages its agent that it stopped listening: rule 6.
pub const STOPPED: &str = "Telling the agent that its Responses was refused its requests, and stopped listening";

/// Why a listen is not open, or is open no longer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The authorizer refused it: it is not asked for again until the
    /// agent says to.
    Refused(String),
    /// It failed, or the authorizer gave no answer: another may open.
    Failed(String),
}

impl End {
    /// Why, in words.
    pub fn why(self) -> String {
        match self {
            End::Refused(why) | End::Failed(why) => why,
        }
    }
}

/// A request that was made of this tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    /// What names it to the civilization.
    pub id: String,
    /// The question: its content, in order, as it was written.
    pub request: Vec<ContentBlock>,
    /// Whether it takes an answer. One that takes none is heard and
    /// read, and answered by nobody.
    pub respondable: bool,
    /// Who asks.
    pub from: Creator,
}

/// What is heard on a listen: rule 2.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// A request is made of this tool, or is sent it again.
    Request(Asked),
    /// The request of this id waits no longer.
    Withdrawn(String),
    /// The listen ended, and why: the last thing heard.
    Ended(End),
}

/// Whether the civilization took an answer: rule 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// It did: the request is answered.
    Delivered,
    /// It did not: the request was answered by another, or withdrawn.
    NotDelivered,
}

/// Where an answer is put: the connection the listen is on, and the
/// listen, to close it by.
#[derive(Clone)]
pub struct Answers {
    /// The connection to the civilization the listen was opened on.
    handle: Option<Handle>,
    /// The listen, on the civilization.
    listen: Option<Cancel>,
    /// A fake, in a test.
    #[cfg(test)]
    fake: Option<std::sync::Arc<fake::Fake>>,
}

impl Answers {
    /// Answer the request `id` with `text`: rule 4.
    pub async fn respond(&self, id: &str, text: String) -> Result<Taken, String> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return Ok(fake.respond(id, text).await);
        }
        let Some(handle) = &self.handle else {
            return Err("the listen is not open".to_string());
        };
        use respond::server::response::Frame;
        let request = respond::client::request::Frame { id: RequestId(id.to_string()), response: vec![ContentBlock::text(text)], justification: Some(ANSWERING.to_string()), relay: None };
        match respond::client::execute::execute(handle, &request).await {
            Ok(Frame::Responded) => Ok(Taken::Delivered),
            Ok(Frame::NotFound | Frame::NotRespondable) => Ok(Taken::NotDelivered),
            Ok(Frame::Unauthorized) => Err("this tool is not authorized to answer that request".to_string()),
            Ok(Frame::UnauthorizedWithMessage(why)) => Err(format!("this tool is not authorized to answer that request: {why}")),
            Ok(Frame::UnauthorizedWithError(error)) => Err(format!("whether this tool may answer that request could not be asked of its authorizer: {}", error.0)),
            Ok(Frame::Error(error)) => Err(format!("the civilization failed to take the response: {}", error.0)),
            Err(error) => Err(format!("the civilization did not say whether it took the response: {error}")),
        }
    }
}

impl Answers {
    /// Close the listen, and have the civilization know it is closed before
    /// this returns: a listen opened next is then not a second one.
    /// Rule 3 closes it too, in its own time.
    pub async fn close(&self) {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.close().await;
        }
        if let Some(listen) = &self.listen {
            let _ = listen.cancel().await;
        }
    }
}

/// A listen that is open: what is heard on it, and where an answer is
/// put. Rule 3: let go of `heard`, and it is closed.
pub struct Open {
    /// What is heard, in order.
    pub heard: mpsc::UnboundedReceiver<Heard>,
    /// Where an answer is put.
    pub answers: Answers,
}

/// What a listen is asked of: the civilization, or in a test, a fake.
#[derive(Default)]
pub struct Listen {
    /// The civilization, over the connection kept.
    civilization: Civilization,
    /// A fake, which a test plays the civilization's part through: asked in
    /// the civilization's place, where there is one.
    #[cfg(test)]
    fake: Option<std::sync::Arc<fake::Fake>>,
}

/// What one frame of a listen says, as [`Heard`]; nothing for one that
/// says nothing to hear: the word that the list is whole.
fn heard(frame: list::server::response::Frame) -> Option<Heard> {
    use list::server::response::Frame;
    Some(match frame {
        Frame::Added(asked) | Frame::Changed(asked) => Heard::Request(Asked { id: asked.id.0, request: asked.request, respondable: asked.respondable, from: asked.from }),
        Frame::Removed(gone) => Heard::Withdrawn(gone.id.0),
        Frame::Listed => return None,
        Frame::Unauthorized => Heard::Ended(End::Refused("this tool is not authorized to list its requests".to_string())),
        Frame::UnauthorizedWithMessage(why) => Heard::Ended(End::Refused(format!("this tool is not authorized to list its requests: {why}"))),
        Frame::UnauthorizedWithError(error) => Heard::Ended(End::Failed(format!("whether this tool may list its requests could not be asked of its authorizer: {}", error.0))),
        Frame::Error(error) => Heard::Ended(End::Failed(format!("the civilization failed: {}", error.0))),
    })
}

/// Wait for the civilization's first word on a listen: rule 1. The
/// request it is, or nothing where it is that the list is whole; or why
/// the listen is not open.
async fn begun<E: Display>(stream: &mut (impl Stream<Item = Result<list::server::response::Frame, E>> + Unpin)) -> Result<Option<Heard>, End> {
    match stream.next().await {
        Some(Ok(frame)) => match heard(frame) {
            Some(Heard::Ended(end)) => Err(end),
            first => Ok(first),
        },
        Some(Err(error)) => Err(End::Failed(format!("the civilization did not open the listen: {error}"))),
        None => Err(End::Failed("the civilization ended the listen as it was opened".to_string())),
    }
}

impl Listen {
    /// Open a listen: rules 1 to 3.
    pub async fn open(&self, client: &Client) -> Result<Open, End> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.open().await;
        }
        let request = list::client::request::Frame { justification: Some(LISTENING.to_string()), count: None, relay: None };
        let (mut stream, listen, handle) = self
            .civilization
            .open(client, "the listen", |handle| {
                let request = request.clone();
                async move { list::client::execute::execute(&handle, &request).await.map(|(stream, listen)| (stream, listen, handle)) }
            })
            .await
            .map_err(End::Failed)?;
        let (told, kept) = mpsc::unbounded_channel();
        // Rule 1.
        if let Some(first) = begun(&mut stream).await? {
            let _ = told.send(first);
        }
        let closing = listen.clone();
        tokio::spawn(async move {
            loop {
                let said = tokio::select! {
                    // Rule 3: nobody hears any more, and the listen is closed.
                    () = told.closed() => {
                        let _ = closing.cancel().await;
                        return;
                    }
                    frame = stream.next() => match frame {
                        Some(Ok(frame)) => match heard(frame) {
                            Some(said) => said,
                            None => continue,
                        },
                        Some(Err(error)) => Heard::Ended(End::Failed(format!("the connection to the civilization was lost: {error}"))),
                        None => Heard::Ended(End::Failed("the civilization let the listen go".to_string())),
                    },
                };
                // Rule 2.
                let ended = matches!(said, Heard::Ended(_));
                if told.send(said).is_err() || ended {
                    let _ = closing.cancel().await;
                    return;
                }
            }
        });
        Ok(Open {
            heard: kept,
            answers: Answers {
                handle: Some(handle),
                listen: Some(listen),
                #[cfg(test)]
                fake: None,
            },
        })
    }

    /// Tell `agent` the `text`, as a message to it, made for the reason
    /// `justification`: rules 5 and 6.
    pub async fn tell(&self, client: &Client, agent: &key::Agent, text: String, justification: &str) -> Result<(), String> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.tell(agent, text).await;
        }
        let request = message::client::request::Frame {
            agent: reference::Agent::TemplateIndex { template: agent.template.clone(), index: agent.index },
            message: message::client::request::Message::Chat { content: vec![ContentBlock::text(text)] },
            watch: None,
            justification: Some(justification.to_string()),
            relay: None,
        };
        let answered = self
            .civilization
            .open(client, "the message", |handle| {
                let request = request.clone();
                async move { message::client::execute::execute(&handle, &request).await }
            })
            .await?;
        match answered {
            message::server::response::Frame::Delivered => Ok(()),
            other => Err(format!("the civilization did not deliver the message: {}", serde_json::to_string(&other).unwrap_or_default())),
        }
    }
}

/// The civilization's part, played by a test.
#[cfg(test)]
pub mod fake {
    use std::sync::Arc;

    use tokio::sync::Mutex;

    use super::*;

    /// A civilization that opens every listen it is not told to refuse, sends
    /// on it what waits and what the test has asked since, and takes an
    /// answer to what still waits.
    #[derive(Default)]
    pub struct Fake {
        /// The listen that is open, where one is: where what is heard
        /// goes. `closed()` says it was let go.
        pub listening: Mutex<Option<mpsc::UnboundedSender<Heard>>>,
        /// The requests that wait: sent again on every listen opened.
        pub waiting: Mutex<Vec<Asked>>,
        /// What the next listen is refused with, where it is to be.
        pub refusal: Mutex<Option<End>>,
        /// How many listens were opened.
        pub opened: Mutex<usize>,
        /// Every answer the civilization took, and of which request.
        pub answered: Mutex<Vec<(String, String)>>,
        /// Every agent told something, and what, in order.
        pub told: Mutex<Vec<(key::Agent, String)>>,
        /// Whether telling an agent fails.
        pub mute: Mutex<bool>,
    }

    impl Listen {
        /// What listens on `fake`, and on no civilization.
        pub fn of(fake: Arc<Fake>) -> Listen {
            Listen { fake: Some(fake), ..Listen::default() }
        }
    }

    impl Fake {
        /// Open a listen, or refuse it. The civilization lists to as many as
        /// ask: the fake hears on the last opened.
        pub async fn open(self: &Arc<Self>) -> Result<Open, End> {
            if let Some(why) = self.refusal.lock().await.take() {
                return Err(why);
            }
            let mut listening = self.listening.lock().await;
            let (told, heard) = mpsc::unbounded_channel();
            for asked in self.waiting.lock().await.iter() {
                let _ = told.send(Heard::Request(asked.clone()));
            }
            *listening = Some(told);
            *self.opened.lock().await += 1;
            Ok(Open { heard, answers: Answers { handle: None, listen: None, fake: Some(self.clone()) } })
        }

        /// The listen is closed, by the tool's doing.
        pub async fn close(&self) {
            self.listening.lock().await.take();
        }

        /// Whether a listen is open now.
        pub async fn open_now(&self) -> bool {
            self.listening.lock().await.as_ref().is_some_and(|open| !open.is_closed())
        }

        /// A request is made of the tool: it waits, and is heard where
        /// a listen is open.
        pub async fn ask(&self, id: &str, text: &str, from: Creator) {
            let asked = Asked { id: id.to_string(), request: vec![ContentBlock::text(text)], respondable: true, from };
            self.waiting.lock().await.push(asked.clone());
            if let Some(open) = self.listening.lock().await.as_ref() {
                let _ = open.send(Heard::Request(asked));
            }
        }

        /// The request `id` waits no longer, and that is heard.
        pub async fn withdraw(&self, id: &str) {
            self.waiting.lock().await.retain(|asked| asked.id != id);
            if let Some(open) = self.listening.lock().await.as_ref() {
                let _ = open.send(Heard::Withdrawn(id.to_string()));
            }
        }

        /// The listen ends by the civilization's doing.
        pub async fn end(&self, why: &str) {
            if let Some(open) = self.listening.lock().await.take() {
                let _ = open.send(Heard::Ended(End::Failed(why.to_string())));
            }
        }

        /// Take an answer to a request that waits, and to no other.
        pub async fn respond(&self, id: &str, text: String) -> Taken {
            let mut waiting = self.waiting.lock().await;
            match waiting.iter().position(|asked| asked.id == id) {
                Some(at) => {
                    waiting.remove(at);
                    self.answered.lock().await.push((id.to_string(), text));
                    Taken::Delivered
                }
                None => Taken::NotDelivered,
            }
        }

        /// Tell an agent, or fail to.
        pub async fn tell(&self, agent: &key::Agent, text: String) -> Result<(), String> {
            if *self.mute.lock().await {
                return Err("the civilization did not deliver the message".to_string());
            }
            self.told.lock().await.push((agent.clone(), text));
            Ok(())
        }

        /// Every message told, in order.
        pub async fn messages(&self) -> Vec<String> {
            self.told.lock().await.iter().map(|(_, text)| text.clone()).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_listen_is_open_once_the_civilization_answers_however_long_that_takes() {
        use list::server::response::Frame;
        use std::time::Duration;
        // An authorizer that takes an hour, and then says `word`.
        let after = |word: Option<Result<Frame, String>>| {
            Box::pin(futures_util::stream::once(async move {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                word
            }).filter_map(|word| async move { word }))
        };
        let mut undecided = after(Some(Ok(Frame::Listed)));
        // Silence is no answer, and is not taken for one.
        assert!(tokio::time::timeout(Duration::from_secs(3599), begun(&mut undecided)).await.is_err());
        assert_eq!(begun(&mut undecided).await, Ok(None));
        // A refusal is as good an hour later, and is no listen.
        for (word, why) in [
            (Some(Ok(Frame::Unauthorized)), "not authorized"),
            (Some(Ok(Frame::UnauthorizedWithMessage("not on Sundays".to_string()))), "not on Sundays"),
            (Some(Err("lost".to_string())), "did not open the listen: lost"),
            (None, "ended the listen"),
        ] {
            assert!(begun(&mut after(word)).await.expect_err("not open").why().contains(why), "{why}");
        }
        // A request that waits is the first word where one does, and is heard.
        let request = json!({ "id": "7c0e", "request": [], "respondable": true, "from": { "type": "client", "identity": { "issuer": "https://identity.diverge.network", "subject": "ronald.alice" } }, "created": "2026-12-21T00:00:00Z" });
        assert!(matches!(begun(&mut after(Some(Ok(Frame::Added(serde_json::from_value(request).expect("a request")))))).await, Ok(Some(Heard::Request(_)))));
    }

    #[test]
    fn what_the_civilization_says_on_a_listen_is_what_is_heard() {
        use list::server::response::Frame;
        let from = json!({ "type": "client", "identity": { "issuer": "https://identity.diverge.network", "subject": "ronald.alice" } });
        let request = json!({ "id": "7c0e", "request": [{ "type": "text", "text": "Deploy?" }], "respondable": false, "from": from, "created": "2026-12-21T00:00:00Z" });
        let asked = Frame::Added(serde_json::from_value(request.clone()).expect("a request"));
        let Some(Heard::Request(heard_as)) = heard(asked) else { panic!("a request is heard as one") };
        assert_eq!((heard_as.id.as_str(), heard_as.request.len(), heard_as.respondable), ("7c0e", 1, false));
        assert_eq!(serde_json::to_value(&heard_as.from).expect("JSON"), from);
        let withdrawn = Frame::Removed(serde_json::from_value(request).expect("a request"));
        assert_eq!(heard(withdrawn), Some(Heard::Withdrawn("7c0e".to_string())));
        // The list being whole is nothing to hear.
        assert_eq!(heard(Frame::Listed), None);
        // A refusal is the listen's end, in words that say whose it is.
        assert!(matches!(heard(Frame::Unauthorized), Some(Heard::Ended(End::Refused(why))) if why.contains("not authorized")));
        assert!(matches!(heard(Frame::UnauthorizedWithMessage("not on Sundays".to_string())), Some(Heard::Ended(End::Refused(why))) if why.contains("not on Sundays")));
    }
}
