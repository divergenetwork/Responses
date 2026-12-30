//! What every door of the program shares.

use std::sync::Arc;

use diverge_sdk::container_proxy::inside::Client;
use diverge_sdk::civilization::key;
use tokio::sync::OnceCell;

use crate::listen::Listen;
use crate::responses::Responses;
use crate::store::Store;

/// The container's own: its client of the proxy beside it, the civilization
/// it listens on, its database, the requests that wait, and the agent
/// it is of.
#[derive(Default)]
pub struct State {
    /// The proxy, as one client: the civilization and Postgres.
    pub client: Client,
    /// What a listen is asked of: the civilization, over a connection kept.
    pub listen: Listen,
    /// The indices, and whether the tool listens.
    pub store: Store,
    /// The requests in memory, and the listen.
    pub responses: Responses,
    /// The agent this tool is of, from its registration: the one that
    /// is told when a request comes.
    pub own: OnceCell<key::Agent>,
}

/// The state, shared.
pub type Shared = Arc<State>;

/// A tool whose civilization is a fake and whose database is in memory, for
/// a test, of the agent 2 of the template `aa11`: the tool, and the
/// fake.
#[cfg(test)]
pub fn faked() -> (Shared, Arc<crate::listen::fake::Fake>) {
    let fake = Arc::new(crate::listen::fake::Fake::default());
    let state = Arc::new(State { listen: Listen::of(fake.clone()), store: Store::memory(crate::store::Memory::default()), ..State::default() });
    let own = serde_json::from_value(serde_json::json!({ "template": "aa11", "index": 2, "name": "main" })).expect("an agent");
    state.own.set(own).expect("set once");
    (state, fake)
}
