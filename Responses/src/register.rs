//! `POST /register`: the registration, once, and what the tool asks of
//! the civilization.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use diverge_sdk::container_proxy::inside::register::request::Request;
use diverge_sdk::container_proxy::inside::register::response::Response;
use diverge_sdk::civilization::key;
use diverge_sdk::shared::containers::request::Which;
use diverge_sdk::shared::permission::{Grant, agents};
use serde_json::{Value, json};

use crate::arguments::Arguments;
use crate::responses;
use crate::state::Shared;

/// How many times listening is resumed, where what is kept could not
/// be read, and how long is waited between.
const RESUMED: (u32, Duration) = (20, Duration::from_millis(500));

/// What the tool asks of the civilization:
///
/// - **To send a message to the agent that has it**, which is how its
///   agent is told a request has come. See
///   [`responses`](crate::responses).
///
/// It asks for nothing else. Listening for the requests made of it,
/// and answering them, needs no leave.
fn permissions() -> Vec<Grant> {
    vec![Grant::Agents(agents::Permission::Over { actions: vec![agents::Over::Message], within: agents::Within::Attached })]
}

/// The agent a registration says this tool is of: the one that is told
/// of a request. Its image's scope is `instance`, so the civilization
/// registers every tool of it with an agent as its owner, and the
/// other arm is never taken: it is there because the owner is read
/// from a value that has other shapes.
fn own(request: &Request) -> Result<key::Agent, String> {
    match &request.which {
        Which::Owner(key::Owner::Agent(agent)) => Ok(agent.clone()),
        _ => Err("Responses is one agent's own, and this registration names no agent as its owner".to_string()),
    }
}

/// Listen again, where the tool was listening when its container last
/// stopped. Neither the database nor the civilization is reached until the
/// registration is answered, so this is tried from then, and again
/// while what is kept cannot be read.
async fn resumed(state: Shared) {
    for _ in 0..RESUMED.0 {
        tokio::time::sleep(RESUMED.1).await;
        if responses::resume(&state).await.is_ok() {
            return;
        }
    }
}

/// `POST /register`. The rules:
///
/// 1. Arguments that are not [`Arguments`] are `400`, with why: this
///    is the only check of them there is, and what it says is what a
///    person reads as the tool's start error.
/// 2. A registration that names no agent as its owner is `400`: see
///    [`own`].
/// 3. A second registration is `409`, whatever it carries.
/// 4. Otherwise `200`, with [`permissions`]. This tool declares no
///    tools of its own. Listening is then resumed, where it was kept.
pub async fn register(State(state): State<Shared>, Json(request): Json<Request>) -> Result<(StatusCode, Json<Response>), (StatusCode, Json<Value>)> {
    // Rule 1.
    serde_json::from_value::<Arguments>(request.arguments.clone()).map_err(|error| (StatusCode::BAD_REQUEST, Json(json!({ "kind": "arguments", "error": error.to_string() }))))?;
    // Rule 2.
    let own = own(&request).map_err(|why| (StatusCode::BAD_REQUEST, Json(json!({ "kind": "owner", "error": why }))))?;
    // Rule 3.
    if state.own.set(own).is_err() {
        return Err((StatusCode::CONFLICT, Json(json!({ "kind": "registered", "error": "already registered, and it never changes" }))));
    }
    // Rule 4.
    tokio::spawn(resumed(state));
    Ok((StatusCode::OK, Json(Response { dependencies: Vec::new(), permissions: permissions() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tool_asks_to_tell_its_agent_and_nothing_else() {
        assert_eq!(serde_json::to_value(permissions()).expect("the grants are JSON"), json!([{ "agents": { "actions": ["message"], "within": "attached" } }]));
    }

    fn registration(which: Value) -> Request {
        let mut request = json!({ "arguments": {}, "template": "77aa", "image": { "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000", "references": [] }, "kind": "tool" });
        request.as_object_mut().expect("an object").extend(which.as_object().expect("an object").clone());
        serde_json::from_value(request).expect("a registration")
    }

    #[test]
    fn the_tool_is_one_agents_own() {
        let agent = own(&registration(json!({ "owner": { "agent": { "template": "9f2c", "index": 2, "name": "helper" } } }))).expect("an agent's");
        assert_eq!((agent.template.as_str(), agent.index), ("9f2c", 2));
        assert!(own(&registration(json!({ "owner": "template" }))).is_err());
    }
}
