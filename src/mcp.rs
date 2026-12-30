//! The MCP server at `/mcp`: the tools an agent calls.
//!
//! To add a tool: a parameters type, an entry in [`NAMES`] and in
//! [`all`], and an arm in [`answer`].

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use diverge_sdk::civilization::creator::Creator;
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::NAME;
use crate::responses::{self, Senders, Waiting};
use crate::state::Shared;

/// Every tool's name, in the order they are listed.
pub const NAMES: [&str; 5] = ["start_listen", "stop_listen", "list_requests", "read_request", "create_response"];

/// A tool that takes nothing.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Nothing {}

/// What `start_listen` takes.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// Hear only these senders' requests. A sender is written as a
    /// request's `from` is. Not given with `exclude_senders`.
    #[serde(default)]
    pub allow_senders: Option<Vec<Creator>>,
    /// Hear every sender's requests but these senders'. A sender is
    /// written as a request's `from` is. Not given with
    /// `allow_senders`.
    #[serde(default)]
    pub exclude_senders: Option<Vec<Creator>>,
}

/// What `read_request` takes.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// The request's index, as `list_requests` gives it.
    pub index: u64,
}

/// What `create_response` takes.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Respond {
    /// The request's index, as `list_requests` gives it.
    pub index: u64,
    /// The answer, as text.
    #[schemars(length(min = 1))]
    pub response: String,
}

/// Every tool, as `tools/list` states them.
///
/// A description is what an agent reads to decide whether to call the
/// tool and how: say what it does, what it answers and what it keeps.
pub fn all() -> Vec<Tool> {
    vec![
        tool::<Start>(
            "start_listen",
            "Begin listening for the requests that people, agents and tools make of this tool, which is how they ask the agent that has it. A request is a question, and gets one answer: the first to answer has answered it. \
             While the tool listens, the agent is sent a message when a request comes, `New request from <sender>.` between `<Responses>` and `</Responses>`, which starts the agent if it is not running; `list_requests` then lists the request, `read_request` reads its question, and `create_response` answers it. \
             Whose requests are heard is `allow_senders`, only the senders listed, or `exclude_senders`, every sender but the ones listed; both are optional, and they are not given together. With neither, everyone's are heard. A request of a sender that is not heard sends no message and is not listed: it waits where it was made, for as long as whoever asked waits, and comes when the tool listens with senders that take it. \
             A sender is written exactly as `list_requests` writes a request's `from`: `{\"type\": \"client\", \"identity\": {\"issuer\": …, \"subject\": …}}` for an account, `{\"type\": \"agent\", \"template\": …, \"index\": …}` for an agent, `{\"type\": \"tool\", \"template\": …, \"owner\": …}` for a tool. \
             The senders are the listen's own: to change them, as to stop hearing one sender, call `stop_listen` and then this again with the senders wanted. Calling it while the tool listens is an error. \
             The requests that already wait are sent when the listen opens, and listed. Listening is kept: where the tool stops and starts again, it listens again with the same senders. Answers `listening`, true, and the `senders`.",
        ),
        tool::<Nothing>(
            "stop_listen",
            "Stop listening for requests. No message is sent from then on, and the requests that wait are listed no longer and cannot be answered: each still waits where it was made, for as long as whoever asked waits, and is sent again when `start_listen` is next called. Answers `listening`, false. Calling it while the tool does not listen is an error.",
        ),
        tool::<Nothing>(
            "list_requests",
            "Whether the tool is listening, and the requests that wait for an answer. Answers `listening`, true or false; `senders`, whose requests are heard, while it listens: `any`, or `allow` or `exclude` with the senders; and `requests`, by index: each with its `index`, `respondable`, whether it takes an answer, `from`, who asks, and `came`, when it was first heard. A request that takes no answer is listed too: it can be read, and not answered. \
             A request is listed from when it is heard until it is answered with `create_response`, or is withdrawn, which it is when another answers it first or whoever asked stops waiting: the agent is not told of that. While the tool does not listen, nothing is listed. \
             Where the listen ended by the civilization's doing, `ended` says why: while `listening` is true the tool opens it again by itself, and where it is false the tool was refused, and listens again only when `start_listen` is called.",
        ),
        tool::<Read>(
            "read_request",
            "Read the question of a request that waits, by its `index`: a first text block, JSON with the request's `index`, `respondable`, whether it takes an answer, `from`, who asks, and `came`, and after it the question's own content, as it was written. Reading changes nothing: the request waits until it is answered or withdrawn. One that does not wait is an error.",
        ),
        tool::<Respond>(
            "create_response",
            "Answer a request that waits and takes an answer (`respondable`), by its `index`: `response` is the answer, as text. A request that takes no answer is refused. Whoever asked is given it, and the request then waits no longer, here or for anyone else it was made of. \
             Answers the `index` and `delivered`, true. Where another answered first, or whoever asked stopped waiting, the answer is not taken: that is an error which says so, and the request is gone from the list. A request is answered once, and an answer is not taken back.",
        ),
    ]
}

/// What a tool answers.
#[derive(Debug, PartialEq)]
enum Answer {
    /// A value, stated as JSON.
    Value(Value),
    /// A request: what it is, and its own content after.
    Request(Waiting),
}

/// A time, as it is stated.
fn time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Whose requests are heard, as `start_listen` was asked: both lists
/// together are refused.
fn senders(start: Start) -> Result<Senders, String> {
    match (start.allow_senders, start.exclude_senders) {
        (Some(_), Some(_)) => Err("`allow_senders` and `exclude_senders` are not given together: one says who is heard, the other who is not".to_string()),
        (Some(allowed), None) => Ok(Senders::Allow(allowed)),
        (None, Some(excluded)) => Ok(Senders::Exclude(excluded)),
        (None, None) => Ok(Senders::Any),
    }
}

/// A request, as content: what it is, then the question's own.
fn request(waiting: Waiting) -> Vec<ContentBlock> {
    let of = json!({ "index": waiting.index, "respondable": waiting.respondable, "from": waiting.from, "came": time(waiting.came) });
    std::iter::once(ContentBlock::text(of.to_string())).chain(waiting.request).collect()
}

/// Do what the tool `name` does with `arguments`.
async fn answer(state: &Shared, name: &str, arguments: JsonObject) -> Result<Answer, String> {
    Ok(match name {
        "start_listen" => {
            let senders = senders(parameters(arguments)?)?;
            responses::start(state, senders.clone()).await?;
            Answer::Value(json!({ "listening": true, "senders": senders }))
        }
        "stop_listen" => {
            let Nothing {} = parameters(arguments)?;
            responses::stop(state).await?;
            Answer::Value(json!({ "listening": false }))
        }
        "list_requests" => {
            let Nothing {} = parameters(arguments)?;
            let listed = responses::list(state).await;
            let mut stated = json!({ "listening": listed.listening.is_some() });
            if let Some(senders) = &listed.listening {
                stated["senders"] = json!(senders);
            }
            if let Some(why) = &listed.ended {
                stated["ended"] = json!(why);
            }
            stated["requests"] = listed.requests.iter().map(|waiting| json!({ "index": waiting.index, "respondable": waiting.respondable, "from": waiting.from, "came": time(waiting.came) })).collect();
            Answer::Value(stated)
        }
        "read_request" => {
            let Read { index } = parameters(arguments)?;
            Answer::Request(responses::read(state, index).await?)
        }
        "create_response" => {
            let Respond { index, response } = parameters(arguments)?;
            if response.trim().is_empty() {
                return Err("`response` is the answer, and it is empty".to_string());
            }
            responses::respond(state, index, response).await?;
            Answer::Value(json!({ "index": index, "delivered": true }))
        }
        _ => return Err(format!("there is no tool named {name}")),
    })
}

/// Call the tool `name` with `arguments`. A tool's own failure is its
/// error result, for the agent to read.
async fn call(state: &Shared, name: &str, arguments: JsonObject) -> CallToolResult {
    match answer(state, name, arguments).await {
        Ok(Answer::Value(value)) => CallToolResult::structured(value),
        Ok(Answer::Request(waiting)) => CallToolResult::success(request(waiting)),
        Err(why) => CallToolResult::error(vec![ContentBlock::text(why)]),
    }
}

/// A tool, its input schema the JSON Schema of its parameters.
fn tool<P: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = serde_json::to_value(schemars::schema_for!(P)).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    Tool::new(name, description, Arc::new(schema))
}

/// The call's arguments, read as the tool's parameters.
fn parameters<P: DeserializeOwned>(arguments: JsonObject) -> Result<P, String> {
    serde_json::from_value(Value::Object(arguments)).map_err(|error| format!("the parameters are not what this tool takes: {error}"))
}

/// The MCP server: one for each session the proxy opens, all sharing
/// the container's state.
#[derive(Clone)]
pub struct Server(pub Shared);

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(all()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, _context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        if !NAMES.contains(&request.name.as_ref()) {
            return Err(ErrorData::invalid_params(format!("there is no tool named {}", request.name), None));
        }
        Ok(CallToolResponse::from(call(&self.0, &request.name, request.arguments.clone().unwrap_or_default()).await))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::faked;

    fn object(value: Value) -> JsonObject {
        value.as_object().cloned().expect("an object")
    }

    fn alice() -> Value {
        json!({ "type": "client", "identity": { "issuer": "https://identity.diverge.network", "subject": "ronald.alice" } })
    }

    #[test]
    fn every_name_is_a_tool_and_no_description_breaks_a_line() {
        let tools = all();
        assert_eq!(tools.iter().map(|tool| tool.name.as_ref()).collect::<Vec<_>>(), NAMES);
        for tool in &tools {
            let description = tool.description.as_deref().unwrap_or_default();
            assert!(!description.is_empty() && !description.contains('\n') && !description.contains("  "), "{}: {description:?}", tool.name);
        }
    }

    #[test]
    fn the_senders_are_one_list_or_the_other_or_neither() {
        let start = |value: Value| serde_json::from_value::<Start>(value).expect("parameters");
        assert_eq!(senders(start(json!({}))), Ok(Senders::Any));
        assert!(matches!(senders(start(json!({ "allow_senders": [alice()] }))), Ok(Senders::Allow(allowed)) if allowed.len() == 1));
        assert!(matches!(senders(start(json!({ "exclude_senders": [alice(), { "type": "agent", "template": "9f2c", "index": 3 }] }))), Ok(Senders::Exclude(excluded)) if excluded.len() == 2));
        // An empty list of allowed senders hears nobody, and is no mistake.
        assert_eq!(senders(start(json!({ "allow_senders": [] }))), Ok(Senders::Allow(Vec::new())));
        assert!(senders(start(json!({ "allow_senders": [], "exclude_senders": [] }))).expect_err("both").contains("not given together"));
        // A sender is what a request's `from` is, and nothing else; and there is no other member.
        for wrong in [json!({ "allow_senders": ["ronald.alice"] }), json!({ "exclude_senders": [{ "subject": "ronald.alice" }] }), json!({ "senders": "any" }), json!({ "mute": [alice()] })] {
            assert!(serde_json::from_value::<Start>(wrong.clone()).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn the_tools_listen_list_read_and_answer() {
        let (state, fake) = faked();
        let called = |name: &'static str, arguments: Value| {
            let state = state.clone();
            async move { answer(&state, name, object(arguments)).await }
        };
        // Not listening: nothing is listed, and there is nothing to stop.
        assert_eq!(called("list_requests", json!({})).await, Ok(Answer::Value(json!({ "listening": false, "requests": [] }))));
        assert!(called("stop_listen", json!({})).await.is_err());
        fake.ask("r1", "Deploy to production?", serde_json::from_value(alice()).expect("an account")).await;
        assert_eq!(called("start_listen", json!({ "exclude_senders": [] })).await, Ok(Answer::Value(json!({ "listening": true, "senders": { "exclude": [] } }))));
        assert!(called("start_listen", json!({})).await.is_err());
        for _ in 0..200 {
            if !responses::list(&state).await.requests.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        let Ok(Answer::Value(listed)) = called("list_requests", json!({})).await else { panic!("a list") };
        assert_eq!((listed["listening"].clone(), listed["senders"].clone(), listed["requests"][0]["index"].clone(), listed["requests"][0]["from"].clone()), (json!(true), json!({ "exclude": [] }), json!(0), alice()));
        assert!(listed["requests"][0]["came"].as_str().is_some_and(|came| came.ends_with('Z')) && listed.get("ended").is_none());
        // What `from` is written as is what a sender is written as.
        assert!(serde_json::from_value::<Start>(json!({ "exclude_senders": [listed["requests"][0]["from"]] })).is_ok());
        // The question is read as its own content, after what it is.
        let Ok(Answer::Request(waiting)) = called("read_request", json!({ "index": 0 })).await else { panic!("a request") };
        let content = serde_json::to_value(request(waiting)).expect("JSON");
        assert_eq!(content[1], json!({ "type": "text", "text": "Deploy to production?" }));
        let of: Value = serde_json::from_str(content[0]["text"].as_str().expect("text")).expect("JSON");
        assert_eq!((of["index"].clone(), of["from"].clone()), (json!(0), alice()));
        assert!(called("read_request", json!({ "index": 4 })).await.is_err());
        // An answer is text, and is put once.
        assert!(called("create_response", json!({ "index": 0, "response": "  " })).await.expect_err("empty").contains("empty"));
        assert_eq!(called("create_response", json!({ "index": 0, "response": "Yes, go ahead." })).await, Ok(Answer::Value(json!({ "index": 0, "delivered": true }))));
        assert_eq!(*fake.answered.lock().await, [("r1".to_string(), "Yes, go ahead.".to_string())]);
        assert!(called("create_response", json!({ "index": 0, "response": "again" })).await.is_err());
        assert_eq!(called("stop_listen", json!({})).await, Ok(Answer::Value(json!({ "listening": false }))));
        // A parameter no tool takes is refused.
        assert!(called("stop_listen", json!({ "now": true })).await.is_err() && called("read_request", json!({})).await.is_err());
    }
}
