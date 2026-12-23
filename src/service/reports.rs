//! Balances, trial balance, income statement and account statements.

use std::collections::{HashMap, VecDeque};

use futures_util::Stream;
use futures_util::stream::try_unfold;
use jiff::civil::Date;

use super::accounting::Accounting;
use crate::db::balances::{self, Parties, Per, Scope, Totals};
use crate::db::reports::{self, Counters, Movement, Movements};
use crate::db::{Conn, currencies, ledgers};
use crate::domain::account::Account;
use crate::domain::ledger::{Ledger, assert_currency_code};
use crate::domain::reference::Reference;
use crate::domain::report::{Balance, IncomeStatement, StatementLine, TrialBalance, TrialBalanceRow};
use crate::domain::resolve::unknown_currency;
use crate::domain::{dates, ints};
use crate::error::{Error, Result};

/// What a statement shows. The default: every party, one line per entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatementOptions {
    /// Only this party's rows.
    pub party: Option<Reference>,
    /// Amounts in this currency's units, and only its rows. `None` is the account's fixed currency when it has one, so the
    /// last running balance is what [`Accounting::balance`] gives; on an account without one, base amounts across
    /// currencies, as [`Accounting::base_balance`].
    pub currency: Option<String>,
    /// One line per line as written (per side, currency, party and memo) instead of one per entry.
    pub detailed: bool,
}

/// An account's statement: what to read, not what was read. [`lines`](Statement::lines) reads it, as often as you like.
#[derive(Debug, Clone)]
pub struct Statement {
    account: Account,
    from: Date,
    to: Date,
    party: Option<Reference>,
    currency: Option<String>,
    detailed: bool,
}

impl Accounting {
    /// An account's balance in one currency (default: its fixed currency, else the ledger's base currency): how much it
    /// holds, and those rows' value in the base currency. Natural sign: positive when the account holds what it normally
    /// holds.
    ///
    /// Without `as_of`, future-dated entries count too: give the ledger's today for what is there today. Without `party`,
    /// all parties and the rows without one count together.
    pub async fn balance(
        &self,
        conn: impl Into<Conn<'_>>,
        account: &Account,
        as_of: Option<Date>,
        party: Option<&Reference>,
        currency: Option<&str>,
    ) -> Result<Balance> {
        let mut conn = conn.into();
        if let Some(code) = currency {
            // A typo is refused, not read as an empty balance.
            assert_defined(&mut conn, code).await?;
        }
        balance(&mut conn, account, as_of, party, currency).await
    }

    /// Every currency an account holds a balance in (units or value), one [`Balance`] each, by currency code. Same
    /// `as_of` and `party` as [`balance`](Accounting::balance).
    pub async fn balances(
        &self,
        conn: impl Into<Conn<'_>>,
        account: &Account,
        as_of: Option<Date>,
        party: Option<&Reference>,
    ) -> Result<Vec<Balance>> {
        let scope = scope(account, as_of, party, None)?;
        balances::sums(&mut conn.into(), &scope, Per::Currency)
            .await?
            .into_iter()
            .filter(|(_, sum)| *sum != Totals::default())
            .map(|(currency, sum)| natural(account, currency, sum))
            .collect()
    }

    /// An account's value in the base currency, across every currency it holds. Natural sign. Same `as_of` and `party` as
    /// [`balance`](Accounting::balance).
    pub async fn base_balance(
        &self,
        conn: impl Into<Conn<'_>>,
        account: &Account,
        as_of: Option<Date>,
        party: Option<&Reference>,
    ) -> Result<i64> {
        base_balance(&mut conn.into(), account, as_of, party).await
    }

    /// Every account with a balance at the end of `as_of` (default: all time, future-dated rows included), by code, in
    /// the base currency.
    pub async fn trial_balance(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        as_of: Option<Date>,
    ) -> Result<TrialBalance> {
        let mut conn = conn.into();
        let scope = Scope {
            ledger_id: &ledger.id,
            as_of: as_of.map(dates::storable).transpose()?,
            account_id: None,
            parties: Parties::All,
            currency: None,
        };
        let sums = balances::sums(&mut conn, &scope, Per::Account).await?;
        let accounts = reports::accounts(&mut conn, &ledger.id).await?;
        Ok(TrialBalance { rows: rows(accounts, |id| sums.get(id).map(|sum| sum.base)) })
    }

    /// Revenue and expense accounts from `from` to `to` (both included), by code, in the base currency, without the
    /// year-end closing entries: with them a closed year would show zero.
    pub async fn income_statement(
        &self,
        conn: impl Into<Conn<'_>>,
        ledger: &Ledger,
        from: Date,
        to: Date,
    ) -> Result<IncomeStatement> {
        let mut conn = conn.into();
        let (from, to) = range(from, to)?;
        let sums = reports::income(&mut conn, &ledger.id, from, to).await?;
        let accounts = reports::accounts(&mut conn, &ledger.id).await?;
        Ok(IncomeStatement { rows: rows(accounts, |id| sums.get(id).copied()) })
    }

    /// An account's movements from `from` to `to` (both included) with a running balance, oldest first. It refuses what
    /// cannot be read; [`Statement::lines`] then reads the rows.
    ///
    /// One line per entry by default, so an invoice with 20 revenue lines shows once, with the accounts on the other side
    /// of the entry as counter-accounts. An entry that nets to zero on the account (in the statement's amounts) is left
    /// out: in base amounts, that includes a conversion between two currencies within the account.
    pub async fn statement(
        &self,
        conn: impl Into<Conn<'_>>,
        account: &Account,
        from: Date,
        to: Date,
        options: StatementOptions,
    ) -> Result<Statement> {
        if let Some(code) = &options.currency {
            // A typo is refused, not read as an empty statement.
            assert_defined(&mut conn.into(), code).await?;
        }
        let (from, to) = range(from, to)?;
        assert_postable(account)?;
        if let Some(party) = &options.party {
            party.assert_storable("A party")?;
        }
        Ok(Statement {
            from,
            to,
            party: options.party,
            currency: options.currency.or_else(|| account.rules.fixed_currency.clone()),
            detailed: options.detailed,
            account: account.clone(),
        })
    }
}

impl Statement {
    /// Reads the lines as they are now, the opening balance included, in pages of 500.
    ///
    /// Memory stays flat, an entry committed mid-stream is never shown twice, and each page continues along the index, so
    /// it costs the same however deep in the range it is (except within one entry: a detailed page reads the entry it
    /// continues again, so an entry of 100,000 lines is slow to page). Each page is its own read, so an entry committed
    /// mid-stream that sorts at or before the last row streamed is left out, and the last running balance then differs from
    /// [`Accounting::balance`]: a backdated one, and also one dated on that row's date whose id (a ULID made before it
    /// committed) sorts below it. For one consistent statement, read it inside a REPEATABLE READ transaction (on
    /// PostgreSQL its snapshot holds back vacuum while it is open: keep long exports to a replica or to short date ranges).
    ///
    /// ```
    /// # async fn print(
    /// #     statement: &general_ledger::Statement,
    /// #     conn: &mut sqlx::SqliteConnection,
    /// # ) -> general_ledger::Result<()> {
    /// use futures_util::TryStreamExt as _;
    ///
    /// let mut lines = std::pin::pin!(statement.lines(conn));
    /// while let Some(line) = lines.try_next().await? {
    ///     println!("{} {} {}", line.date, line.description, line.balance);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn lines<'a>(
        &'a self,
        conn: impl Into<Conn<'a>>,
    ) -> impl Stream<Item = Result<StatementLine>> + Send + 'a {
        let reader = Reader {
            statement: self,
            conn: conn.into(),
            running: None,
            page: VecDeque::new(),
            counters: HashMap::new(),
            last: None,
            finished: false,
        };
        try_unfold(reader, |mut reader| async move { Ok(reader.next().await?.map(|line| (line, reader))) })
    }

    /// The balance before the first day.
    async fn opening(&self, conn: &mut Conn<'_>) -> Result<i64> {
        // Nothing is dated before 0001-01-01.
        let Some(before) = self.from.yesterday().ok().filter(|day| dates::storable(*day).is_ok()) else {
            return Ok(0);
        };
        let party = self.party.as_ref();
        match self.currency.as_deref() {
            None => base_balance(conn, &self.account, Some(before), party).await,
            Some(code) => Ok(balance(conn, &self.account, Some(before), party, Some(code)).await?.amount),
        }
    }
}

/// A statement while it is read.
struct Reader<'a> {
    statement: &'a Statement,
    conn: Conn<'a>,
    /// `None` until the first page is asked for: read when the rows are, so a backdated entry committed since the
    /// statement was made is in both or in neither.
    running: Option<i64>,
    page: VecDeque<Movement>,
    counters: HashMap<String, Counters>,
    /// Where the next page continues.
    last: Option<Movement>,
    finished: bool,
}

impl Reader<'_> {
    async fn next(&mut self) -> Result<Option<StatementLine>> {
        let mut running = match self.running {
            Some(running) => running,
            None => self.statement.opening(&mut self.conn).await?,
        };
        loop {
            let Some(movement) = self.page.pop_front() else {
                self.running = Some(running);
                if self.finished {
                    return Ok(None);
                }
                self.read_page().await?;
                continue;
            };
            if movement.net == 0 && movement.line.is_none() {
                continue;
            }
            running = ints::add(running, self.statement.account.natural(movement.net)?)?;
            self.running = Some(running);
            return self.line(movement, running).map(Some);
        }
    }

    async fn read_page(&mut self) -> Result<()> {
        let statement = self.statement;
        let movements = Movements {
            account_id: &statement.account.id,
            from: statement.from,
            to: statement.to,
            parties: parties(statement.party.as_ref()),
            currency: statement.currency.as_deref(),
            detailed: statement.detailed,
        };
        let page = reports::page(&mut self.conn, &movements, self.last.as_ref()).await?;
        self.finished = page.len() < reports::PAGE;
        if let Some(last) = page.last() {
            self.last = Some(last.clone());
        }
        // A detailed page has an entry's lines next to each other.
        let mut entry_ids: Vec<String> = page.iter().map(|movement| movement.entry_id.clone()).collect();
        entry_ids.dedup();
        self.counters = reports::counter_accounts(&mut self.conn, &statement.account.id, &entry_ids).await?;
        self.page = page.into();
        Ok(())
    }

    fn line(&self, movement: Movement, balance: i64) -> Result<StatementLine> {
        // The other side of the entry: that of a detailed line's own side (its net can be 0 in units), else of the net's.
        let is_debit = movement.line.map_or(movement.net >= 0, |(_, is_debit)| is_debit);
        let counters = self.counters.get(&movement.entry_id);
        Ok(StatementLine {
            date: movement.date,
            number: movement.number,
            description: movement.description,
            counter_accounts: counters
                .map(|sides| if is_debit { &sides.credit } else { &sides.debit })
                .cloned()
                .unwrap_or_default(),
            memo: movement.memo,
            debit: movement.net.max(0),
            credit: if movement.net < 0 { ints::neg(movement.net)? } else { 0 },
            balance,
            currency: self.statement.currency.clone(),
            entry_id: movement.entry_id,
        })
    }
}

async fn balance(
    conn: &mut Conn<'_>,
    account: &Account,
    as_of: Option<Date>,
    party: Option<&Reference>,
    currency: Option<&str>,
) -> Result<Balance> {
    // Refused before anything is read.
    scope(account, as_of, party, None)?;
    let currency = match currency.or(account.rules.fixed_currency.as_deref()) {
        Some(code) => code.to_owned(),
        None => base_currency(conn, &account.ledger_id).await?,
    };
    // Units and base from the same statements, so they describe one moment.
    let scope = scope(account, as_of, party, Some(&currency))?;
    let sum = balances::sums(conn, &scope, Per::Account).await?.remove(&account.id).unwrap_or_default();
    natural(account, currency, sum)
}

async fn assert_defined(conn: &mut Conn<'_>, code: &str) -> Result<()> {
    assert_currency_code(code)?;
    if currencies::find(conn, code).await?.is_none() {
        return Err(unknown_currency(code));
    }
    Ok(())
}

async fn base_currency(conn: &mut Conn<'_>, ledger_id: &str) -> Result<String> {
    match ledgers::find(conn, ledger_id).await? {
        Some(ledger) => Ok(ledger.base_currency),
        None => Err(Error::LedgerNotFound(format!("Ledger {ledger_id} does not exist; it may have been purged."))),
    }
}

async fn base_balance(
    conn: &mut Conn<'_>,
    account: &Account,
    as_of: Option<Date>,
    party: Option<&Reference>,
) -> Result<i64> {
    let scope = scope(account, as_of, party, None)?;
    let sum = balances::sums(conn, &scope, Per::Account).await?.remove(&account.id).unwrap_or_default();
    account.natural(sum.base)
}

fn natural(account: &Account, currency: String, sum: Totals) -> Result<Balance> {
    Ok(Balance { currency, amount: account.natural(sum.units)?, base_amount: account.natural(sum.base)? })
}

fn scope<'a>(
    account: &'a Account,
    as_of: Option<Date>,
    party: Option<&'a Reference>,
    currency: Option<&'a str>,
) -> Result<Scope<'a>> {
    assert_postable(account)?;
    if let Some(party) = party {
        party.assert_storable("A party")?;
    }
    Ok(Scope {
        ledger_id: &account.ledger_id,
        as_of: as_of.map(dates::storable).transpose()?,
        account_id: Some(&account.id),
        parties: parties(party),
        currency,
    })
}

fn parties(party: Option<&Reference>) -> Parties<'_> {
    party.map_or(Parties::All, Parties::One)
}

/// A group account holds no rows: its balance would be a silent zero, not a total.
fn assert_postable(account: &Account) -> Result<()> {
    if account.rules.is_postable {
        return Ok(());
    }
    Err(Error::InvalidArgument(format!(
        "Account {} is a group account and holds no rows; reports do not roll up into it: sum its postable descendants.",
        account.code
    )))
}

/// A swapped range is refused, not read as an empty report.
fn range(from: Date, to: Date) -> Result<(Date, Date)> {
    let (from, to) = (dates::storable(from)?, dates::storable(to)?);
    if from > to {
        return Err(Error::InvalidArgument(format!("Date range starts after it ends ({from} > {to}).")));
    }
    Ok((from, to))
}

/// The accounts, as they come, that have a sum other than zero.
fn rows(accounts: Vec<TrialBalanceRow>, net: impl Fn(&str) -> Option<i64>) -> Vec<TrialBalanceRow> {
    accounts
        .into_iter()
        .filter_map(|account| {
            let net = net(&account.account_id).filter(|net| *net != 0)?;
            Some(TrialBalanceRow { net, ..account })
        })
        .collect()
}
