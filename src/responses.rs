//! The requests that wait for this tool's agent, the senders it
//! listens to, and what is announced.
//!
//! The rules:
//!
//! 1. **The tool listens only while its agent has it listen.**
//!    [`start`] opens the civilization's listen, and [`stop`] closes it.
//!    Starting while it listens is an error: the senders are the
//!    listen's own, and are changed by stopping and starting again.
//! 2. **A request that waits is in memory, and at the civilization.** One is
//!    listed from when it is heard until it is answered here, or is
//!    withdrawn. Stopping forgets them all, and the civilization keeps each
//!    for as long as its asker waits: a listen opened again is sent
//!    every one that still does.
//! 3. **A request is known by its index**, which the database draws,
//!    and no index names two requests: see [`store`](crate::store). A
//!    request the civilization sends again has the index it had.
//! 4. **A request is announced to the agent once**, by a message,
//!    [`notice`], which says who asks and nothing more. One that the
//!    civilization sends again is not announced again.
//! 5. **The senders say whose requests are heard**: everyone's, only
//!    the ones allowed, or everyone's but the ones excluded. A request
//!    of any other sender is not taken in: it is not listed, not
//!    announced, and not answered here. It waits at the civilization, and is
//!    sent again on a listen whose senders take it.
//! 6. **An answer is put by the request's id, while the tool
//!    listens.** The civilization takes it, or does not: it does not where another answered
//!    first, or the asker stopped waiting. Either way the request
//!    waits here no longer.
//! 7. **Listening is kept.** That the tool listens, and with which
//!    senders, is kept in the database, and a container that starts
//!    again listens again: [`resume`].
//! 8. **A listen that ends by the civilization's doing is opened again**,
//!    every [`AGAIN`], for as long as the tool is to listen, and so is
//!    one that a container starting again fails to open. Why it
//!    last ended is said in the list.
//! 9. **A listen that is refused is not asked for again.** Where the
//!    authorizer refuses one the tool opens by itself, under rule 7 or
//!    8, the tool stops listening, and that is kept. Its agent is told
//!    once, by [`refused`], and the list says why until it listens
//!    again. An authorizer that gave no answer has not refused.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::{DateTime, Utc};
use diverge_sdk::civilization::creator::Creator;
use diverge_sdk::civilization::key;
use rmcp::model::ContentBlock;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::listen::{Answers, Asked, End, Heard, Open, STOPPED, TELLING, Taken};
use crate::state::Shared;

/// How long after a listen ended it is opened again: rule 8.
pub const AGAIN: Duration = Duration::from_secs(5);

/// How many requests the tool remembers the index of, and whether it
/// announced them, after they stopped waiting here: rules 3 and 4.
const KNOWN: usize = 4096;

/// Whose requests are heard: rule 5.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Senders {
    /// Everyone's.
    #[default]
    Any,
    /// Only these senders'.
    Allow(Vec<Creator>),
    /// Everyone's but these senders'.
    Exclude(Vec<Creator>),
}

/// Whether two senders are one: the same account, the same agent,
/// whatever it is named now, or the same tool.
pub fn same(one: &Creator, other: &Creator) -> bool {
    match (one, other) {
        (Creator::Client(one), Creator::Client(other)) => one.identity == other.identity,
        (Creator::Agent(one), Creator::Agent(other)) => one.template == other.template && one.index == other.index,
        (Creator::Tool(one), Creator::Tool(other)) => one.template == other.template && one.owner == other.owner,
        _ => false,
    }
}

impl Senders {
    /// Whether a request of `from`'s is taken in: rule 5.
    pub fn takes(&self, from: &Creator) -> bool {
        match self {
            Senders::Any => true,
            Senders::Allow(allowed) => allowed.iter().any(|sender| same(sender, from)),
            Senders::Exclude(excluded) => !excluded.iter().any(|sender| same(sender, from)),
        }
    }
}

/// An agent, as a message names it: by its name, or where it has none
/// by its number and its template.
fn agent(name: Option<&str>, template: &str, index: u64) -> String {
    match name {
        Some(name) => name.to_string(),
        None => format!("agent {index} of {template}"),
    }
}

/// A sender, as a message names it.
pub fn named(from: &Creator) -> String {
    match from {
        Creator::Client(client) => client.identity.subject.clone(),
        Creator::Agent(sender) => agent(sender.name.as_deref(), &sender.template, sender.index),
        Creator::Tool(tool) => match &tool.owner {
            key::Owner::Agent(owner) => format!("tool {} of {}", tool.template, agent(owner.name.as_deref(), &owner.template, owner.index)),
            key::Owner::Template => format!("tool {}", tool.template),
        },
    }
}

/// What the agent is sent when a request of `from`'s comes: rule 4.
pub fn notice(from: &Creator) -> String {
    format!("<Responses>\nNew request from {}.\n</Responses>", named(from))
}

/// What the agent is sent when its tool stops listening because it was
/// refused, with `why`: rule 9.
pub fn refused(why: &str) -> String {
    format!("<Responses>\nStopped listening: {why}\n</Responses>")
}

/// One request that waits: rule 2.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    /// Its index.
    pub index: u64,
    /// What names it to the civilization.
    id: String,
    /// The question: its content, in order, as it was written.
    pub request: Vec<ContentBlock>,
    /// Whether it takes an answer: one that takes none is listed and
    /// read, and `create_response` refuses it.
    pub respondable: bool,
    /// Who asks.
    pub from: Creator,
    /// When it was first heard.
    pub came: DateTime<Utc>,
}

/// What is remembered of a request, by what names it to the civilization,
/// after it stopped waiting here: rules 3 and 4.
#[derive(Debug, Clone, Copy)]
struct Known {
    index: u64,
    came: DateTime<Utc>,
    announced: bool,
}

/// A listen that is open, and the task that hears it.
struct Listening {
    senders: Senders,
    /// Where an answer is put. None while the listen is being opened
    /// again: rule 8.
    answers: Option<Answers>,
    hearing: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    /// The listen, while the tool listens: rule 1.
    listening: Option<Listening>,
    /// What starts a listen holds, while it is in `listening` not yet.
    starting: Weak<()>,
    /// Counts every start and stop, so that what a listen of before
    /// hears is told apart, and dropped.
    turn: u64,
    /// Why the listen last ended by the civilization's doing: rule 8.
    ended: Option<String>,
    /// The requests that wait, by index: rule 2.
    waiting: BTreeMap<u64, Waiting>,
    /// What is remembered, by id, and in the order it was first heard.
    known: HashMap<String, Known>,
    order: VecDeque<String>,
}

/// The requests in memory, and the listen.
#[derive(Default)]
pub struct Responses {
    inner: Mutex<Inner>,
}

/// What `list_requests` answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    /// The senders, while the tool listens.
    pub listening: Option<Senders>,
    /// Why the listen last ended by the civilization's doing, where it did
    /// and is not open again.
    pub ended: Option<String>,
    /// The requests that wait, by index.
    pub requests: Vec<Waiting>,
}

/// That no request has `index`.
fn none(index: u64) -> String {
    format!("no request has index {index}: none came with it, it was answered already, or it was withdrawn, as one is when another answers it first or its asker stops waiting. `list_requests` lists the ones that wait")
}

/// Take in a request heard on the listen of `turn`: rules 2 to 5.
async fn hear(state: &Shared, turn: u64, asked: Asked) {
    // Rule 5: a sender the listen does not take is as though it had
    // not asked. Its request is given no index.
    let taken = {
        let inner = state.responses.inner.lock().await;
        inner.listening.as_ref().filter(|_| inner.turn == turn).is_some_and(|listening| listening.senders.takes(&asked.from))
    };
    if !taken {
        return;
    }
    // Rule 3: one sent again has the index it had.
    let known = state.responses.inner.lock().await.known.get(&asked.id).copied();
    let known = match known {
        Some(known) => known,
        None => {
            // A request that can be given no index is not taken in: it
            // waits at the civilization, and is sent again on the next listen.
            let Ok(index) = state.store.next(&state.client).await else { return };
            Known { index, came: Utc::now(), announced: false }
        }
    };
    let announce = {
        let mut inner = state.responses.inner.lock().await;
        // The tool stopped listening, or started again, meanwhile.
        if inner.listening.is_none() || inner.turn != turn {
            return;
        }
        if !inner.known.contains_key(&asked.id) {
            inner.order.push_back(asked.id.clone());
            if inner.order.len() > KNOWN
                && let Some(oldest) = inner.order.pop_front()
            {
                inner.known.remove(&oldest);
            }
        }
        // Rule 4. Marked before the agent is told, so that one heard
        // twice at once is announced once.
        let announce = !known.announced;
        inner.known.insert(asked.id.clone(), Known { announced: true, ..known });
        inner.waiting.insert(known.index, Waiting { index: known.index, id: asked.id.clone(), request: asked.request, respondable: asked.respondable, from: asked.from.clone(), came: known.came });
        announce
    };
    if announce {
        // Apart, so that `stop_listen`, which ends this, does not end it.
        let _ = tokio::spawn(announced(state.clone(), turn, asked.id, notice(&asked.from))).await;
    }
}

/// Tell the agent of the request `id`, heard on the listen of `turn`:
/// rule 4. One it could not be told of is announced the next time it is
/// heard, or now, where a later listen heard it meanwhile.
async fn announced(state: Shared, mut turn: u64, id: String, notice: String) {
    loop {
        let told = match state.own.get() {
            Some(own) => state.listen.tell(&state.client, own, notice.clone(), TELLING).await,
            None => Err("the tool is not registered yet".to_string()),
        };
        if told.is_ok() {
            return;
        }
        let mut inner = state.responses.inner.lock().await;
        if inner.turn == turn || !inner.waiting.values().any(|waiting| waiting.id == id) {
            if let Some(known) = inner.known.get_mut(&id) {
                known.announced = false;
            }
            return;
        }
        turn = inner.turn;
    }
}

/// Stop listening, refused with `why`: rule 9. `turn` is of the listen
/// that was open, and nothing is done where the agent has stopped or
/// started since.
async fn halt(state: &Shared, turn: u64, why: String) {
    // Kept first, as `stop` does. Where it cannot be, the next container
    // asks once more, and is refused again.
    let _ = state.store.keep(&state.client, None).await;
    {
        let mut inner = state.responses.inner.lock().await;
        if inner.turn != turn {
            return;
        }
        inner.turn += 1;
        inner.waiting.clear();
        inner.listening = None;
        inner.ended = Some(why.clone());
    }
    if let Some(own) = state.own.get() {
        let _ = state.listen.tell(&state.client, own, refused(&why), STOPPED).await;
    }
}

/// Open the listen of `turn`, however often that fails: rules 8 and 9.
/// Nothing where it was refused, or the tool stopped or started since.
async fn opened(state: &Shared, turn: u64) -> Option<Open> {
    loop {
        let why = match state.listen.open(&state.client).await {
            Ok(open) => {
                let mut inner = state.responses.inner.lock().await;
                let listening = Some(inner.turn == turn).filter(|same| *same).and(inner.listening.as_mut())?;
                listening.answers = Some(open.answers.clone());
                inner.ended = None;
                return Some(open);
            }
            Err(End::Refused(why)) => {
                halt(state, turn, why).await;
                return None;
            }
            Err(End::Failed(why)) => why,
        };
        {
            let mut inner = state.responses.inner.lock().await;
            if inner.turn != turn {
                return None;
            }
            inner.ended = Some(why);
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Hear the listen of `turn`, `open` where it is already, until the
/// tool stops listening: rules 2, 8 and 9.
async fn hearing(state: Shared, turn: u64, mut open: Option<Open>) {
    loop {
        let mut listen = match open.take() {
            Some(open) => open,
            None => match opened(&state, turn).await {
                Some(open) => open,
                None => return,
            },
        };
        let end = loop {
            match listen.heard.recv().await {
                Some(Heard::Request(asked)) => hear(&state, turn, asked).await,
                Some(Heard::Withdrawn(id)) => {
                    let mut inner = state.responses.inner.lock().await;
                    if inner.turn == turn {
                        inner.waiting.retain(|_, waiting| waiting.id != id);
                    }
                }
                Some(Heard::Ended(end)) => break end,
                None => break End::Failed("the listen was let go".to_string()),
            }
        };
        // Rule 9.
        let why = match end {
            End::Refused(why) => return halt(&state, turn, why).await,
            End::Failed(why) => why,
        };
        // Rule 8: what waited was heard on a listen that is gone, and
        // an answer has nowhere to be put until one is open again.
        {
            let mut inner = state.responses.inner.lock().await;
            if inner.turn != turn {
                return;
            }
            inner.waiting.clear();
            inner.ended = Some(why);
            if let Some(listening) = inner.listening.as_mut() {
                listening.answers = None;
            }
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// `start_listen`: rules 1 and 7.
pub async fn start(state: &Shared, senders: Senders) -> Result<(), String> {
    // Held until this returns: nothing else starts a listen meanwhile.
    let _starting = {
        let mut inner = state.responses.inner.lock().await;
        if inner.starting.strong_count() > 0 {
            return Err("the tool is starting to listen already, and waits for the civilization to allow it".to_string());
        }
        if inner.listening.is_some() {
            return Err("the tool is listening already: `stop_listen` first, and then `start_listen` with the senders wanted".to_string());
        }
        let starting = Arc::new(());
        inner.starting = Arc::downgrade(&starting);
        starting
    };
    // Kept first: a tool that listens and is not kept as listening
    // would not listen again after it next started.
    state.store.keep(&state.client, Some(&senders)).await?;
    let open = match state.listen.open(&state.client).await {
        Ok(open) => open,
        Err(end) => {
            let _ = state.store.keep(&state.client, None).await;
            return Err(format!("the tool is not listening: {}", end.why()));
        }
    };
    let mut inner = state.responses.inner.lock().await;
    inner.turn += 1;
    inner.ended = None;
    inner.waiting.clear();
    let answers = Some(open.answers.clone());
    let hearing = tokio::spawn(hearing(state.clone(), inner.turn, Some(open)));
    inner.listening = Some(Listening { senders, answers, hearing });
    Ok(())
}

/// Listen again, where the tool was listening when its container last
/// stopped: rule 7. Nothing where it was not, or is listening already.
/// The listen is opened after this returns, and as one that was lost
/// is: until it opens, is refused, or the agent stops it.
pub async fn resume(state: &Shared) -> Result<bool, String> {
    let Some(senders) = state.store.kept(&state.client).await? else {
        return Ok(false);
    };
    let mut inner = state.responses.inner.lock().await;
    if inner.listening.is_some() || inner.starting.strong_count() > 0 {
        return Ok(false);
    }
    inner.turn += 1;
    inner.ended = Some("the tool started again, and is opening its listen".to_string());
    let hearing = tokio::spawn(hearing(state.clone(), inner.turn, None));
    inner.listening = Some(Listening { senders, answers: None, hearing });
    Ok(true)
}

/// `stop_listen`: rules 1 and 2.
pub async fn stop(state: &Shared) -> Result<(), String> {
    if state.responses.inner.lock().await.listening.is_none() {
        return Err("the tool is not listening: there is nothing to stop".to_string());
    }
    // Kept first, as `start` does: a tool that is stopped and is kept
    // as listening would listen again after it next started.
    state.store.keep(&state.client, None).await?;
    let listening = {
        let mut inner = state.responses.inner.lock().await;
        inner.turn += 1;
        inner.ended = None;
        inner.waiting.clear();
        inner.listening.take()
    };
    // The listen is closed before this returns, so that nothing it
    // hears reaches the one started after.
    if let Some(listening) = listening {
        listening.hearing.abort();
        let _ = listening.hearing.await;
        if let Some(answers) = listening.answers {
            answers.close().await;
        }
    }
    Ok(())
}

/// `list_requests`.
pub async fn list(state: &Shared) -> Listed {
    let inner = state.responses.inner.lock().await;
    Listed { listening: inner.listening.as_ref().map(|listening| listening.senders.clone()), ended: inner.ended.clone(), requests: inner.waiting.values().cloned().collect() }
}

/// `read_request`: the request `index`, where it waits.
pub async fn read(state: &Shared, index: u64) -> Result<Waiting, String> {
    state.responses.inner.lock().await.waiting.get(&index).cloned().ok_or_else(|| none(index))
}

/// `create_response`: rule 6.
pub async fn respond(state: &Shared, index: u64, text: String) -> Result<(), String> {
    let (id, answers) = {
        let inner = state.responses.inner.lock().await;
        let Some(listening) = inner.listening.as_ref() else {
            return Err("the tool is not listening, and answers only the requests it hears: `start_listen`, and the requests that still wait are listed again".to_string());
        };
        let Some(waiting) = inner.waiting.get(&index) else { return Err(none(index)) };
        if !waiting.respondable {
            return Err(format!("request {index} takes no answer: it can be read, and it stands until whoever asked takes it back. Nobody's answer to it is taken"));
        }
        let Some(answers) = listening.answers.clone() else {
            return Err("the listen ended, and is being opened again: the requests that still wait are sent again then, and are answered then".to_string());
        };
        (waiting.id.clone(), answers)
    };
    let taken = answers.respond(&id, text).await?;
    // Rule 6: taken or not, it waits here no longer.
    state.responses.inner.lock().await.waiting.retain(|_, waiting| waiting.id != id);
    match taken {
        Taken::Delivered => Ok(()),
        Taken::NotDelivered => Err(format!("request {index} was not answered by this: another answered it first, or its asker stopped waiting. It waits no longer")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::listen::fake::Fake;
    use crate::state::faked;

    fn account(subject: &str) -> Creator {
        serde_json::from_value(json!({ "type": "client", "identity": { "issuer": "https://identity.diverge.network", "subject": subject } })).expect("an account")
    }

    fn helper() -> Creator {
        serde_json::from_value(json!({ "type": "agent", "template": "9f2c", "index": 3, "name": "helper" })).expect("an agent")
    }

    /// Let what was sent be heard: the task that hears runs between.
    async fn heard(state: &Shared, waiting: usize) {
        for _ in 0..200 {
            if list(state).await.requests.len() == waiting {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("{} requests wait, and {waiting} were to", list(state).await.requests.len());
    }

    /// Let every message that is to be sent be sent.
    async fn told(fake: &Arc<Fake>, messages: usize) {
        for _ in 0..200 {
            if fake.messages().await.len() == messages {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("{:?} was told, and {messages} messages were to be", fake.messages().await);
    }

    #[test]
    fn a_sender_is_one_account_one_agent_or_one_tool() {
        assert!(same(&account("ronald.alice"), &account("ronald.alice")) && !same(&account("ronald.alice"), &account("ronald.bob")));
        // An agent is the same whatever it is named now.
        let renamed: Creator = serde_json::from_value(json!({ "type": "agent", "template": "9f2c", "index": 3 })).expect("an agent");
        let another: Creator = serde_json::from_value(json!({ "type": "agent", "template": "9f2c", "index": 4, "name": "helper" })).expect("an agent");
        assert!(same(&helper(), &renamed) && !same(&helper(), &another) && !same(&helper(), &account("helper")));
        let tool = |owner: serde_json::Value| serde_json::from_value::<Creator>(json!({ "type": "tool", "template": "77aa", "owner": owner })).expect("a tool");
        let own = json!({ "agent": { "template": "9f2c", "index": 3 } });
        assert!(same(&tool(own.clone()), &tool(own.clone())) && !same(&tool(own), &tool(json!("template"))));
        // Whose requests are taken in.
        assert!(Senders::Any.takes(&helper()));
        assert!(Senders::Allow(vec![helper()]).takes(&renamed) && !Senders::Allow(vec![helper()]).takes(&account("ronald.alice")));
        assert!(!Senders::Allow(Vec::new()).takes(&helper()));
        assert!(!Senders::Exclude(vec![helper()]).takes(&renamed) && Senders::Exclude(vec![helper()]).takes(&account("ronald.alice")));
        // The senders are kept as they are written.
        assert_eq!(serde_json::to_value(Senders::Any).expect("JSON"), json!("any"));
        assert_eq!(serde_json::to_value(Senders::Exclude(vec![account("ronald.bob")])).expect("JSON")["exclude"][0]["identity"]["subject"], "ronald.bob");
    }

    #[test]
    fn the_message_says_who_asks_and_nothing_more() {
        assert_eq!(notice(&account("ronald.alice")), "<Responses>\nNew request from ronald.alice.\n</Responses>");
        assert_eq!(notice(&helper()), "<Responses>\nNew request from helper.\n</Responses>");
        let unnamed: Creator = serde_json::from_value(json!({ "type": "agent", "template": "9f2c", "index": 3 })).expect("an agent");
        assert_eq!(named(&unnamed), "agent 3 of 9f2c");
        let tool = |owner: serde_json::Value| serde_json::from_value::<Creator>(json!({ "type": "tool", "template": "77aa", "owner": owner })).expect("a tool");
        assert_eq!(named(&tool(json!("template"))), "tool 77aa");
        assert_eq!(named(&tool(json!({ "agent": { "template": "9f2c", "index": 3, "name": "helper" } }))), "tool 77aa of helper");
    }

    #[tokio::test]
    async fn a_request_heard_is_listed_announced_once_read_and_answered() {
        let (state, fake) = faked();
        // Nothing is heard, and nothing listed, until the tool listens.
        fake.ask("r1", "Deploy to production?", account("ronald.alice")).await;
        assert_eq!(list(&state).await, Listed { listening: None, ended: None, requests: Vec::new() });
        assert!(respond(&state, 0, "yes".to_string()).await.expect_err("not listening").contains("not listening"));
        start(&state, Senders::Any).await.expect("listening");
        // What waited at the civilization is sent when the listen opens.
        heard(&state, 1).await;
        told(&fake, 1).await;
        let listed = list(&state).await;
        assert_eq!((listed.listening.clone(), listed.requests[0].index, listed.requests[0].from.clone()), (Some(Senders::Any), 0, account("ronald.alice")));
        assert_eq!(fake.messages().await, ["<Responses>\nNew request from ronald.alice.\n</Responses>"]);
        // It is told to the agent the tool is of.
        assert_eq!(fake.told.lock().await[0].0.index, 2);
        // One made while it listens is heard then.
        fake.ask("r2", "And staging?", helper()).await;
        heard(&state, 2).await;
        told(&fake, 2).await;
        let second = read(&state, 1).await.expect("the second");
        assert_eq!((second.index, second.from.clone(), serde_json::to_value(&second.request).expect("JSON")), (1, helper(), json!([{ "type": "text", "text": "And staging?" }])));
        // An answer is put, and the request waits no longer.
        respond(&state, 0, "yes".to_string()).await.expect("answered");
        assert_eq!(*fake.answered.lock().await, [("r1".to_string(), "yes".to_string())]);
        assert_eq!(list(&state).await.requests.iter().map(|waiting| waiting.index).collect::<Vec<_>>(), [1]);
        assert!(read(&state, 0).await.is_err() && respond(&state, 0, "again".to_string()).await.is_err());
        assert!(respond(&state, 9, "x".to_string()).await.expect_err("no such request").contains("no request has index 9"));
    }

    #[tokio::test]
    async fn a_request_withdrawn_waits_no_longer_and_an_answer_the_civilization_does_not_take_is_said() {
        let (state, fake) = faked();
        start(&state, Senders::Any).await.expect("listening");
        fake.ask("r1", "One?", account("ronald.alice")).await;
        fake.ask("r2", "Two?", account("ronald.alice")).await;
        heard(&state, 2).await;
        // Another answered it, or its asker went: it is gone, and the agent is not told.
        fake.withdraw("r1").await;
        heard(&state, 1).await;
        assert!(read(&state, 0).await.is_err());
        told(&fake, 2).await;
        // One the civilization no longer has, that this has not heard is gone: not taken, and gone here.
        fake.waiting.lock().await.clear();
        let refused = respond(&state, 1, "two".to_string()).await.expect_err("not taken");
        assert!(refused.contains("another answered it first"), "{refused}");
        assert!(list(&state).await.requests.is_empty() && fake.answered.lock().await.is_empty());
    }

    #[tokio::test]
    async fn the_senders_say_whose_requests_are_heard_and_no_others_are_listed() {
        let (state, fake) = faked();
        start(&state, Senders::Exclude(vec![helper()])).await.expect("listening");
        fake.ask("r1", "From the helper", helper()).await;
        fake.ask("r2", "From alice", account("ronald.alice")).await;
        heard(&state, 1).await;
        told(&fake, 1).await;
        assert_eq!(fake.messages().await, ["<Responses>\nNew request from ronald.alice.\n</Responses>"]);
        // The excluded sender's is not listed, has no index, and is not answered here.
        let listed = list(&state).await;
        assert_eq!(listed.requests.iter().map(|waiting| (waiting.index, waiting.from.clone())).collect::<Vec<_>>(), [(0, account("ronald.alice"))]);
        assert!(read(&state, 1).await.is_err() && respond(&state, 1, "x".to_string()).await.is_err());
        respond(&state, 0, "noted".to_string()).await.expect("answered");
        // It still waits at the civilization, and is heard on a listen that takes its sender: only the ones allowed.
        stop(&state).await.expect("stopped");
        start(&state, Senders::Allow(vec![helper()])).await.expect("listening");
        heard(&state, 1).await;
        told(&fake, 2).await;
        assert_eq!((list(&state).await.requests[0].index, list(&state).await.requests[0].from.clone()), (1, helper()));
        fake.ask("r3", "From bob", account("ronald.bob")).await;
        fake.ask("r4", "From the helper again", helper()).await;
        heard(&state, 2).await;
        told(&fake, 3).await;
        assert_eq!(&fake.messages().await[1..], ["<Responses>\nNew request from helper.\n</Responses>", "<Responses>\nNew request from helper.\n</Responses>"]);
        // Nobody allowed: nothing is heard at all.
        stop(&state).await.expect("stopped");
        start(&state, Senders::Allow(Vec::new())).await.expect("listening");
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(list(&state).await.requests.is_empty() && fake.messages().await.len() == 3);
    }

    #[tokio::test]
    async fn stopping_forgets_what_waits_and_starting_again_announces_nothing_twice() {
        let (state, fake) = faked();
        start(&state, Senders::Any).await.expect("listening");
        // Starting while it listens is refused, and changes nothing.
        assert!(start(&state, Senders::Allow(Vec::new())).await.expect_err("listening already").contains("`stop_listen` first"));
        fake.ask("r1", "One?", account("ronald.alice")).await;
        heard(&state, 1).await;
        told(&fake, 1).await;
        stop(&state).await.expect("stopped");
        assert_eq!(list(&state).await, Listed { listening: None, ended: None, requests: Vec::new() });
        assert!(stop(&state).await.expect_err("not listening").contains("not listening"));
        // The civilization's listen is closed by the time the stop returns, and what waits there waits on.
        assert!(!fake.open_now().await);
        fake.ask("r2", "Two?", account("ronald.bob")).await;
        // To mute a sender: stop, exclude it, and start again.
        start(&state, Senders::Exclude(vec![account("ronald.bob")])).await.expect("listening");
        heard(&state, 1).await;
        // The one heard before has the index it had, and is not announced again; the excluded sender's is not there.
        assert_eq!(list(&state).await.requests.iter().map(|waiting| (waiting.index, waiting.from.clone())).collect::<Vec<_>>(), [(0, account("ronald.alice"))]);
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(fake.messages().await.len(), 1);
        assert_eq!(*fake.opened.lock().await, 2);
        // To hear it again: stop, and start without it. Its request waited, and comes now.
        stop(&state).await.expect("stopped");
        start(&state, Senders::Any).await.expect("listening");
        heard(&state, 2).await;
        told(&fake, 2).await;
        assert_eq!(list(&state).await.requests.iter().map(|waiting| (waiting.index, waiting.from.clone())).collect::<Vec<_>>(), [(0, account("ronald.alice")), (1, account("ronald.bob"))]);
        assert_eq!(fake.messages().await[1], "<Responses>\nNew request from ronald.bob.\n</Responses>");
    }

    #[tokio::test]
    async fn a_listen_the_civilization_refuses_is_the_tools_error_and_nothing_is_kept() {
        let (state, fake) = faked();
        *fake.refusal.lock().await = Some(End::Refused("this tool is not authorized to list its requests".to_string()));
        let refused = start(&state, Senders::Any).await.expect_err("refused");
        assert!(refused.contains("not listening") && refused.contains("not authorized"), "{refused}");
        assert_eq!(state.store.held().await.listening, None);
        assert_eq!(list(&state).await.listening, None);
        // And it may be started after.
        start(&state, Senders::Any).await.expect("listening");
        assert_eq!(state.store.held().await.listening, Some(Senders::Any));
        // A database that cannot keep it refuses the start, and nothing listens.
        stop(&state).await.expect("stopped");
        state.store.held().await.broken = true;
        assert!(start(&state, Senders::Any).await.is_err());
        assert!(list(&state).await.listening.is_none() && !fake.open_now().await);
    }

    #[tokio::test]
    async fn listening_that_was_kept_is_resumed_and_what_is_stopped_is_not() {
        let (state, fake) = faked();
        // Nothing kept: nothing resumed.
        assert_eq!(resume(&state).await, Ok(false));
        assert!(!fake.open_now().await);
        // As a container that starts again finds it.
        state.store.held().await.listening = Some(Senders::Exclude(vec![helper()]));
        fake.ask("r1", "Waiting since before", account("ronald.alice")).await;
        assert_eq!(resume(&state).await, Ok(true));
        heard(&state, 1).await;
        told(&fake, 1).await;
        assert_eq!(list(&state).await.listening, Some(Senders::Exclude(vec![helper()])));
        // A second resume does nothing, and a stop is kept.
        assert_eq!(resume(&state).await, Ok(false));
        stop(&state).await.expect("stopped");
        assert_eq!(state.store.held().await.listening, None);
        assert_eq!(resume(&state).await, Ok(false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_listen_that_ends_is_opened_again_and_says_why_until_it_is() {
        let (state, fake) = faked();
        start(&state, Senders::Any).await.expect("listening");
        fake.ask("r1", "One?", account("ronald.alice")).await;
        heard(&state, 1).await;
        told(&fake, 1).await;
        fake.end("the connection to the civilization was lost").await;
        heard(&state, 0).await;
        let listed = list(&state).await;
        assert_eq!((listed.listening.clone(), listed.ended.as_deref()), (Some(Senders::Any), Some("the connection to the civilization was lost")));
        // Until it is open again an answer has nowhere to be put.
        assert!(respond(&state, 0, "yes".to_string()).await.is_err());
        // It is opened again by itself, and what still waits is sent again, and not announced again.
        tokio::time::sleep(AGAIN + Duration::from_secs(1)).await;
        heard(&state, 1).await;
        assert_eq!((list(&state).await.ended, *fake.opened.lock().await, fake.messages().await.len()), (None, 2, 1));
        respond(&state, 0, "yes".to_string()).await.expect("answered");
    }

    #[tokio::test(start_paused = true)]
    async fn a_listen_refused_when_the_tool_opens_it_by_itself_is_not_asked_for_again() {
        const WHY: &str = "this tool is not authorized to list its requests";
        let refuse = async |fake: &Arc<Fake>, end: End| *fake.refusal.lock().await = Some(end);
        // Whether opened again after a loss, or resumed by a new container.
        for lost in [true, false] {
            let (state, fake) = faked();
            if lost {
                start(&state, Senders::Any).await.expect("listening");
                // An authorizer that gave no answer has not refused: it is asked again.
                fake.end("lost").await;
                refuse(&fake, End::Failed("no answer".to_string())).await;
                tokio::time::sleep(AGAIN + Duration::from_secs(1)).await;
                assert_eq!((list(&state).await.listening, list(&state).await.ended.as_deref()), (Some(Senders::Any), Some("no answer")));
                tokio::time::sleep(AGAIN).await;
                assert_eq!((list(&state).await.ended, *fake.opened.lock().await), (None, 2));
                fake.end("lost").await;
                refuse(&fake, End::Refused(WHY.to_string())).await;
            } else {
                state.store.held().await.listening = Some(Senders::Any);
                refuse(&fake, End::Refused(WHY.to_string())).await;
                assert_eq!(resume(&state).await, Ok(true));
            }
            let opened = if lost { 2 } else { 0 };
            tokio::time::sleep(AGAIN * 10).await;
            // Not asked for again, though it would now be let: stopped, kept so, said why, and told once.
            assert_eq!(*fake.opened.lock().await, opened);
            assert_eq!((list(&state).await.listening, list(&state).await.ended.as_deref(), state.store.held().await.listening.clone()), (None, Some(WHY), None));
            assert_eq!(fake.messages().await, [format!("<Responses>\nStopped listening: {WHY}\n</Responses>")]);
            assert_eq!(resume(&state).await, Ok(false));
            // The agent may ask for it again.
            start(&state, Senders::Any).await.expect("listening");
            assert_eq!((list(&state).await.listening, list(&state).await.ended), (Some(Senders::Any), None));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn listening_is_resumed_however_long_it_fails_and_can_be_stopped_meanwhile() {
        for stopped in [false, true] {
            let (state, fake) = faked();
            state.store.held().await.listening = Some(Senders::Any);
            fake.ask("r1", "Waiting since before", account("ronald.alice")).await;
            let fail = async || *fake.refusal.lock().await = Some(End::Failed("no answer".to_string()));
            fail().await;
            assert_eq!(resume(&state).await, Ok(true));
            // An hour of failing.
            for _ in 0..720 {
                tokio::time::sleep(AGAIN).await;
                fail().await;
            }
            assert_eq!((list(&state).await.listening, list(&state).await.ended.as_deref(), *fake.opened.lock().await), (Some(Senders::Any), Some("no answer"), 0));
            if stopped {
                stop(&state).await.expect("stopped");
            }
            *fake.refusal.lock().await = None;
            tokio::time::sleep(AGAIN * 3).await;
            let opened = *fake.opened.lock().await;
            if stopped {
                assert_eq!((opened, list(&state).await.listening, state.store.held().await.listening.clone()), (0, None, None));
            } else {
                heard(&state, 1).await;
                assert_eq!((opened, list(&state).await.ended), (1, None));
            }
        }
    }

    #[tokio::test]
    async fn a_request_that_could_not_be_announced_is_when_it_is_heard_again() {
        let (state, fake) = faked();
        *fake.mute.lock().await = true;
        start(&state, Senders::Any).await.expect("listening");
        fake.ask("r1", "One?", account("ronald.alice")).await;
        heard(&state, 1).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(fake.messages().await.is_empty());
        stop(&state).await.expect("stopped");
        *fake.mute.lock().await = false;
        start(&state, Senders::Any).await.expect("listening");
        heard(&state, 1).await;
        told(&fake, 1).await;
    }

    #[tokio::test]
    async fn an_announcement_that_fails_as_the_tool_stops_is_made_when_it_listens_again() {
        // Started again after it failed, and while it was still being made.
        for meanwhile in [false, true] {
            let (state, fake) = faked();
            start(&state, Senders::Any).await.expect("listening");
            // Held, the message to the agent neither arrives nor fails.
            let mut mute = fake.mute.lock().await;
            fake.ask("r1", "One?", account("ronald.alice")).await;
            heard(&state, 1).await;
            stop(&state).await.expect("stopped");
            if meanwhile {
                start(&state, Senders::Any).await.expect("listening");
                heard(&state, 1).await;
            }
            *mute = true;
            drop(mute);
            // Next in line, after the message that fails.
            *fake.mute.lock().await = false;
            if !meanwhile {
                for _ in 0..100 {
                    tokio::task::yield_now().await;
                }
                start(&state, Senders::Any).await.expect("listening");
            }
            told(&fake, 1).await;
        }
    }
}
