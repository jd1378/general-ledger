//! Holds: what may be held, and the drafts that place a hold and end it.

use std::cmp::Ordering;

use jiff::civil::Date;

use super::account::{Account, AccountType, PartyRule};
use super::draft::{AccountRef, EntryDraft, Line};
use super::entry::{HOLD_END_PURPOSE, HOLD_PURPOSE};
use super::reference::{AsReference, Reference};
use super::report::Balance;
use crate::error::{Error, Result};

fn refuse<T>(message: String) -> Result<T> {
    Err(Error::InvalidEntry(message))
}

/// Where the hold of a document stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HoldStatus {
    /// Placed: the money is set aside.
    Held,
    /// Settled or released. The document can hold no money again.
    Ended,
}

impl HoldStatus {
    /// "held" or "ended".
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Ended => "ended",
        }
    }
}

/// A hold to place: how much of whose money, from which account, and where it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct NewHold {
    pub(crate) from: AccountRef,
    pub(crate) held_in: AccountRef,
    amount: i64,
    party: Option<Reference>,
    currency: Option<String>,
    base_amount: Option<i64>,
    description: Option<String>,
    actor: Option<Reference>,
}

impl NewHold {
    /// Sets `amount` aside: positive, in minor units. `from` and `held_in` are two liability accounts, "User balances" and
    /// "Withdrawals pending": a hold is money the business owes someone.
    ///
    /// `from` must be `never_negative`, so a hold can never exceed what its owner has. `held_in` must take parties. Do not
    /// make it `never_negative`: outcomes are exact anyway, and every hold would leave a lock row behind.
    pub fn new(from: impl Into<AccountRef>, held_in: impl Into<AccountRef>, amount: i64) -> Self {
        Self {
            from: from.into(),
            held_in: held_in.into(),
            amount,
            party: None,
            currency: None,
            base_amount: None,
            description: None,
            actor: None,
        }
    }

    /// Whose money it is: the party on `from`.
    pub fn party(mut self, party: &(impl AsReference + ?Sized)) -> Self {
        self.party = Some(party.as_reference());
        self
    }

    /// The currency of the amount. Without it, the ledger's base currency.
    pub fn currency(mut self, code: impl Into<String>) -> Self {
        self.currency = Some(code.into());
        self
    }

    /// Needed for another currency: what the held units carry on `from`, not today's value. That is all of the balance's
    /// base amount when the whole balance is held, else the share under your cost formula. A retry passes the same value,
    /// so keep it with the document.
    pub fn base_amount(mut self, base_amount: i64) -> Self {
        self.base_amount = Some(base_amount);
        self
    }

    /// Text of the entry instead of "Hold placed". No personal data: it can never be erased.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Who places it.
    pub fn by(mut self, actor: &(impl AsReference + ?Sized)) -> Self {
        self.actor = Some(actor.as_reference());
        self
    }

    /// The entry that places it, dated `today`.
    pub(crate) fn draft(
        &self,
        source: &Reference,
        from: &Account,
        held_in: &Account,
        today: Date,
    ) -> Result<EntryDraft> {
        assert_holds(source, from, held_in)?;
        let line = |account: &Account, party: Option<&Reference>| {
            line(account.into(), self.amount, party, self.currency.as_deref(), self.base_amount, "Held")
        };
        let description = self.description.as_deref().unwrap_or("Hold placed");
        draft(source, HOLD_PURPOSE, today, description, self.actor.as_ref(), Vec::new())?
            .decrease(line(from, self.party.as_ref()))?
            .increase(line(held_in, Some(source)))
    }
}

/// Refuses accounts a hold cannot move money between, and a document that cannot be the party of the held money.
fn assert_holds(source: &Reference, from: &Account, held_in: &Account) -> Result<()> {
    let owes = |account: &Account| account.account_type == AccountType::Liability && !account.rules.contra;
    if !owes(from) || !owes(held_in) {
        return refuse("A hold moves money owed to someone between two liability accounts.".into());
    }
    if !from.rules.never_negative {
        return refuse(format!(
            "Account {} is not never_negative, so a hold could exceed what the user has; mark it never_negative.",
            from.code
        ));
    }
    if held_in.rules.parties == PartyRule::None {
        return refuse(format!(
            "Account {} takes no party, but a hold is kept on its held account under the held document as party.",
            held_in.code
        ));
    }
    if source.id.chars().count() > 64 || source.kind.contains(':') {
        return refuse(
            "A held document is the party on the held account, so its key has at most 64 characters and its type no ':'."
                .into(),
        );
    }
    Ok(())
}

/// A hold that was placed, as its outcome takes it out.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    /// The date of the placement. The outcome is not dated before it, even when this host's clock is behind: between the
    /// two dates the held account would be below zero.
    pub(crate) placed_on: Date,
    /// The held document.
    pub(crate) source: Reference,
    /// Where the money came from, and whose it was, as stored.
    pub(crate) from: Account,
    pub(crate) party: Option<Reference>,
    pub(crate) held_in: Account,
    pub(crate) currency: String,
    pub(crate) amount: i64,
    /// What the units carry on `held_in`; `None` for a hold in the base currency, which carries its amount.
    pub(crate) base_amount: Option<i64>,
}

impl Held {
    /// The held money leaves the business from `paid_from`.
    pub(crate) fn settle(
        &self,
        paid_from: AccountRef,
        paid_base_amount: Option<i64>,
        today: Date,
        description: Option<&str>,
        actor: Option<&Reference>,
    ) -> Result<EntryDraft> {
        let paid_base_amount = match (self.base_amount, paid_base_amount) {
            (None, Some(paid)) if paid != self.amount => {
                return refuse(
                    "A hold in the base currency is paid at its amount; it takes no other paid_base_amount.".into(),
                );
            }
            (None, _) => None,
            (Some(_), None) => {
                return refuse(format!(
                    "A {} hold is settled with paid_base_amount: what the units paid carry on account {}.",
                    self.currency, paid_from.code
                ));
            }
            (Some(_), paid) => paid,
        };
        let paid = line(paid_from, self.amount, None, Some(&self.currency), paid_base_amount, "Settled");
        let restates = vec![self.held_in.code.clone()];
        let draft = draft(
            &self.source,
            HOLD_END_PURPOSE,
            today.max(self.placed_on),
            description.unwrap_or("Hold settled"),
            actor,
            restates,
        )?
        .decrease(self.held_line("Settled"))?
        .decrease(paid)?;
        let Some((carried, paid)) = self.base_amount.zip(paid_base_amount) else {
            return Ok(draft);
        };
        // The liability is relieved at more than the asset carried: a gain. (Neither is negative: a line refuses that.)
        match carried.cmp(&paid) {
            Ordering::Greater => draft.exchange_gain(&self.currency, carried - paid),
            Ordering::Less => draft.exchange_loss(&self.currency, paid - carried),
            Ordering::Equal => Ok(draft),
        }
    }

    /// The hold is cancelled: the money goes back where it came from.
    pub(crate) fn release(
        &self,
        today: Date,
        description: Option<&str>,
        actor: Option<&Reference>,
    ) -> Result<EntryDraft> {
        let restates = vec![self.held_in.code.clone(), self.from.code.clone()];
        let draft = draft(
            &self.source,
            HOLD_END_PURPOSE,
            today.max(self.placed_on),
            description.unwrap_or("Hold released"),
            actor,
            restates,
        )?
        .decrease(self.held_line("Released"))?;
        let party = self.party.clone();
        Ok(draft.increase_stored(&self.from, self.amount, party, &self.currency, self.base_amount, "Released"))
    }

    /// The hold's whole balance, out of the held account.
    fn held_line(&self, memo: &str) -> Line {
        let currency = Some(self.currency.as_str());
        line((&self.held_in).into(), self.amount, Some(&self.source), currency, self.base_amount, memo)
    }
}

/// What the units of a hold carry: the base amount of its whole balance on the held account. `balances` is everything
/// there under the held document; it must be exactly those units.
pub(crate) fn carrying(held_in: &Account, currency: &str, units: i64, balances: &[Balance]) -> Result<i64> {
    let held = balances.iter().find(|balance| balance.currency == currency);
    let (held_units, base_amount) = held.map_or((0, 0), |balance| (balance.amount, balance.base_amount));
    if held_units != units {
        return refuse(format!(
            "The hold's balance on account {} is {held_units} units, not the {units} it holds: something other than Holds \
             posted under the held document.",
            held_in.code
        ));
    }
    let stray = |balance: &&Balance| balance.currency != currency && (balance.amount != 0 || balance.base_amount != 0);
    if let Some(other) = balances.iter().find(stray) {
        return refuse(format!(
            "The hold's document also has {} {} (base {}) on account {}: something other than Holds posted under the held \
             document.",
            other.amount, other.currency, other.base_amount, held_in.code
        ));
    }
    Ok(base_amount)
}

fn draft(
    source: &Reference,
    purpose: &'static str,
    today: Date,
    description: &str,
    actor: Option<&Reference>,
    restates: Vec<String>,
) -> Result<EntryDraft> {
    let draft = EntryDraft::for_hold(source.clone(), purpose, today, description.into(), restates)?;
    match actor {
        Some(actor) => draft.by(actor),
        None => Ok(draft),
    }
}

fn line(
    account: AccountRef,
    amount: i64,
    party: Option<&Reference>,
    currency: Option<&str>,
    base_amount: Option<i64>,
    memo: &str,
) -> Line {
    let mut line = Line::new(account, amount).memo(memo);
    if let Some(party) = party {
        line = line.party(party);
    }
    if let Some(currency) = currency {
        line = line.currency(currency);
    }
    if let Some(base_amount) = base_amount {
        line = line.base_amount(base_amount);
    }
    line
}
