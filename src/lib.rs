//! A double-entry accounting core on PostgreSQL and SQLite.
//!
//! [`install`] creates the tables. Every operation is a method of [`Accounting`], which has a first example, and an entry
//! is written as an [`EntryDraft`]. The README has a complete program and explains how to use transactions.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(not(any(feature = "postgres", feature = "sqlite")))]
compile_error!("general-ledger needs at least one of the features `postgres` and `sqlite`.");

mod clock;
mod config;
mod db;
mod domain;
mod error;
mod service;

/// Runs the examples of the README as doc tests.
#[cfg(all(doctest, feature = "postgres", feature = "sqlite"))]
#[doc = include_str!("../README.md")]
struct Readme;

// tests/common/ names the crate as an application does.
#[cfg(test)]
extern crate self as general_ledger;
#[cfg(test)]
mod internal_tests;

pub use clock::{Clock, SystemClock};
pub use config::Config;
pub use db::Conn;
#[cfg(feature = "postgres")]
pub use db::schema::POSTGRES_SCHEMA;
#[cfg(feature = "sqlite")]
pub use db::schema::SQLITE_SCHEMA;
pub use db::schema::install;
pub use domain::account::{Account, AccountRules, AccountType, PartyRule};
pub use domain::allocation::allocate;
pub use domain::breach::{Breach, InvariantReport, Severity};
pub use domain::calendar::{JalaliMonthlyCalendar, MonthlyCalendar, PeriodCalendar};
pub use domain::draft::{AccountRef, EntryDraft, Line};
pub use domain::entry::{Entry, EntryPreview, Transfer};
pub use domain::hold::{HoldStatus, NewHold};
pub use domain::ledger::{Currency, Ledger};
pub use domain::pairer::{PairedTransfer, ResolvedLine, TransferKind};
pub use domain::period::{Period, PeriodStatus};
pub use domain::reference::{AsReference, Reference};
pub use domain::report::{Balance, IncomeStatement, StatementLine, TrialBalance, TrialBalanceRow};
pub use error::{Error, InsufficientBalance, Result};
pub use service::accounting::Accounting;
pub use service::{
    AccountChange, ChartAccount, CheckFuture, Holds, Invariant, LedgerChange, NewLedger, Statement, StatementOptions,
    format_number,
};
