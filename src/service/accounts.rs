//! The chart of accounts.

use std::collections::{BTreeSet, HashSet};

use serde_json::Value;

use super::accounting::Accounting;
use super::ids::IDS;
use crate::db::accounts::{self, Lock};
use crate::db::{Conn, currencies, entries, ledgers};
use crate::domain::account::{Account, AccountRules, AccountType, PartyRule};
use crate::domain::json;
use crate::domain::ledger::Ledger;
use crate::domain::text;
use crate::error::{Error, Result};

/// How deep accounts nest.
const MAX_DEPTH: usize = 64;

/// An account of a chart to seed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct ChartAccount {
    code: String,
    name: String,
    account_type: AccountType,
    parent: Option<String>,
    rules: AccountRules,
    revaluable: bool,
}

impl ChartAccount {
    /// A postable account that takes every currency and no party. `code` is what postings name; it never changes.
    pub fn new(code: impl Into<String>, name: impl Into<String>, account_type: AccountType) -> Self {
        Self {
            code: code.into(),
            name: name.into(),
            account_type,
            parent: None,
            rules: AccountRules::default(),
            revaluable: false,
        }
    }

    /// The code of the group account above it, of the same type and earlier in the chart.
    pub fn parent(mut self, code: impl Into<String>) -> Self {
        self.parent = Some(code.into());
        self
    }

    /// A group (header) account: nothing posts to it.
    pub fn group(mut self) -> Self {
        self.rules.is_postable = false;
        self
    }

    /// Whether its rows name a party.
    pub fn parties(mut self, rule: PartyRule) -> Self {
        self.rules.parties = rule;
        self
    }

    /// Only rows in this currency.
    pub fn fixed_currency(mut self, code: impl Into<String>) -> Self {
        self.rules.fixed_currency = Some(code.into());
        self
    }

    /// Goes up on the opposite side of its type (accumulated depreciation, sales returns).
    pub fn contra(mut self) -> Self {
        self.rules.contra = true;
        self
    }

    /// Ordinary postings may not take its balance, per currency and party, below zero.
    pub fn never_negative(mut self) -> Self {
        self.rules.never_negative = true;
        self
    }

    /// Re-measured by a revaluation. Only assets and liabilities.
    pub fn revaluable(mut self) -> Self {
        self.revaluable = true;
        self
    }
}

/// What to change of an account. Ledger, code and type never change; open a new account for that.
///
/// The posting rules ([`AccountRules`]) are fixed once the account has a transfer, except that `never_negative` can still
/// be turned on: it then guards postings from there on.
#[derive(Debug, Clone, PartialEq, Default)]
#[must_use]
pub struct AccountChange {
    name: Option<String>,
    parent: Option<Option<String>>,
    is_postable: Option<bool>,
    parties: Option<PartyRule>,
    fixed_currency: Option<Option<String>>,
    contra: Option<bool>,
    never_negative: Option<bool>,
    revaluable: Option<bool>,
    archived: Option<bool>,
    meta: Option<Option<Value>>,
}

impl AccountChange {
    /// Changes nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Another name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Another group account above it (of the same ledger and type), or none.
    pub fn parent(mut self, parent: Option<&Account>) -> Self {
        self.parent = Some(parent.map(|p| p.id.clone()));
        self
    }

    /// A postable account, or a group.
    pub fn postable(mut self, is_postable: bool) -> Self {
        self.is_postable = Some(is_postable);
        self
    }

    /// Whether its rows name a party.
    pub fn parties(mut self, rule: PartyRule) -> Self {
        self.parties = Some(rule);
        self
    }

    /// Only rows in this currency, or in every one.
    pub fn fixed_currency(mut self, code: Option<&str>) -> Self {
        self.fixed_currency = Some(code.map(Into::into));
        self
    }

    /// Goes up on the opposite side of its type.
    pub fn contra(mut self, contra: bool) -> Self {
        self.contra = Some(contra);
        self
    }

    /// Ordinary postings may not take it below zero.
    pub fn never_negative(mut self, never_negative: bool) -> Self {
        self.never_negative = Some(never_negative);
        self
    }

    /// Re-measured by a revaluation.
    pub fn revaluable(mut self, revaluable: bool) -> Self {
        self.revaluable = Some(revaluable);
        self
    }

    /// Archives it (ordinary postings to it are refused, its history stays), or brings it back. One that is archived
    /// already keeps its time.
    pub fn archived(mut self, archived: bool) -> Self {
        self.archived = Some(archived);
        self
    }

    /// Data of your own: a JSON object, at most 127 levels deep.
    pub fn meta(mut self, meta: Option<Value>) -> Self {
        self.meta = Some(meta);
        self
    }

    fn apply(&self, stored: &Account, now: jiff::Timestamp) -> Account {
        let mut account = stored.clone();
        fn set<T: Clone>(new: &Option<T>, field: &mut T) {
            if let Some(value) = new {
                field.clone_from(value);
            }
        }
        set(&self.name, &mut account.name);
        set(&self.parent, &mut account.parent_id);
        set(&self.is_postable, &mut account.rules.is_postable);
        set(&self.parties, &mut account.rules.parties);
        set(&self.fixed_currency, &mut account.rules.fixed_currency);
        set(&self.contra, &mut account.rules.contra);
        set(&self.never_negative, &mut account.rules.never_negative);
        set(&self.revaluable, &mut account.revaluable);
        set(&self.meta, &mut account.meta);
        match self.archived {
            Some(true) => account.archived_at = account.archived_at.or(Some(now)),
            Some(false) => account.archived_at = None,
            None => {}
        }
        account
    }
}

fn is_same(stored: &Account, wanted: &Account) -> bool {
    // As stored: 1.0 in `meta` is written as 1.
    let meta = |account: &Account| account.meta.as_ref().map(json::encode_meta);
    meta(stored) == meta(wanted) && *stored == Account { meta: stored.meta.clone(), ..wanted.clone() }
}

fn invalid<T>(message: String) -> Result<T> {
    Err(Error::InvalidArgument(message))
}

/// Re-measuring revenue, expenses or equity would bring a closed year's result back.
fn assert_revaluable(account: &Account) -> Result<()> {
    if account.revaluable && !matches!(account.account_type, AccountType::Asset | AccountType::Liability) {
        return invalid(format!("Account {}: only asset and liability accounts are revaluable.", account.code));
    }
    Ok(())
}

/// The parent is a group account of the same ledger and type, not a descendant, and the tree stays at most 64 deep.
/// Ancestors are share-locked (as the PostgreSQL guard does): a concurrent move or postable flip of one waits for this
/// change, or this one for it.
async fn assert_valid_parent(conn: &mut Conn<'_>, account: &Account, exists: bool) -> Result<()> {
    let Some(parent_id) = &account.parent_id else {
        return Ok(());
    };
    let parent = match accounts::rules(conn, parent_id, Lock::Shared).await? {
        Some(parent) if parent.ledger_id == account.ledger_id => parent,
        _ => return invalid("An account's parent must be an account of the same ledger.".into()),
    };
    if parent.rules.is_postable {
        return invalid(format!("Parent {} must be a group account (is_postable = false).", parent.code));
    }
    if parent.account_type != account.account_type {
        return invalid(format!(
            "Parent {} is {}; a child must have the same type.",
            parent.code,
            parent.account_type.as_str()
        ));
    }
    let too_deep = || invalid(format!("Account parents nest at most {MAX_DEPTH} levels deep."));
    let mut depth = 0;
    let mut node = Some(parent);
    while let Some(ancestor) = node {
        if exists && ancestor.id == account.id {
            return invalid("Account parents may not form a cycle.".into());
        }
        depth += 1;
        if depth > MAX_DEPTH {
            return too_deep();
        }
        node = match &ancestor.parent_id {
            Some(id) => accounts::rules(conn, id, Lock::Shared).await?,
            None => None,
        };
    }
    // A moved account brings its subtree along: its deepest descendant counts too.
    let mut level = if exists { vec![account.id.clone()] } else { Vec::new() };
    while !level.is_empty() {
        level = accounts::children(conn, &level).await?;
        if !level.is_empty() && depth + 1 > MAX_DEPTH {
            return too_deep();
        }
        depth += 1;
    }
    Ok(())
}

/// Whether a fiscal year was closed into this account.
async fn holds_retained_earnings(conn: &mut Conn<'_>, account: &Account) -> Result<bool> {
    let closes = entries::year_end_closes(conn, &account.ledger_id).await?;
    Ok(closes.iter().any(|entry| {
        let into = entry.meta.as_ref().and_then(|meta| meta.get("retained_earnings"));
        into.and_then(Value::as_str) == Some(&account.code)
    }))
}

async fn assert_rules_changeable(conn: &mut Conn<'_>, stored: &Account, wanted: &Account) -> Result<()> {
    let refuse = |message: String| Err(Error::ImmutableRecord(message));
    let code = &stored.code;
    // Turning never_negative on only guards postings from now on.
    let enabling = wanted.rules.never_negative && !stored.rules.never_negative;
    if enabling {
        let ledger = ledgers::find(conn, &stored.ledger_id).await?;
        if ledger.and_then(|l| l.exchange_account).as_ref() == Some(code) {
            // The exchange account goes both ways; a frozen flag there would stop every exchange for good.
            return refuse(format!("Account {code} is its ledger's exchange account, which is never never_negative."));
        }
        if holds_retained_earnings(conn, stored).await? {
            // A loss takes it below zero, so the year-end close refuses such an account: with the flag frozen, its years
            // could never close again.
            return refuse(format!(
                "Account {code} takes the year-end close, which a loss brings below zero; it is never never_negative."
            ));
        }
    }
    let only_enabling = enabling && AccountRules { never_negative: false, ..wanted.rules.clone() } == stored.rules;
    if !only_enabling && accounts::is_used(conn, &stored.id).await? {
        return refuse(format!(
            "Account {code} has transfers; its posting rules are fixed (only never_negative can still be turned on)."
        ));
    }
    if wanted.rules.is_postable
        && !stored.rules.is_postable
        && !accounts::children(conn, std::slice::from_ref(&stored.id)).await?.is_empty()
    {
        return refuse(format!("Account {code} has child accounts; a parent stays a group account."));
    }
    Ok(())
}

impl Accounting {
    /// Creates the accounts of a chart that do not exist yet. Idempotent: safe on every start, also from two processes at
    /// once. Parents come before their children.
    ///
    /// An existing account keeps its name, parent and revaluable flag, but one whose type or posting rules differ from its
    /// row is refused: change those with [`update_account`](Self::update_account), which knows when they are frozen.
    pub async fn seed_chart(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger, chart: &[ChartAccount]) -> Result<()> {
        let mut conn = conn.into();
        let mut seen = HashSet::new();
        let repeated: BTreeSet<&str> =
            chart.iter().map(|row| row.code.as_str()).filter(|code| !seen.insert(*code)).collect();
        if !repeated.is_empty() {
            let codes: Vec<&str> = repeated.into_iter().collect();
            return invalid(format!("A chart lists account code {} more than once.", codes.join(", ")));
        }
        let mut tx = conn.begin().await?;
        let result = self.seed_chart_in(&mut tx.conn(), &ledger.id, chart).await;
        tx.end(result).await
    }

    async fn seed_chart_in(&self, conn: &mut Conn<'_>, ledger_id: &str, chart: &[ChartAccount]) -> Result<()> {
        // First in the lock order, and a purge is waited for, then named.
        let ledger = ledgers::lock_shared(conn, ledger_id).await?;
        for row in chart {
            text::assert_storable(&row.code, "An account code", Some(32))?;
            text::assert_storable(&row.name, "An account name", Some(255))?;
            let parent_id = match &row.parent {
                Some(code) => Some(find_account(conn, &ledger, code).await?.id),
                None => None,
            };
            if let Some(currency) = &row.rules.fixed_currency {
                currencies::decimals(conn, currency).await?; // an unknown one is refused by name, not by a foreign key
            }
            let account = match accounts::rules_by_code(conn, &ledger.id, &row.code, Lock::None).await? {
                Some(account) => account,
                None => {
                    // Not of a row whose account is there: that one keeps its name.
                    text::assert_not_blank(&row.code, "An account code")?;
                    text::assert_not_blank(&row.name, "An account name")?;
                    let new = Account {
                        id: IDS.next()?,
                        ledger_id: ledger.id.clone(),
                        code: row.code.clone(),
                        name: row.name.clone(),
                        account_type: row.account_type,
                        parent_id,
                        rules: row.rules.clone(),
                        revaluable: row.revaluable,
                        archived_at: None,
                        meta: None,
                        created_at: None,
                        updated_at: None,
                    };
                    assert_valid_parent(conn, &new, false).await?;
                    assert_revaluable(&new)?;
                    accounts::insert_if_missing(conn, &new, self.now()).await?;
                    find_account(conn, &ledger, &row.code).await?
                }
            };
            let differ = differences(&account, row);
            if !differ.is_empty() {
                return invalid(format!(
                    "Account {} exists with other {} than its chart row; change it with update_account().",
                    row.code,
                    differ.join(", ")
                ));
            }
        }
        Ok(())
    }

    /// The account with this code; an unknown one is refused.
    pub async fn account(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger, code: &str) -> Result<Account> {
        text::assert_storable(code, "An account code", None)?;
        accounts::find_by_code(&mut conn.into(), &ledger.id, code).await?.ok_or_else(|| unknown(ledger, code))
    }

    /// The ledger's chart, by code.
    pub async fn accounts(&self, conn: impl Into<Conn<'_>>, ledger: &Ledger) -> Result<Vec<Account>> {
        accounts::all(&mut conn.into(), &ledger.id).await
    }

    /// Whether any transfer touches the account: its rules are then fixed.
    pub async fn is_account_used(&self, conn: impl Into<Conn<'_>>, account: &Account) -> Result<bool> {
        accounts::is_used(&mut conn.into(), &account.id).await
    }

    /// Changes an account and returns it as stored. It waits for postings to the account in flight; once it runs, new ones
    /// wait for it. An account is never deleted: archive it. See [`AccountChange`] for what is fixed when.
    pub async fn update_account(
        &self,
        conn: impl Into<Conn<'_>>,
        account: &Account,
        change: &AccountChange,
    ) -> Result<Account> {
        let mut conn = conn.into();
        let mut tx = conn.begin().await?;
        let result = self.update_account_in(&mut tx.conn(), account, change).await;
        tx.end(result).await
    }

    async fn update_account_in(
        &self,
        conn: &mut Conn<'_>,
        account: &Account,
        change: &AccountChange,
    ) -> Result<Account> {
        let gone = || {
            Error::LedgerNotFound(format!("Account {} does not exist; its ledger may have been purged.", account.code))
        };
        let now = self.now();
        let stored = accounts::find(conn, &account.id, Lock::None).await?.ok_or_else(gone)?;
        let wanted = change.apply(&stored, now);
        if wanted.name != stored.name {
            text::assert_storable(&wanted.name, "An account name", Some(255))?;
            text::assert_not_blank(&wanted.name, "An account name")?;
        }
        if wanted.parent_id != stored.parent_id {
            assert_valid_parent(conn, &wanted, true).await?;
        }
        assert_revaluable(&wanted)?;
        if let Some(Some(meta)) = &change.meta {
            json::assert_meta(meta, "An account's meta")?;
        }
        if is_same(&stored, &wanted) {
            return Ok(stored); // no lock, and `updated_at` stays
        }
        // The change is applied to the row as it is after the wait for its lock, not to one read before.
        let mut lock = if wanted.rules == stored.rules { Lock::Row } else { Lock::Exclusive };
        let (stored, wanted) = loop {
            if lock == Lock::Exclusive {
                // What follows must see a first posting or child committed meanwhile. Postings share-lock their accounts:
                // wait for one in flight, so its transfers are seen, and keep new ones out until this commits.
                conn.assert_read_committed(&format!("Changing account {}'s posting rules", stored.code)).await?;
            }
            let stored = accounts::find(conn, &account.id, lock).await?.ok_or_else(gone)?;
            let wanted = change.apply(&stored, now);
            if lock == Lock::Exclusive || wanted.rules == stored.rules {
                break (stored, wanted);
            }
            lock = Lock::Exclusive; // its rules changed meanwhile, and this change turns them back
        };
        if wanted.parent_id != stored.parent_id {
            assert_valid_parent(conn, &wanted, true).await?; // again: it may have moved meanwhile
        }
        if wanted.rules != stored.rules {
            assert_rules_changeable(conn, &stored, &wanted).await?;
        }
        accounts::update(conn, &wanted, change.meta.is_some(), now).await?;
        accounts::find(conn, &account.id, Lock::None).await?.ok_or_else(gone)
    }
}

/// The account with this code in the ledger, without its `meta`, or a refusal that names both.
pub(crate) async fn find_account(conn: &mut Conn<'_>, ledger: &Ledger, code: &str) -> Result<Account> {
    text::assert_storable(code, "An account code", None)?;
    accounts::rules_by_code(conn, &ledger.id, code, Lock::None).await?.ok_or_else(|| unknown(ledger, code))
}

fn unknown(ledger: &Ledger, code: &str) -> Error {
    Error::InvalidEntry(format!("Unknown account {code} in ledger {}.", ledger.id))
}

/// In what an existing account differs from its row of the chart.
fn differences(account: &Account, row: &ChartAccount) -> Vec<&'static str> {
    let (is, wanted) = (&account.rules, &row.rules);
    [
        ("type", account.account_type != row.account_type),
        ("is_postable", is.is_postable != wanted.is_postable),
        ("parties", is.parties != wanted.parties),
        ("fixed_currency", is.fixed_currency != wanted.fixed_currency),
        ("never_negative", is.never_negative != wanted.never_negative),
        ("contra", is.contra != wanted.contra),
    ]
    .into_iter()
    .filter_map(|(name, differs)| differs.then_some(name))
    .collect()
}
