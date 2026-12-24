//! What is kept, in the tool's database: where the indices have got
//! to, and whether the tool listens, and with which senders.
//!
//! The proxy beside the program serves it Postgres on the loopback, in
//! three scopes. One is used here: **`Instance`**, this Responses'
//! alone, which goes with the agent it is of.
//!
//! The rules:
//!
//! 1. **An index is drawn here, and never twice.** A request is known
//!    by a number that counts up from 0, from a sequence in the
//!    database: a container that starts again goes on from where the
//!    last one stopped, so an index an agent still holds never comes
//!    to name another request.
//! 2. **Listening is kept, with its senders**, as one row that is
//!    there while the tool is to listen. A container that starts again
//!    reads it, and listens again: see
//!    [`resume`](crate::responses::resume).
//! 3. **No request is kept.** One that waits is in the program's
//!    memory, and at the civilization: see [`responses`](crate::responses).

use diverge_sdk::container_proxy::inside::{Client, Scope};
use sqlx::postgres::PgPoolOptions;
use sqlx::types::Json;
use sqlx::{PgPool, Row as _};
use tokio::sync::OnceCell;

use crate::responses::Senders;

/// How many times making the tables is tried.
const ENSURED: u32 = 3;

/// Where the indices have got to: rule 1.
pub const INDICES: &str = "create sequence if not exists request_indices minvalue 0 start with 0";

/// Whether the tool listens, and with which senders: rule 2. One row
/// at most.
pub const LISTENING: &str = "create table if not exists listening (one boolean primary key default true check (one), senders jsonb not null)";

/// What a database's failure says.
pub fn failed(error: sqlx::Error) -> String {
    format!("the database could not be used: {error}")
}

/// What is kept in a test: in memory, and no database.
#[cfg(test)]
#[derive(Default)]
pub struct Memory {
    /// The next index.
    pub next: u64,
    /// Whether the tool listens, and with which senders.
    pub listening: Option<Senders>,
    /// Whether everything fails, as a database that cannot be reached.
    pub broken: bool,
}

/// The pool, made and its tables ensured on first use. A failure
/// leaves nothing behind, so the next use tries again.
#[derive(Default)]
pub struct Store {
    instance: OnceCell<PgPool>,
    /// In a test, what stands in the database's place.
    #[cfg(test)]
    memory: Option<std::sync::Mutex<Memory>>,
}

impl Store {
    /// A store in memory, for a test.
    #[cfg(test)]
    pub fn memory(memory: Memory) -> Store {
        Store { instance: OnceCell::new(), memory: Some(std::sync::Mutex::new(memory)) }
    }

    /// What a test's store holds.
    #[cfg(test)]
    pub fn held(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.as_ref().expect("a store in memory").lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A test's store, where this is one, or the failure it is told to
    /// have.
    #[cfg(test)]
    fn test(&self) -> Option<Result<std::sync::MutexGuard<'_, Memory>, String>> {
        let memory = self.memory.as_ref()?.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(if memory.broken { Err("the database could not be used: it is not there".to_string()) } else { Ok(memory) })
    }

    /// This instance's database.
    async fn instance(&self, client: &Client) -> Result<&PgPool, String> {
        self.instance
            .get_or_try_init(|| async {
                let pool = PgPoolOptions::new().max_connections(4).connect(&client.postgres_url(Scope::Instance)).await?;
                let mut attempt = 1;
                loop {
                    let ensured = async {
                        for statement in [INDICES, LISTENING] {
                            sqlx::query(statement).execute(&pool).await?;
                        }
                        Ok::<_, sqlx::Error>(())
                    };
                    match ensured.await {
                        Ok(()) => break,
                        Err(error) if attempt == ENSURED => return Err(error),
                        Err(_) => attempt += 1,
                    }
                }
                Ok(pool)
            })
            .await
            .map_err(failed)
    }

    /// The next index: rule 1.
    pub async fn next(&self, client: &Client) -> Result<u64, String> {
        #[cfg(test)]
        if let Some(memory) = self.test() {
            let mut memory = memory?;
            memory.next += 1;
            return Ok(memory.next - 1);
        }
        let index: i64 = sqlx::query("select nextval('request_indices')").fetch_one(self.instance(client).await?).await.map_err(failed)?.try_get(0).map_err(failed)?;
        u64::try_from(index).map_err(|_| "the database counts indices from below 0".to_string())
    }

    /// Keep that the tool listens, with `senders`, or with `None` that
    /// it does not: rule 2.
    pub async fn keep(&self, client: &Client, senders: Option<&Senders>) -> Result<(), String> {
        #[cfg(test)]
        if let Some(memory) = self.test() {
            memory?.listening = senders.cloned();
            return Ok(());
        }
        let instance = self.instance(client).await?;
        match senders {
            Some(senders) => sqlx::query("insert into listening (one, senders) values (true, $1) on conflict (one) do update set senders = excluded.senders").bind(Json(senders)).execute(instance).await,
            None => sqlx::query("delete from listening").execute(instance).await,
        }
        .map_err(failed)?;
        Ok(())
    }

    /// Whether the tool is to listen, and with which senders: rule 2.
    pub async fn kept(&self, client: &Client) -> Result<Option<Senders>, String> {
        #[cfg(test)]
        if let Some(memory) = self.test() {
            return Ok(memory?.listening.clone());
        }
        let row = sqlx::query("select senders from listening").fetch_optional(self.instance(client).await?).await.map_err(failed)?;
        row.map(|row| row.try_get::<Json<Senders>, _>("senders").map(|Json(senders)| senders).map_err(failed)).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_an_index_and_one_row_of_listening() {
        assert!(INDICES.contains("minvalue 0 start with 0"));
        // One row at most: its key is a constant.
        assert!(LISTENING.contains("one boolean primary key default true check (one)"));
    }

    #[tokio::test]
    async fn a_store_in_memory_counts_and_keeps_as_the_database_does() {
        let (store, client) = (Store::memory(Memory::default()), Client::new());
        assert_eq!((store.next(&client).await, store.next(&client).await), (Ok(0), Ok(1)));
        assert_eq!(store.kept(&client).await, Ok(None));
        store.keep(&client, Some(&Senders::Any)).await.expect("kept");
        assert_eq!(store.kept(&client).await, Ok(Some(Senders::Any)));
        store.keep(&client, None).await.expect("kept");
        assert_eq!(store.kept(&client).await, Ok(None));
        // One that cannot be reached says so of everything.
        store.held().broken = true;
        assert!(store.next(&client).await.is_err() && store.kept(&client).await.is_err() && store.keep(&client, None).await.is_err());
    }
}
