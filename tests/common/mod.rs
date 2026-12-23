//! What every database test starts from, as tests/TestCase.php of the PHP package.
#![allow(dead_code, unused_imports, unused_macros)]

mod db;

pub use db::{Kind, TestDb, TestTx, with_db};

/// Declares tests that each run on SQLite and on PostgreSQL, on an empty database of their own.
///
/// `async fn name(mut db: TestDb) { ... }` becomes the tests `name::sqlite` and `name::postgres`.
macro_rules! db_tests {
    ($($(#[$meta:meta])* async fn $name:ident($($arg:tt)+) $body:block)*) => {$(
        $(#[$meta])*
        mod $name {
            use super::*;

            async fn body($($arg)+) $body

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn sqlite() {
                common::with_db(common::Kind::Sqlite, body).await;
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn postgres() {
                common::with_db(common::Kind::Postgres, body).await;
            }
        }
    )*};
}
pub(crate) use db_tests;
