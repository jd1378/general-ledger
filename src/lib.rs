//! A double-entry accounting core on PostgreSQL and SQLite.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(not(any(feature = "postgres", feature = "sqlite")))]
compile_error!("general-ledger needs at least one of the features `postgres` and `sqlite`.");

mod domain;
mod error;

pub use domain::reference::{AsReference, Reference};
pub use error::{Error, InsufficientBalance, Result};
