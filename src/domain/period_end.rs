//! The lines of a revaluation and of a year-end close.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::account::{Account, AccountType, PartyRule};
use super::entry::Entry;
use super::ints;
use super::pairer::{ResolvedLine, TransferKind};
use super::reference::Reference;
use crate::error::{Error, Result};

/// The key of a year-end close's `meta` that names the account the year was closed into.
pub(crate) const RETAINED_EARNINGS: &str = "retained_earnings";

fn refuse<T>(message: String) -> Result<T> {
    Err(Error::InvalidEntry(message))
}

fn fits(sum: Option<i64>) -> Result<i64> {
    sum.ok_or_else(|| Error::InvalidEntry("Period-end totals overflow a 64-bit integer.".into()))
}

/// What one party has on an account in one currency, debit-positive.
#[derive(Debug, Clone)]
pub(crate) struct Position {
    pub(crate) account: Arc<Account>,
    pub(crate) currency: String,
    pub(crate) party: Option<Reference>,
    pub(crate) units: i64,
    pub(crate) base_amount: i64,
}

/// What one party's rows in one currency add to a revenue or expense account in a year, debit-positive.
#[derive(Debug, Clone)]
pub(crate) struct YearResult {
    pub(crate) account_code: String,
    pub(crate) currency: String,
    pub(crate) party: Option<Reference>,
    pub(crate) base_amount: i64,
}

/// What brings the base amount of each position to what `to_base_amount` says its units are worth, against the account
/// `exchange`. Empty when every position is there already.
pub(crate) fn revaluation_lines(
    positions: Vec<Position>,
    exchange: &str,
    mut to_base_amount: impl FnMut(&Account, &str, i64) -> Result<i64>,
) -> Result<Vec<ResolvedLine>> {
    let line = |account_code: String, currency: String, base_amount: i64, party: Option<Reference>| ResolvedLine {
        account_code,
        currency,
        amount: 0,
        base_amount,
        party,
        memo: Some("Revaluation".into()),
        kind: TransferKind::Revaluation,
    };
    let mut lines = Vec::new();
    // One exchange line per currency: the account never meets itself.
    let mut to_exchange: BTreeMap<String, i64> = BTreeMap::new();
    for Position { account, currency, party, units, base_amount } in positions {
        let target = to_base_amount(&account, &currency, units)?;
        if target.unsigned_abs() >= ints::HALF.unsigned_abs() {
            return refuse(format!(
                "The revaluation callback returned {target} for {units} {currency} on {}: a base value stays below 2^62 in \
                 size.",
                account.code
            ));
        }
        if target != 0 && target.signum() != units.signum() {
            return refuse(format!(
                "The revaluation callback returned {target} for {units} {currency} on {}: it takes and returns a \
                 debit-positive signed amount, and 0 for no units.",
                account.code
            ));
        }
        let difference = target
            .checked_sub(base_amount)
            .ok_or_else(|| Error::InvalidEntry("Revaluation difference overflows a 64-bit integer.".into()))?;
        if difference != 0 {
            let sum = to_exchange.entry(currency.clone()).or_default();
            *sum = fits(difference.checked_neg().and_then(|negated| sum.checked_add(negated)))?;
            lines.push(line(account.code.clone(), currency, difference, party));
        }
    }
    let to_exchange = to_exchange.into_iter().filter(|(_, base_amount)| *base_amount != 0);
    lines.extend(to_exchange.map(|(currency, base_amount)| line(exchange.into(), currency, base_amount, None)));
    Ok(lines)
}

/// What moves the result of a year into the account `retained_earnings`: base amounts only. Units in other currencies stay
/// where they are; a line in the base currency moves both, as they are equal.
pub(crate) fn closing_lines(
    results: Vec<YearResult>,
    base_currency: &str,
    retained_earnings: &str,
) -> Result<Vec<ResolvedLine>> {
    let line = |account_code: String, currency: String, base_amount: i64, party: Option<Reference>| ResolvedLine {
        account_code,
        amount: if currency == base_currency { base_amount } else { 0 },
        currency,
        base_amount,
        party,
        memo: None,
        kind: TransferKind::Closing,
    };
    let mut lines = Vec::with_capacity(results.len() + 1);
    let mut to_retained: BTreeMap<String, i64> = BTreeMap::new();
    for YearResult { account_code, currency, party, base_amount } in results {
        let sum = to_retained.entry(currency.clone()).or_default();
        *sum = fits(sum.checked_add(base_amount))?;
        lines.push(line(account_code, currency, fits(base_amount.checked_neg())?, party));
    }
    let to_retained = to_retained.into_iter().filter(|(_, base_amount)| *base_amount != 0);
    lines
        .extend(to_retained.map(|(currency, base_amount)| line(retained_earnings.into(), currency, base_amount, None)));
    Ok(lines)
}

/// Whether a year can be closed into the account.
pub(crate) fn assert_takes_year_end(account: &Account) -> Result<()> {
    let rules = &account.rules;
    if account.account_type == AccountType::Equity
        && !rules.contra
        && rules.fixed_currency.is_none()
        && rules.parties != PartyRule::Required
        && rules.is_postable
        && !account.is_archived()
        // A loss may take it below zero, and verify() would report that for good.
        && !rules.never_negative
    {
        return Ok(());
    }
    refuse(
        "Retained earnings must be a postable, unarchived, non-contra equity account open to every currency, without a \
         required party, that may go negative (a loss)."
            .into(),
    )
}

/// The purpose of run `number` of an adjustment: "revaluation", "revaluation:2", "revaluation:3"...
pub(crate) fn run_purpose(purpose: &str, number: usize) -> String {
    if number == 1 { purpose.into() } else { format!("{purpose}:{number}") }
}

/// Whether `run` is what [`run_purpose`] makes of `purpose` for one of its runs.
pub(crate) fn is_run_of(run: &str, purpose: &str) -> bool {
    run.strip_prefix(purpose).is_some_and(|number| {
        number.is_empty()
            || number
                .strip_prefix(':')
                .is_some_and(|n| !n.is_empty() && !n.starts_with('0') && n.bytes().all(|digit| digit.is_ascii_digit()))
    })
}

/// The number of a run, by its purpose. Runs are ordered by it: created_at is the writer's clock outside PostgreSQL, and two
/// servers' clocks differ.
pub(crate) fn run_number(run: &Entry) -> usize {
    run.purpose.split(':').nth(1).map_or(1, |number| number.parse().unwrap_or(0))
}
