//! The SQL a call sends, as `DB::listen()` of the PHP package's tests: sqlx reports each statement it has run as a
//! `tracing` event. PostgreSQL only: on SQLite those events come from a thread of sqlx's own.

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber as _;
use tracing::span::{Attributes, Id, Record};
use tracing::{Dispatch, Event, Metadata, Subscriber};

type Work = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Default)]
struct SqlLog {
    statements: Arc<Mutex<Vec<String>>>,
    /// A text, and what runs right after the first statement that contains it.
    then: Mutex<Option<(&'static str, Work)>>,
}

/// With one subscriber alive, `tracing` asks whichever thread meets a statement first whether anybody listens, and a
/// thread of another test answers for all of them. With two it asks both.
static SECOND: LazyLock<Dispatch> = LazyLock::new(|| Dispatch::new(SqlLog::default()));

/// The result of `work`, and the statements it sent, in order.
pub async fn listen<T>(work: impl Future<Output = T>) -> (T, Vec<String>) {
    LazyLock::force(&SECOND);
    let log = SqlLog::default();
    let statements = Arc::clone(&log.statements);
    let result = work.with_subscriber(log).await;
    let sent = std::mem::take(&mut *statements.lock().unwrap());
    (result, sent)
}

/// The results of `work` and `then`. `then` runs from start to end right after the first statement of `work` that
/// contains `sql`, while `work` stands still.
pub async fn after_first<T, R: Send + 'static>(
    sql: &'static str,
    then: impl Future<Output = R> + Send + 'static,
    work: impl Future<Output = T>,
) -> (T, R) {
    let outcome = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&outcome);
    let then: Work = Box::pin(async move {
        let result = then.await;
        *slot.lock().unwrap() = Some(result);
    });
    LazyLock::force(&SECOND);
    let log = SqlLog { then: Mutex::new(Some((sql, then))), ..SqlLog::default() };
    let result = work.with_subscriber(log).await;
    let outcome = outcome.lock().unwrap().take();
    (result, outcome.unwrap_or_else(|| panic!("no statement contained {sql:?}")))
}

impl Subscriber for SqlLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target() == "sqlx::query"
    }

    fn event(&self, event: &Event<'_>) {
        let mut statement = Statement::default();
        event.record(&mut statement);
        // `db.statement` is empty when the summary is the whole statement.
        let sql = if statement.sql.is_empty() { statement.summary } else { statement.sql.trim().to_owned() };
        let next = self.then.lock().unwrap().take_if(|(text, _)| sql.contains(*text));
        self.statements.lock().unwrap().push(sql);
        if let Some((_, work)) = next {
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(work));
        }
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[derive(Default)]
struct Statement {
    summary: String,
    sql: String,
}

impl Visit for Statement {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "summary" => self.summary = value.into(),
            "db.statement" => self.sql = value.into(),
            _ => {}
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn fmt::Debug) {}
}
