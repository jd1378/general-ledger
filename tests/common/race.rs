//! Two connections at the same moment, on PostgreSQL.

use std::time::Duration;

use super::db::{TestDb, TestTx};

/// Another process, and the number PostgreSQL knows it by.
pub async fn rival(db: &TestDb) -> (TestDb, i64) {
    let mut rival = db.connect().await;
    let pid = rival.int("select pg_backend_pid()").await;
    (rival, pid)
}

/// What `call` of the process `pid` comes to when `tx` commits as soon as that process waits for one of its locks. Fails
/// when the call never waits: then it read what was there before `tx` committed.
pub async fn after_waiting<T>(tx: TestTx<'_>, pid: i64, call: impl Future<Output = T>) -> T {
    let commit = async {
        let mut tx = tx;
        while tx.int(format!("select cardinality(pg_blocking_pids({pid}))")).await == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tx.commit().await.unwrap();
    };
    let both = async { tokio::join!(call, commit) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(20), both).await.expect("the call did not wait");
    result
}
