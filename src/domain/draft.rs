//! An entry before it is posted.

use jiff::civil::Date;
use serde_json::Value;

use super::account::Account;
use super::entry::{FISCAL_YEAR_SOURCE, REVALUATION_SOURCE, REVERSAL_SOURCE, is_hold_purpose};
use super::reference::{AsReference, Reference};
use super::{dates, json, ledger, text};
use crate::error::{Error, Result};

/// An account of a line: its code, or an [`Account`] you loaded. A loaded one must be of the ledger posted to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRef {
    pub(crate) code: String,
    pub(crate) ledger_id: Option<String>,
}

impl From<&str> for AccountRef {
    fn from(code: &str) -> Self {
        Self { code: code.into(), ledger_id: None }
    }
}

impl From<String> for AccountRef {
    fn from(code: String) -> Self {
        Self { code, ledger_id: None }
    }
}

impl From<&Account> for AccountRef {
    fn from(account: &Account) -> Self {
        Self { code: account.code.clone(), ledger_id: Some(account.ledger_id.clone()) }
    }
}

/// One line of an entry: an account, and how much its balance changes.
///
/// `("1100", 10_000)` is a line too, where nothing else needs to be said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    account: AccountRef,
    amount: i64,
    party: Option<Reference>,
    currency: Option<String>,
    base_amount: Option<i64>,
    memo: Option<String>,
}

impl Line {
    /// A line of `amount` on `account`: positive, in minor units of the line's currency.
    pub fn new(account: impl Into<AccountRef>, amount: i64) -> Self {
        Self { account: account.into(), amount, party: None, currency: None, base_amount: None, memo: None }
    }

    /// The customer, user or supplier this line is for. Needed on accounts that require a party, refused on those that
    /// take none.
    pub fn party(mut self, party: &(impl AsReference + ?Sized)) -> Self {
        self.party = Some(party.as_reference());
        self
    }

    /// The currency of the amount. Without it, the ledger's base currency.
    pub fn currency(mut self, code: impl Into<String>) -> Self {
        self.currency = Some(code.into());
        self
    }

    /// What the amount is worth in the base currency: needed for a line in another currency. Not negative, in minor units.
    /// You convert; the ledger does no decimal math.
    ///
    /// A line that takes a holding out (a sale, a payment, a settled receivable) carries the value it has in the books, not
    /// today's: the `base_amount` of [`Accounting::balance`](crate::Accounting::balance) for all of it, or its share. Today's
    /// value goes on the other side, and the difference is an exchange gain or loss. Otherwise the gain never reaches the
    /// result.
    pub fn base_amount(mut self, base_amount: i64) -> Self {
        self.base_amount = Some(base_amount);
        self
    }

    /// Text of this line. No personal data: it can never be erased.
    pub fn memo(mut self, memo: impl Into<String>) -> Self {
        self.memo = Some(memo.into());
        self
    }
}

impl<A: Into<AccountRef>> From<(A, i64)> for Line {
    fn from((account, amount): (A, i64)) -> Self {
        Self::new(account, amount)
    }
}

/// A line as written: an account goes up (`increase`) or down by `amount`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftLine {
    pub(crate) account: AccountRef,
    pub(crate) increase: bool,
    pub(crate) amount: i64,
    pub(crate) party: Option<Reference>,
    pub(crate) currency: Option<String>,
    pub(crate) base_amount: Option<i64>,
    pub(crate) memo: Option<String>,
}

/// A declared exchange gain or loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExchangeResult {
    pub(crate) currency: String,
    /// Signed, on the exchange account: a loss is a debit, > 0.
    pub(crate) base_amount: i64,
}

/// An entry before it is posted: one business event, written as lines. Each line says an account's balance goes up
/// (increase) or down (decrease); the ledger knows each account's type and turns that into debits and credits.
///
/// ```
/// use general_ledger::{EntryDraft, Line, Reference};
/// use jiff::civil::date;
///
/// let (invoice, customer) = (Reference::new("invoice", 42), Reference::new("customer", 7));
/// let draft = EntryDraft::new(&invoice, "issue", date(2026, 3, 10), "Invoice 42")?
///     .increase(Line::new("1200", 11_000).party(&customer))? // receivable up
///     .increase(("4000", 10_000))?                           // sales up
///     .increase(("2300", 1_000))?;                           // tax payable up
/// # Ok::<(), general_ledger::Error>(())
/// ```
///
/// Amounts are positive integers in minor units. A line in another currency gives the currency and what the amount is
/// worth in the ledger's base currency: `Line::new("1150", 100_000_000).currency("USDT").base_amount(10_000)` is 100 USDT
/// worth $100.00. An entry that exchanges currencies gets its exchange rows added for you.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryDraft {
    source: Reference,
    purpose: String,
    date: Date,
    description: String,
    lines: Vec<DraftLine>,
    exchange_results: Vec<ExchangeResult>,
    actor: Option<Reference>,
    meta: Option<Value>,
    adjusting: bool,
    restates: Vec<String>,
}

impl EntryDraft {
    /// - `source`: the saved document that causes this entry (the payment, not the invoice it pays), or anything with a
    ///   lasting key of its own: a webhook event, a chain transaction, a batch run. Its key has at most 128 characters.
    /// - `purpose`: which posting of that document this is ("issue", "cogs", "receive"...); ledger, source and purpose are
    ///   the idempotency key.
    /// - `date`: the accounting date. Not part of the key or of what makes two postings the same: a recurring event with
    ///   the same lines needs the occurrence in its source or purpose ("fee-2026-02"), or it replays the first one.
    pub fn new(
        source: &(impl AsReference + ?Sized),
        purpose: impl Into<String>,
        date: Date,
        description: impl Into<String>,
    ) -> Result<Self> {
        let purpose = purpose.into();
        if is_hold_purpose(&purpose) {
            return Err(Error::InvalidArgument(format!(
                "Purpose {purpose} is reserved for holds; use Accounting::holds() or another purpose."
            )));
        }
        Self::build(source.as_reference(), purpose, date, description.into(), Vec::new())
    }

    /// The drafts holds are made of, under their reserved purposes. `restates`: see [`Self::restated_accounts`].
    pub(crate) fn for_hold(
        source: Reference,
        purpose: &'static str,
        date: Date,
        description: String,
        restates: Vec<String>,
    ) -> Result<Self> {
        Self::build(source, purpose.into(), date, description, restates)
    }

    fn build(
        source: Reference,
        purpose: String,
        date: Date,
        description: String,
        restates: Vec<String>,
    ) -> Result<Self> {
        if source.kind.is_empty() || source.id.is_empty() || purpose.is_empty() {
            return Err(Error::InvalidArgument("An entry needs a source type, source id and purpose.".into()));
        }
        if [REVERSAL_SOURCE, FISCAL_YEAR_SOURCE, REVALUATION_SOURCE].contains(&source.kind.as_str()) {
            return Err(Error::InvalidArgument(format!(
                "Source type {} is reserved for entries the package builds itself.",
                source.kind
            )));
        }
        text::assert_storable(&source.kind, "An entry's source type", Some(100))?;
        text::assert_storable(&source.id, "An entry's source id", Some(128))?;
        text::assert_storable(&purpose, "An entry's purpose", Some(64))?;
        text::assert_storable(&description, "An entry's description", None)?;
        Ok(Self {
            source,
            purpose,
            date: dates::storable(date)?,
            description,
            lines: Vec::new(),
            exchange_results: Vec::new(),
            actor: None,
            meta: None,
            adjusting: false,
            restates,
        })
    }

    /// The account's balance goes up by the line's amount.
    pub fn increase(self, line: impl Into<Line>) -> Result<Self> {
        self.add(true, line.into())
    }

    /// The account's balance goes down by the line's amount.
    pub fn decrease(self, line: impl Into<Line>) -> Result<Self> {
        self.add(false, line.into())
    }

    fn add(mut self, increase: bool, line: Line) -> Result<Self> {
        if line.amount <= 0 {
            return Err(Error::InvalidArgument(format!(
                "amount must be a positive integer in minor units (got {}); increase() and decrease() set the direction.",
                line.amount
            )));
        }
        if let Some(base) = line.base_amount.filter(|base| *base < 0) {
            return Err(Error::InvalidArgument(format!(
                "base_amount is given unsigned; increase()/decrease() give it its direction (got {base})."
            )));
        }
        if let Some(party) = &line.party {
            party.assert_party()?;
        }
        text::assert_storable(&line.account.code, "An entry's account code", None)?;
        if let Some(currency) = &line.currency {
            assert_currency(currency)?;
        }
        if let Some(memo) = &line.memo {
            text::assert_storable(memo, "An entry's memo", None)?;
        }
        let Line { account, amount, party, currency, base_amount, memo } = line;
        self.lines.push(DraftLine { account, increase, amount, party, currency, base_amount, memo });
        Ok(self)
    }

    /// A line for a party as it is stored: what a hold gives back goes to the very balance it came from, whatever the rules
    /// for a new party say by now.
    pub(crate) fn increase_stored(
        mut self,
        account: &Account,
        amount: i64,
        party: Option<Reference>,
        currency: &str,
        base_amount: Option<i64>,
        memo: &str,
    ) -> Self {
        self.lines.push(DraftLine {
            account: account.into(),
            increase: true,
            amount,
            party,
            currency: Some(currency.into()),
            base_amount,
            memo: Some(memo.into()),
        });
        self
    }

    /// A realized exchange gain in `currency`: base amount only, nothing of `currency` moves. E.g. a 100 USDT receivable
    /// booked at $100 and paid when worth $110: `.exchange_gain("USDT", 1_000)`.
    pub fn exchange_gain(self, currency: impl Into<String>, base_amount: i64) -> Result<Self> {
        self.exchange_result(currency.into(), base_amount, true)
    }

    /// A realized exchange loss in `currency` (see [`exchange_gain`](Self::exchange_gain)).
    pub fn exchange_loss(self, currency: impl Into<String>, base_amount: i64) -> Result<Self> {
        self.exchange_result(currency.into(), base_amount, false)
    }

    fn exchange_result(mut self, currency: String, base_amount: i64, gain: bool) -> Result<Self> {
        assert_currency(&currency)?;
        if base_amount <= 0 {
            let (this, what, other) =
                if gain { ("gain", "loss", "exchange_loss") } else { ("loss", "gain", "exchange_gain") };
            return Err(Error::InvalidArgument(format!(
                "exchange_{this}() takes a positive base amount (got {base_amount}); record a {what} with {other}()."
            )));
        }
        let base_amount = if gain { -base_amount } else { base_amount };
        self.exchange_results.push(ExchangeResult { currency, base_amount });
        Ok(self)
    }

    /// An adjusting entry: allowed into a soft-closed period (accruals, audit adjustments). A privilege, not a workaround
    /// for [`Error::PeriodClosed`]: authorize who may do it in your application.
    pub fn as_adjusting_entry(mut self) -> Self {
        self.adjusting = true;
        self
    }

    /// Who posts it. Stored with the entry, not part of what makes two postings the same.
    pub fn by(mut self, actor: &(impl AsReference + ?Sized)) -> Result<Self> {
        let actor = actor.as_reference();
        actor.assert_storable("An actor")?;
        self.actor = Some(actor);
        Ok(self)
    }

    /// Data of your own: a JSON object, at most 127 levels deep. Keep it small: every
    /// read of the entry loads it. Not part of what makes two postings the same. No personal
    /// data: it can never be erased.
    pub fn meta(mut self, meta: Value) -> Result<Self> {
        json::assert_meta(&meta, "An entry's meta")?;
        self.meta = Some(meta);
        Ok(self)
    }

    /// The document that causes the entry.
    pub fn source(&self) -> &Reference {
        &self.source
    }

    /// Which posting of that document it is.
    pub fn purpose(&self) -> &str {
        &self.purpose
    }

    /// The accounting date.
    pub fn date(&self) -> Date {
        self.date
    }

    /// What happened.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether it is an adjusting entry.
    pub fn is_adjusting_entry(&self) -> bool {
        self.adjusting
    }

    /// Who posts it.
    pub fn actor(&self) -> Option<&Reference> {
        self.actor.as_ref()
    }

    /// Its data.
    pub fn meta_data(&self) -> Option<&Value> {
        self.meta.as_ref()
    }

    pub(crate) fn lines(&self) -> &[DraftLine] {
        &self.lines
    }

    pub(crate) fn exchange_results(&self) -> &[ExchangeResult] {
        &self.exchange_results
    }

    /// Codes of the accounts where this draft only moves a hold's own money out, or back: it must pass there whatever
    /// happened to the account or to the amount's value since (archived, revalued past `max_line_amount`), or the money
    /// stays locked.
    pub(crate) fn restated_accounts(&self) -> &[String] {
        &self.restates
    }

    /// What makes two postings "the same": direction, account, currency, amount, base amount (foreign lines only), party,
    /// the exchange results and whether it is an adjusting entry; order-insensitive. Date, description, memo, meta and the
    /// actor are left out, so a retry after midnight, with reworded text or by another worker or user is still a retry
    /// (the entry keeps what its first posting recorded).
    pub(crate) fn fingerprint(&self, base_currency: &str) -> String {
        // JSON-encoded parts: no field value can imitate a separator.
        let mut parts: Vec<String> = self
            .lines
            .iter()
            .map(|l| {
                let currency = l.currency.as_deref().unwrap_or(base_currency);
                let base = l.base_amount.filter(|_| currency != base_currency);
                format!(
                    "[{},{},{},{},{},{},{}]",
                    if l.increase { "\"+\"" } else { "\"-\"" },
                    json::string(&l.account.code),
                    json::string(currency),
                    l.amount,
                    base.map_or_else(|| "null".into(), |b| b.to_string()),
                    json::opt_string(l.party.as_ref().map(|p| p.kind.as_str())),
                    json::opt_string(l.party.as_ref().map(|p| p.id.as_str())),
                )
            })
            .collect();
        parts.extend(
            self.exchange_results.iter().map(|r| format!("[\"x\",{},{}]", json::string(&r.currency), r.base_amount)),
        );
        json::fingerprint(&format!("\"v3\",{}", self.adjusting), parts)
    }
}

/// A currency code is checked here, not by the lookup alone: the ledger compares codes exactly.
fn assert_currency(code: &str) -> Result<()> {
    text::assert_storable(code, "An entry's currency", None)?;
    ledger::assert_currency_code(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn draft() -> EntryDraft {
        EntryDraft::new(&Reference::new("s", 1), "p", date(2026, 3, 10), "x").unwrap()
    }

    /// The hashes are what EntryDraft::fingerprint() of the PHP package gives for the same lines.
    #[test]
    fn fingerprints_are_those_of_the_php_package() {
        let sale = draft().increase(("1100", 10_000)).unwrap().increase(("4000", 10_000)).unwrap();
        assert_eq!("e885b10be4f120e308caa0907dfebc0933941ff54fe7d5bbbe05b3118b43299e", sale.fingerprint("USD"));

        let party = Reference::new("App\\Models/کاربر", "é\"\\/😀\n\u{2028}\x7f\x01");
        let everything = draft()
            .increase(Line::new("1200", i64::MAX).party(&party).currency("USDT").base_amount(0).memo("memo"))
            .and_then(|d| d.decrease(Line::new("4000", 5).currency("USD").base_amount(5)))
            .and_then(|d| d.increase(Line::new("9", 5).currency("EUR").base_amount(7)))
            .and_then(|d| d.decrease(Line::new("9", 5).currency("EUR").base_amount(7)))
            .and_then(|d| d.exchange_gain("USDT", 12))
            .and_then(|d| d.exchange_loss("EUR", 3))
            .unwrap()
            .as_adjusting_entry();
        assert_eq!("e1e6f113a1971e935a5d9f2e8ab6bae7c9e709d8ed4ee0cb6dcf281ea06b1fdf", everything.fingerprint("USD"));
    }

    #[test]
    fn a_field_cannot_imitate_another_line_in_the_fingerprint() {
        let to = |id: &str| Line::new("1100", 100).party(&Reference::new("customer", id));
        let a = draft().increase(to("7")).unwrap().decrease(("1200", 100)).unwrap();
        let b = draft().increase(to("7\x1e-\x1f1200\x1fUSD\x1f100\x1f\x1f\x1f")).unwrap();

        assert_ne!(a.fingerprint("USD"), b.fingerprint("USD"));
    }
}
