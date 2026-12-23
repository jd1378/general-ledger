//! From the lines of a draft to lines with a side, balanced in every currency.
//!
//! Decides each line's side, checks the caller's lines, and adds the exchange-account lines. Rules, in order:
//!
//! 1. A base-currency line's base amount is its amount; a line in another currency must carry its base amount.
//! 2. Units unbalanced in exactly one currency are an error, not an exchange.
//! 3. The caller's lines balance in base amounts within 1 per foreign line that moves units, pooled over the entry and
//!    also where units are exchanged (conversion rounding; an exchange result earns no tolerance, and with one declared in
//!    a currency whose units move the entry balances exactly). A mistyped base amount beyond that is refused; one within it
//!    is booked as rounding.
//! 4. Where a currency's units net to zero, its base amounts may differ by at most 1 per line that moves units. No base
//!    amount the caller writes may exceed `max_line_amount` (a typo guard; generated exchange rows are sums of checked
//!    lines).
//! 5. Whatever each currency still nets to goes on the exchange account (an exchange, or rounding), so every currency
//!    balances in both.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::account::{Account, PartyRule};
use super::draft::EntryDraft;
use super::entry::journal;
use super::ledger::Ledger;
use super::pairer::{self, PairedTransfer, ResolvedLine, TransferKind, Unpairable};
use crate::error::{Error, Result};

/// A sanity cap on transfers per entry.
pub(crate) const MAX_TRANSFERS: usize = 1_000_000;

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::InvalidEntry(message.into()))
}

fn overflow() -> Error {
    Error::InvalidEntry("Amounts overflow a 64-bit integer.".into())
}

fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or_else(overflow)
}

fn neg(a: i64) -> Result<i64> {
    a.checked_neg().ok_or_else(overflow)
}

/// The caller's lines with their side decided, each checked against its account's rules. `defined` holds the currencies
/// of the draft that exist.
pub(crate) fn written_lines(
    ledger: &Ledger,
    draft: &EntryDraft,
    accounts: &BTreeMap<String, Account>,
    defined: &HashSet<String>,
) -> Result<Vec<ResolvedLine>> {
    let base_currency = ledger.base_currency.as_str();
    let mut lines = Vec::with_capacity(draft.lines().len());
    let mut sides = HashMap::new();
    for l in draft.lines() {
        let code = &l.account.code;
        if l.account.ledger_id.as_ref().is_some_and(|id| *id != ledger.id) {
            return invalid(format!("Account {code} was given as an account of another ledger."));
        }
        let Some(account) = accounts.get(code) else {
            return invalid(format!("Unknown account {code}."));
        };
        if ledger.exchange_account.as_ref() == Some(code) {
            return invalid(format!(
                "Account {code} is the exchange account: use exchange_gain() / exchange_loss(); its other rows are generated."
            ));
        }
        let currency = l.currency.as_deref().unwrap_or(base_currency);
        let base = if currency == base_currency {
            if l.base_amount.is_some_and(|base| base != l.amount) {
                return invalid(format!("A {base_currency} line on {code} cannot carry a different base amount."));
            }
            l.amount
        } else {
            assert_defined(currency, defined)?;
            let Some(base) = l.base_amount else {
                return invalid(format!("The {currency} line on {code} needs its base amount (base_amount)."));
            };
            base
        };
        assert_usable(account, currency, l.party.is_some(), draft.restated_accounts().contains(code))?;

        let debit = l.increase == account.increases_on_debit();
        let sign = if debit { 1 } else { -1 };
        let line = ResolvedLine {
            account_code: code.clone(),
            currency: currency.into(),
            // Neither is negative, so both have a negation.
            amount: sign * l.amount,
            base_amount: sign * base,
            party: l.party.clone(),
            memo: l.memo.clone(),
            kind: TransferKind::Normal,
        };
        if sides.insert((code.as_str(), currency, line.party_key()), debit).is_some_and(|side| side != debit) {
            return invalid(format!(
                "Account {code} goes both up and down in one entry ({currency}); net it into one line."
            ));
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Adds the declared exchange results. `exchange_code` is the exchange account's, or why it cannot be used.
pub(crate) fn add_exchange_results(
    lines: &mut Vec<ResolvedLine>,
    ledger: &Ledger,
    draft: &EntryDraft,
    defined: &HashSet<String>,
    exchange_code: Result<String>,
) -> Result<()> {
    let mut code = Some(exchange_code);
    let mut known = String::new();
    for result in draft.exchange_results() {
        if result.currency == ledger.base_currency {
            return invalid(format!(
                "An exchange gain or loss is in a currency other than the base currency ({}).",
                ledger.base_currency
            ));
        }
        assert_defined(&result.currency, defined)?;
        if let Some(code) = code.take() {
            known = code?;
        }
        lines.push(ResolvedLine {
            account_code: known.clone(),
            currency: result.currency.clone(),
            amount: 0,
            base_amount: result.base_amount,
            party: None,
            memo: Some(if result.base_amount < 0 { "Exchange gain" } else { "Exchange loss" }.into()),
            kind: TransferKind::ExchangeResult,
        });
    }
    Ok(())
}

fn assert_defined(currency: &str, defined: &HashSet<String>) -> Result<()> {
    if defined.contains(currency) { Ok(()) } else { Err(unknown_currency(currency)) }
}

pub(crate) fn unknown_currency(code: &str) -> Error {
    Error::InvalidEntry(format!("Unknown currency {code}; define it first."))
}

/// What the lines of one currency sum to.
#[derive(Debug, Default)]
pub(crate) struct Group {
    currency: String,
    amount: i64,
    base: i64,
    /// How many lines move units.
    lines: u64,
    /// The declared exchange result.
    result: i64,
}

impl Group {
    fn is_balanced(&self) -> bool {
        self.amount == 0 && self.base == 0
    }
}

/// Checks that the lines balance, as far as the caller must make them. `true` when a currency is left for the exchange
/// account to balance.
pub(crate) fn check_balance(
    lines: &[ResolvedLine],
    base_currency: &str,
    max_line_amount: Option<i64>,
    restated_accounts: &[String],
) -> Result<(Vec<Group>, bool)> {
    if lines.len() < 2 {
        return invalid("An entry needs at least two lines.");
    }

    // A typo guard on each line the caller wrote, before pairing can split it into smaller transfers.
    if let Some(max) = max_line_amount {
        // What a hold carries is in the books already; what is paid for it may be as much.
        let max = lines
            .iter()
            .filter(|l| restated_accounts.contains(&l.account_code))
            .map(|l| l.base_amount.saturating_abs())
            .fold(max, i64::max);
        if let Some(l) = lines.iter().find(|l| i64::try_from(l.base_amount.unsigned_abs()).is_ok_and(|b| b > max)) {
            return invalid(format!(
                "Base amount {} on {} exceeds the configured maximum ({max}).",
                l.base_amount.unsigned_abs(),
                l.account_code
            ));
        }
    }

    // Rounding tolerance is 1 per foreign line that converts units; an exchange result converts nothing, so it earns no
    // tolerance of its own.
    let mut groups: Vec<Group> = Vec::new();
    let mut index = HashMap::new();
    let mut base_total = 0;
    let mut foreign_lines: u64 = 0;
    for line in lines {
        let converts = line.kind != TransferKind::ExchangeResult;
        let i = *index.entry(line.currency.as_str()).or_insert_with(|| {
            groups.push(Group { currency: line.currency.clone(), ..Group::default() });
            groups.len() - 1
        });
        let g = &mut groups[i];
        g.amount = add(g.amount, line.amount)?;
        g.base = add(g.base, line.base_amount)?;
        g.lines += u64::from(converts);
        g.result = add(g.result, if converts { 0 } else { line.base_amount })?;
        base_total = add(base_total, line.base_amount)?;
        foreign_lines += u64::from(converts && line.currency != base_currency);
    }

    let mut unbalanced = groups.iter().filter(|g| g.amount != 0);
    if let (Some(g), None) = (unbalanced.next(), unbalanced.next()) {
        return invalid(format!(
            "Increases and decreases in {} differ by {}; an entry must balance. Check which accounts go up and which go down: {}",
            g.currency,
            g.amount,
            first_lines(lines)
        ));
    }
    // A declared result in a currency whose units move is folded into that currency's exchange row, which takes whatever
    // the lines leave: the whole entry must then balance exactly, or the result would be rewritten.
    if base_total != 0 && groups.iter().any(|g| g.amount != 0 && g.result != 0) {
        return invalid(format!(
            "Base amounts differ by {base_total}; with an exchange result declared in a currency that is also exchanged, the \
             lines and the result must balance exactly (an exchange result earns no tolerance). {}",
            first_lines(lines)
        ));
    }
    if base_total.unsigned_abs() > foreign_lines {
        return invalid(format!(
            "Base amounts differ by {base_total}; an entry must balance in the base currency (a realized exchange difference \
             goes on exchange_gain() / exchange_loss()). {}",
            first_lines(lines)
        ));
    }
    let open = groups.iter().any(|g| !g.is_balanced());
    Ok((groups, open))
}

/// Adds what the exchange account takes, so that every currency balances. `exchange_code` is needed only when a group is
/// not balanced: the exchange account's code, or why it cannot be used.
pub(crate) fn add_exchange_lines(
    mut lines: Vec<ResolvedLine>,
    groups: &[Group],
    ledger: &Ledger,
    exchange_code: Option<Result<String>>,
) -> Result<Vec<ResolvedLine>> {
    let mut exchange_code = exchange_code;
    let mut code: Option<String> = None;
    for g in groups.iter().filter(|g| !g.is_balanced()) {
        let currency = &g.currency;
        // What reaches the exchange account here is minus the unit lines' base gap, whatever result was declared: a
        // declared result the gap does not carry exactly would be rewritten by the rounding row (an exchange result earns
        // no tolerance).
        let gap = add(g.base, neg(g.result)?)?;
        if g.amount == 0 && g.result != 0 && g.base != 0 {
            return invalid(format!(
                "The exchange result in {currency} ({}) is not carried by the base amounts of the {currency} lines in this entry \
                 (they differ by {gap}); a gain or loss in {currency} records the base difference of {currency} units that move \
                 in the same entry.",
                g.result
            ));
        }
        if g.amount == 0 && g.base.unsigned_abs() > g.lines {
            return invalid(format!(
                "The {currency} lines net to zero but their base amounts differ by {}; allocate the conversion so base amounts \
                 balance (rounding of 1 per line is absorbed), or record a realized difference with exchange_gain() / \
                 exchange_loss().",
                g.base
            ));
        }
        if let Some(found) = exchange_code.take() {
            code = Some(found?);
        }
        let Some(code) = &code else {
            return invalid(NO_EXCHANGE_ACCOUNT);
        };
        let rounding = g.amount == 0;
        lines.push(ResolvedLine {
            account_code: code.clone(),
            currency: currency.clone(),
            amount: neg(g.amount)?,
            base_amount: neg(g.base)?,
            party: None,
            memo: Some(if rounding { "Currency rounding" } else { "Currency exchange" }.into()),
            kind: if rounding { TransferKind::Rounding } else { TransferKind::Exchange },
        });
    }
    merge_exchange_lines(lines, ledger.exchange_account.as_deref())
}

pub(crate) const NO_EXCHANGE_ACCOUNT: &str =
    "This entry needs an exchange account: set the ledger's exchange_account (default: Config::exchange_account).";

/// One exchange-account line per currency, so the account never meets itself in a transfer. An explicit exchange result in
/// a currency whose units also move is folded into that currency's exchange row (kind exchange): only its base amount,
/// never its cause, survives there.
fn merge_exchange_lines(lines: Vec<ResolvedLine>, exchange_code: Option<&str>) -> Result<Vec<ResolvedLine>> {
    let Some(code) = exchange_code else {
        return Ok(lines);
    };
    let (generated, mut out): (Vec<_>, Vec<_>) = lines.into_iter().partition(|l| l.account_code == code);
    // By currency, in the order they came.
    let mut merged: Vec<(String, i64, i64, bool)> = Vec::new();
    for l in generated {
        let is_result = l.kind == TransferKind::ExchangeResult;
        if let Some((_, amount, base, result)) = merged.iter_mut().find(|m| m.0 == l.currency) {
            *amount = add(*amount, l.amount)?;
            *base = add(*base, l.base_amount)?;
            *result |= is_result;
        } else {
            merged.push((l.currency, l.amount, l.base_amount, is_result));
        }
    }
    for (currency, amount, base_amount, result) in merged {
        if amount == 0 && base_amount == 0 {
            continue;
        }
        let (kind, memo) = if amount != 0 {
            (TransferKind::Exchange, "Currency exchange")
        } else if result {
            (TransferKind::ExchangeResult, if base_amount < 0 { "Exchange gain" } else { "Exchange loss" })
        } else {
            (TransferKind::Rounding, "Currency rounding")
        };
        out.push(ResolvedLine {
            account_code: code.into(),
            currency,
            amount,
            base_amount,
            party: None,
            memo: Some(memo.into()),
            kind,
        });
    }
    Ok(out)
}

/// The transfers `lines` are stored as.
pub(crate) fn pair(lines: &[ResolvedLine]) -> Result<Vec<PairedTransfer>> {
    let transfers = pairer::pair(lines).map_err(|Unpairable(why)| {
        // A currency whose units and base amounts point opposite ways (e.g. units in, value out) cannot be stored as
        // transfers.
        Error::InvalidEntry(format!("These lines cannot be stored as balanced transfers: {why} {}", first_lines(lines)))
    })?;
    assert_not_too_many(&transfers)?;
    Ok(transfers)
}

pub(crate) fn assert_not_too_many(transfers: &[PairedTransfer]) -> Result<()> {
    if transfers.len() > MAX_TRANSFERS {
        return invalid(format!("An entry has at most {MAX_TRANSFERS} transfers; split it."));
    }
    Ok(())
}

/// The lines of a system entry balance in every currency, in amounts and base amounts.
pub(crate) fn assert_balanced(lines: &[ResolvedLine]) -> Result<()> {
    let mut sums: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for l in lines {
        let (amount, base) = sums.entry(&l.currency).or_default();
        *amount = add(*amount, l.amount)?;
        *base = add(*base, l.base_amount)?;
    }
    match sums.iter().find(|(_, sums)| **sums != (0, 0)) {
        Some((currency, _)) => invalid(format!("System entry does not balance in {currency}.")),
        None => Ok(()),
    }
}

/// The first 20 lines for an error message: a draft can have thousands.
fn first_lines(lines: &[ResolvedLine]) -> String {
    let shown = &lines[..lines.len().min(20)];
    let more = lines.len() - shown.len();
    let rest = if more > 0 { format!("; ... and {more} more lines") } else { String::new() };
    journal(shown).join("; ") + &rest
}

fn assert_usable(account: &Account, currency: &str, has_party: bool, restated: bool) -> Result<()> {
    let (code, rules) = (&account.code, &account.rules);
    if !rules.is_postable {
        return invalid(format!("Account {code} is a group account; post to one of its children."));
    }
    if account.is_archived() && !restated {
        return invalid(format!("Account {code} is archived."));
    }
    if let Some(fixed) = rules.fixed_currency.as_deref().filter(|fixed| *fixed != currency) {
        return invalid(format!("Account {code} only takes {fixed} (got {currency})."));
    }
    match rules.parties {
        PartyRule::Required if !has_party => {
            invalid(format!("Account {code} needs a party: say which customer, user or supplier this line is for."))
        }
        PartyRule::None if has_party => {
            invalid(format!("Account {code} takes no party; did you mean to put it on another line?"))
        }
        _ => Ok(()),
    }
}
