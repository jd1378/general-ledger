//! Holds on top of posting: ordinary entries, nothing is pending outside the books.

use super::accounting::Accounting;
use super::accounts::find_account;
use super::reports::natural;
use crate::db::accounts::{self, Lock};
use crate::db::balances::{self, Parties, Per, Scope};
use crate::db::{Conn, entries, ledgers};
use crate::domain::account::Account;
use crate::domain::draft::{AccountRef, EntryDraft};
use crate::domain::entry::{Entry, HOLD_END_PURPOSE, HOLD_PURPOSE, Transfer};
use crate::domain::hold::{self, Held, HoldStatus, NewHold};
use crate::domain::ledger::Ledger;
use crate::domain::reference::{AsReference, Reference};
use crate::domain::{ints, text};
use crate::error::{Error, Result};

fn refuse<T>(message: String) -> Result<T> {
    Err(Error::InvalidEntry(message))
}

/// Sets money aside before it leaves (a withdrawal request), then either sends it ([`settle`](Self::settle)) or gives it
/// back ([`release`](Self::release)). See [`Accounting::holds`].
#[derive(Debug, Clone, Copy)]
pub struct Holds<'a> {
    accounting: &'a Accounting,
    ledger: &'a Ledger,
}

impl Accounting {
    /// Holds in this ledger: money set aside for a document (a withdrawal request) until it is sent or given back.
    ///
    /// ```no_run
    /// # async fn example(
    /// #     accounting: general_ledger::Accounting,
    /// #     ledger: general_ledger::Ledger,
    /// #     conn: &mut sqlx::PgConnection,
    /// # ) -> general_ledger::Result<()> {
    /// use general_ledger::{NewHold, Reference};
    ///
    /// let (withdrawal, user) = (Reference::new("withdrawal", 42), Reference::new("user", 7));
    /// let holds = accounting.holds(&ledger);
    ///
    /// // Requested: 70 USDT move aside, at what they carry on the user's balance. Refused beyond what the user has.
    /// let hold = NewHold::new("2150", "2160", 70_000_000).party(&user).currency("USDT").base_amount(7_000);
    /// holds.place(&mut *conn, &withdrawal, &hold).await?;
    ///
    /// // Sent: out of the held account and out of the wallet, at what the wallet carries them at.
    /// holds.settle(&mut *conn, &withdrawal, "1150", Some(6_650), None, None).await?;
    /// // Or cancelled, back to the user: holds.release(&mut *conn, &withdrawal, None, None).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// - A hold ends exactly once: settle and release share one idempotency key, so the database refuses the second outcome
    ///   even when two requests race. A retry of the same outcome with the same values returns its entry.
    /// - On the held account the party is the held document, so every hold is a balance of its own: a revaluation re-measures
    ///   each apart, and an outcome takes that balance whole, whatever revaluations it went through. The document's key has
    ///   therefore at most 64 characters and its type no `:`.
    /// - Post nothing else under a held document on the held account: an outcome is refused unless the balance there is
    ///   exactly the hold's units, with nothing in another currency. If you must, lock the document's row in the transaction
    ///   of that posting and of every outcome.
    /// - A hold's entries are never reversed. Cancel with [`release`](Holds::release). A payout that failed after
    ///   [`settle`](Holds::settle) is an event of its own: post it as an ordinary entry (the units back into the paying
    ///   account and onto the user's balance), and place a new hold on a new document to try again.
    /// - Every entry of a hold is dated today in the ledger's timezone. An outcome is dated on the day of the placement if
    ///   that is later, as when the clock of this host is behind.
    pub fn holds<'a>(&'a self, ledger: &'a Ledger) -> Holds<'a> {
        Holds { accounting: self, ledger }
    }
}

impl Holds<'_> {
    /// Sets money aside for the document `source`. A retry while the hold stands returns the placement; once it has ended,
    /// the document holds no money again.
    pub async fn place(
        &self,
        conn: impl Into<Conn<'_>>,
        source: &(impl AsReference + ?Sized),
        hold: &NewHold,
    ) -> Result<Entry> {
        let mut conn = conn.into();
        let source = source.as_reference();
        let from = self.own_account(&mut conn, &hold.from).await?;
        let held_in = self.own_account(&mut conn, &hold.held_in).await?;
        let Some((from, held_in)) = from.zip(held_in) else {
            return refuse("A hold moves money between accounts of its own ledger.".into());
        };
        let draft = hold.draft(&source, &from, &held_in, self.accounting.today(self.ledger)?)?;
        let placed = self.accounting.post(&mut conn, self.ledger, &draft).await?;
        // A replay must not report money as held when it no longer is: the key stays taken, so a document holds money at most
        // once.
        if !placed.was_recently_created && self.find_status(&mut conn, &source).await? == Some(HoldStatus::Ended) {
            return refuse(
                "The hold of this document was already placed and is ended; a document holds money once.".into(),
            );
        }
        Ok(placed)
    }

    /// The held money left the business: it comes out of the held account and out of `paid_from` (the hot wallet).
    ///
    /// The held account leaves at the hold's carrying value, its whole balance there. A hold in another currency needs
    /// `paid_base_amount`: what the units paid carry on `paid_from` under your cost formula. That is its own carrying value,
    /// which an entry of a hold, never reversed, could not correct later. The difference to the hold's carrying value is
    /// posted as an exchange gain or loss in the same entry. Keep the value with the document: a retry passes the same one.
    ///
    /// `description` replaces "Hold settled". `actor` is who approved it.
    pub async fn settle(
        &self,
        conn: impl Into<Conn<'_>>,
        source: &(impl AsReference + ?Sized),
        paid_from: impl Into<AccountRef>,
        paid_base_amount: Option<i64>,
        description: Option<&str>,
        actor: Option<&Reference>,
    ) -> Result<Entry> {
        let (mut conn, paid_from) = (conn.into(), paid_from.into());
        if paid_from.ledger_id.is_none() {
            find_account(&mut conn, self.ledger, &paid_from.code).await?;
        }
        self.end(&mut conn, &source.as_reference(), |held, ledger| {
            held.settle(paid_from, paid_base_amount, self.accounting.today(ledger)?, description, actor)
        })
        .await
    }

    /// The hold is cancelled: the money goes back where it came from, at the hold's carrying value.
    ///
    /// `description` replaces "Hold released". `actor` is who cancelled it.
    pub async fn release(
        &self,
        conn: impl Into<Conn<'_>>,
        source: &(impl AsReference + ?Sized),
        description: Option<&str>,
        actor: Option<&Reference>,
    ) -> Result<Entry> {
        self.end(&mut conn.into(), &source.as_reference(), |held, ledger| {
            held.release(self.accounting.today(ledger)?, description, actor)
        })
        .await
    }

    /// Where the hold of this document stands, or `None` when none was placed.
    pub async fn status(
        &self,
        conn: impl Into<Conn<'_>>,
        source: &(impl AsReference + ?Sized),
    ) -> Result<Option<HoldStatus>> {
        self.find_status(&mut conn.into(), &source.as_reference()).await
    }

    async fn find_status(&self, conn: &mut Conn<'_>, source: &Reference) -> Result<Option<HoldStatus>> {
        assert_document(source)?;
        if entries::find_by_key(conn, &self.ledger.id, source, HOLD_PURPOSE).await?.is_none() {
            return Ok(None);
        }
        let end = entries::find_by_key(conn, &self.ledger.id, source, HOLD_END_PURPOSE).await?;
        Ok(Some(if end.is_none() { HoldStatus::Held } else { HoldStatus::Ended }))
    }

    /// `None` for an account that was loaded from another ledger.
    async fn own_account(&self, conn: &mut Conn<'_>, account: &AccountRef) -> Result<Option<Account>> {
        if account.ledger_id.as_ref().is_some_and(|id| *id != self.ledger.id) {
            return Ok(None);
        }
        find_account(conn, self.ledger, &account.code).await.map(Some)
    }

    async fn end(
        &self,
        conn: &mut Conn<'_>,
        source: &Reference,
        outcome: impl FnOnce(&Held, &Ledger) -> Result<EntryDraft>,
    ) -> Result<Entry> {
        let mut tx = conn.begin().await?;
        let result = self.end_in(&mut tx.conn(), source, outcome).await;
        tx.end(result).await
    }

    async fn end_in(
        &self,
        conn: &mut Conn<'_>,
        source: &Reference,
        outcome: impl FnOnce(&Held, &Ledger) -> Result<EntryDraft>,
    ) -> Result<Entry> {
        // The lock order of posting: the ledger (shared), then the placement.
        let ledger = &ledgers::lock_shared(conn, &self.ledger.id).await?;
        let held = held(conn, ledger, source).await?;
        match self.accounting.post(&mut *conn, ledger, &outcome(&held, ledger)?).await {
            Err(Error::IdempotencyConflict(_)) => {
                let ended = entries::find_by_key(conn, &ledger.id, source, HOLD_END_PURPOSE).await?;
                refuse(format!(
                    "This hold already ended ({}) with another outcome or other amounts; a hold ends exactly once, and a \
                     retry passes the values of the first call (keep paid_base_amount with the document).",
                    ended.map(|entry| entry.description).unwrap_or_default()
                ))
            }
            result => result,
        }
    }
}

fn assert_document(source: &Reference) -> Result<()> {
    text::assert_storable(&source.kind, "A held document's type", None)?;
    text::assert_storable(&source.id, "A held document's key", None)
}

/// The hold placed for the document, with its placement locked until the transaction ends: two outcomes take turns.
async fn held(conn: &mut Conn<'_>, ledger: &Ledger, source: &Reference) -> Result<Held> {
    assert_document(source)?;
    let Some(placement) = entries::lock_by_key(conn, &ledger.id, source, HOLD_PURPOSE).await? else {
        return refuse("No hold was placed for this document.".into());
    };
    // The balance below must include rows that committed while this waited for the lock: a stale snapshot would not.
    conn.assert_read_committed("Ending a hold").await?;
    let not_placed = |why: &str| refuse(format!("Entry {} was not placed by Holds::place(): {why}.", placement.id));
    let Ok([transfer]) = <[Transfer; 1]>::try_from(entries::transfers(conn, &placement.id).await?) else {
        return not_placed("a placement is one transfer");
    };
    // Liabilities: placing the hold debited where the money came from and credited the held account.
    let from = account(conn, &transfer.debit_account_id).await?;
    let held_in = account(conn, &transfer.credit_account_id).await?;
    if transfer.credit_party.as_ref() != Some(source) {
        return not_placed("the held side names the document as party");
    }
    let carried = carrying(conn, ledger, source, &held_in, &transfer).await?;
    Ok(Held {
        placed_on: placement.entry_date,
        source: source.clone(),
        from,
        party: transfer.debit_party,
        held_in,
        base_amount: (transfer.currency != ledger.base_currency).then_some(carried),
        currency: transfer.currency,
        amount: transfer.amount,
    })
}

async fn account(conn: &mut Conn<'_>, id: &str) -> Result<Account> {
    accounts::rules(conn, id, Lock::None).await?.ok_or(Error::Database(sqlx::Error::RowNotFound))
}

/// What the held units carry on the held account: the hold's whole balance there, over all dates.
async fn carrying(
    conn: &mut Conn<'_>,
    ledger: &Ledger,
    source: &Reference,
    held_in: &Account,
    placed: &Transfer,
) -> Result<i64> {
    if let Some(outcome) = entries::find_by_key(conn, &ledger.id, source, HOLD_END_PURPOSE).await? {
        // A retry of the outcome: the value that outcome used.
        let transfers = entries::transfers(conn, &outcome.id).await?;
        return ints::sum(transfers.iter().filter(|t| t.debit_account_id == held_in.id).map(|t| t.base_amount));
    }
    let scope = Scope {
        ledger_id: &ledger.id,
        as_of: None,
        account_id: Some(&held_in.id),
        parties: Parties::One(source),
        currency: None,
    };
    let sums = balances::scan(conn, &scope, Per::Currency).await?;
    let balances: Vec<_> =
        sums.into_iter().map(|(currency, sum)| natural(held_in, currency, sum)).collect::<Result<_>>()?;
    hold::carrying(held_in, &placed.currency, placed.amount, &balances)
}
