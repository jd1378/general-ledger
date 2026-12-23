//! Entries and transfers as they are stored.

use jiff::Timestamp;
use jiff::civil::Date;

use super::pairer::{PairedTransfer, ResolvedLine, TransferKind};
use super::reference::Reference;

/// Source type of a reversal.
pub(crate) const REVERSAL_SOURCE: &str = "accounting_entry";
/// Source type of a year-end close.
pub(crate) const FISCAL_YEAR_SOURCE: &str = "accounting_fiscal_year";
pub(crate) const YEAR_END_PURPOSE: &str = "year_end_close";
/// Source type of a revaluation.
pub(crate) const REVALUATION_SOURCE: &str = "accounting_revaluation";
pub(crate) const REVALUATION_PURPOSE: &str = "revaluation";
/// Purpose of placing a hold.
pub(crate) const HOLD_PURPOSE: &str = "hold";
/// Purpose of settling or releasing a hold: one, so the idempotency key makes the two exclude each other.
pub(crate) const HOLD_END_PURPOSE: &str = "hold_end";

/// Whether `purpose` belongs to holds: application drafts may not use it.
pub(crate) fn is_hold_purpose(purpose: &str) -> bool {
    purpose == HOLD_PURPOSE || purpose == HOLD_END_PURPOSE
}

/// One business event in the journal. Never changed or deleted: a mistake is corrected with a reversing entry.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Entry {
    /// A lower-case ULID.
    pub id: String,
    /// The ledger it belongs to.
    pub ledger_id: String,
    /// The period it is dated in.
    pub period_id: String,
    /// Its gapless number, in a fiscal year that is numbered.
    pub number: Option<String>,
    /// The accounting date, in the ledger's timezone.
    pub entry_date: Date,
    /// What happened.
    pub description: String,
    /// The document that caused it. With `purpose`, the idempotency key.
    pub source: Reference,
    /// Which posting of that document this is ("issue", "payment"...).
    pub purpose: String,
    /// The hash of its lines as written, which tells a replay from a conflict.
    pub fingerprint: String,
    /// How many transfers it has.
    pub transfer_count: i64,
    /// Whether it was allowed into a soft-closed period.
    pub is_adjustment: bool,
    /// Whether it reverses another entry.
    pub is_reversal: bool,
    /// The entry it reverses.
    pub reverses_entry_id: Option<String>,
    /// Who posted it.
    pub actor: Option<Reference>,
    /// The application's own data.
    pub meta: Option<serde_json::Value>,
    /// When it was recorded.
    pub created_at: Timestamp,
    /// `true` when this call wrote it, `false` for an entry that was there already.
    pub was_recently_created: bool,
}

/// One stored, balanced movement: `amount` of `currency` (and `base_amount` of the base currency) on the debit side of one
/// account and the credit side of another. Which debit is paired with which credit carries no meaning: sum an entry's
/// sides per account, party and currency, and never read the two accounts as "from" and "to".
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transfer {
    /// The row's id.
    pub id: i64,
    /// The entry it belongs to.
    pub entry_id: String,
    /// The ledger it belongs to.
    pub ledger_id: String,
    /// The entry's date.
    pub entry_date: Date,
    /// Its place in the entry, from 1.
    pub seq: i64,
    /// The account it debits.
    pub debit_account_id: String,
    /// Whose share of that account it is.
    pub debit_party: Option<Reference>,
    /// The account it credits.
    pub credit_account_id: String,
    /// Whose share of that account it is.
    pub credit_party: Option<Reference>,
    /// The currency `amount` is in.
    pub currency: String,
    /// The ledger's base currency.
    pub base_currency: String,
    /// How much of `currency` moves; never negative.
    pub amount: i64,
    /// What that does to the books in the base currency; never negative.
    pub base_amount: i64,
    /// Why the row exists.
    pub kind: TransferKind,
    /// The debit line's own text.
    pub debit_memo: Option<String>,
    /// The credit line's own text.
    pub credit_memo: Option<String>,
}

/// What posting a draft would store, without writing anything: the lines with their side decided (generated exchange and
/// rounding lines included) and the transfers they pair into. For tests and review.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EntryPreview {
    /// The lines, signed debit-positive.
    pub lines: Vec<ResolvedLine>,
    /// The transfers.
    pub transfers: Vec<PairedTransfer>,
}

impl EntryPreview {
    /// The journal as text, one line each: `Dr 1150 100000000 USDT (base 10000)`.
    pub fn journal(&self) -> Vec<String> {
        journal(&self.lines)
    }
}

pub(crate) fn journal(lines: &[ResolvedLine]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            let party = l.party.as_ref().map(|p| format!(" [{}:{}]", p.kind, p.id)).unwrap_or_default();
            format!(
                "{} {} {} {} (base {}){party}",
                if l.is_debit() { "Dr" } else { "Cr" },
                l.account_code,
                l.amount.unsigned_abs(),
                l.currency,
                l.base_amount.unsigned_abs(),
            )
        })
        .collect()
}
