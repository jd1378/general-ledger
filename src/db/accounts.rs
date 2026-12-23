//! `accounting_accounts`.

use std::collections::BTreeMap;

use jiff::Timestamp;

use super::{Conn, Row, Val, unreadable};
use crate::domain::account::{Account, AccountRules, AccountType, PartyRule};
use crate::domain::json;
use crate::error::Result;

macro_rules! columns {
    ($meta:literal) => {
        concat!(
            "id, ledger_id, code, name, type, contra, parent_id, is_postable, parties, fixed_currency, revaluable, ",
            "never_negative, archived_at, created_at, updated_at, cast(",
            $meta,
            " as text) as meta"
        )
    };
}
const COLUMNS: &str = columns!("meta");
/// For whoever needs only the rules: a posting or a report must not depend on what the application keeps in `meta`.
const WITHOUT_META: &str = columns!("null");

fn read(row: &Row) -> Result<Account> {
    let (account_type, parties) = (row.text("type")?, row.text("parties")?);
    Ok(Account {
        id: row.text("id")?,
        ledger_id: row.text("ledger_id")?,
        code: row.text("code")?,
        name: row.text("name")?,
        account_type: AccountType::from_stored(&account_type)
            .ok_or_else(|| unreadable("account type", &account_type))?,
        parent_id: row.opt_text("parent_id")?,
        rules: AccountRules {
            is_postable: row.bool("is_postable")?,
            parties: PartyRule::from_stored(&parties).ok_or_else(|| unreadable("parties rule", &parties))?,
            fixed_currency: row.opt_text("fixed_currency")?,
            contra: row.bool("contra")?,
            never_negative: row.bool("never_negative")?,
        },
        revaluable: row.bool("revaluable")?,
        archived_at: row.opt_time("archived_at")?,
        meta: super::meta(row)?,
        created_at: row.opt_time("created_at")?,
        updated_at: row.opt_time("updated_at")?,
    })
}

/// How an account's row is locked until the transaction ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lock {
    None,
    /// By whoever relies on its rules: a change of them waits.
    Shared,
    /// By a change of anything else: a posting waits too, but a hard close, which only refers to the account, does not.
    Row,
    /// By a change of its rules: postings wait.
    Exclusive,
}

fn lock_clause(conn: &Conn<'_>, lock: Lock) -> &'static str {
    match lock {
        Lock::None => "",
        Lock::Shared => conn.for_share(),
        Lock::Row => conn.for_no_key_update(),
        Lock::Exclusive => conn.for_update(),
    }
}

/// The whole account, to show or to change it.
pub(crate) async fn find(conn: &mut Conn<'_>, id: &str, lock: Lock) -> Result<Option<Account>> {
    by_key(conn, COLUMNS, "id = $1", &[Val::Id(id)], lock).await
}

pub(crate) async fn find_by_code(conn: &mut Conn<'_>, ledger_id: &str, code: &str) -> Result<Option<Account>> {
    by_key(conn, COLUMNS, "ledger_id = $1 and code = $2", &[Val::Id(ledger_id), Val::Text(code)], Lock::None).await
}

/// The account without its `meta`.
pub(crate) async fn rules(conn: &mut Conn<'_>, id: &str, lock: Lock) -> Result<Option<Account>> {
    by_key(conn, WITHOUT_META, "id = $1", &[Val::Id(id)], lock).await
}

/// The account without its `meta`.
pub(crate) async fn rules_by_code(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    code: &str,
    lock: Lock,
) -> Result<Option<Account>> {
    by_key(conn, WITHOUT_META, "ledger_id = $1 and code = $2", &[Val::Id(ledger_id), Val::Text(code)], lock).await
}

async fn by_key(
    conn: &mut Conn<'_>,
    columns: &str,
    condition: &str,
    args: &[Val<'_>],
    lock: Lock,
) -> Result<Option<Account>> {
    let sql = format!("select {columns} from accounting_accounts where {condition}{}", lock_clause(conn, lock));
    conn.fetch_optional(sql, args).await?.as_ref().map(read).transpose()
}

/// The accounts with these codes, share-locked: a concurrent change of an account's rules waits for this posting. By
/// code, without their `meta`; a code without an account is left out.
pub(crate) async fn lock_shared(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    codes: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, Account>> {
    let mut codes: Vec<String> = codes.into_iter().map(Into::into).collect();
    codes.sort_unstable();
    codes.dedup();
    let sql = format!(
        "select {WITHOUT_META} from accounting_accounts where ledger_id = $1 and {}{}",
        conn.any("code", 2),
        conn.for_share()
    );
    let rows = conn.fetch_all(sql, &[Val::Id(ledger_id), Val::Texts(&codes)]).await?;
    rows.iter().map(|row| read(row).map(|account| (account.code.clone(), account))).collect()
}

/// Every account of the ledger, by code.
pub(crate) async fn all(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<Account>> {
    let sql =
        format!("select {COLUMNS} from accounting_accounts where ledger_id = $1 order by code{}", conn.byte_order());
    conn.fetch_all(sql, &[Val::Id(ledger_id)]).await?.iter().map(read).collect()
}

/// These accounts, by id, without their `meta`.
pub(crate) async fn by_id(conn: &mut Conn<'_>, ids: &[String]) -> Result<BTreeMap<String, Account>> {
    let sql = format!("select {WITHOUT_META} from accounting_accounts where {}", conn.any("id", 1));
    let rows = conn.fetch_all(sql, &[Val::Ids(ids)]).await?;
    rows.iter().map(|row| read(row).map(|account| (account.id.clone(), account))).collect()
}

/// The codes of these accounts, by id.
pub(crate) async fn codes(conn: &mut Conn<'_>, ids: &[String]) -> Result<BTreeMap<String, String>> {
    let sql = format!("select id, code from accounting_accounts where {}", conn.any("id", 1));
    let rows = conn.fetch_all(sql, &[Val::Ids(ids)]).await?;
    rows.iter().map(|row| Ok((row.text("id")?, row.text("code")?))).collect()
}

/// Two deploys may seed a chart at once: the row of the first stays.
pub(crate) async fn insert_if_missing(conn: &mut Conn<'_>, account: &Account, now: Timestamp) -> Result<()> {
    conn.execute(
        "insert into accounting_accounts (id, ledger_id, code, name, type, contra, parent_id, is_postable, parties, \
         fixed_currency, revaluable, never_negative, created_at, updated_at) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13) on conflict (ledger_id, code) do nothing",
        &[
            Val::Id(&account.id),
            Val::Id(&account.ledger_id),
            Val::Text(&account.code),
            Val::Text(&account.name),
            Val::Text(account.account_type.as_str()),
            Val::Bool(account.rules.contra),
            Val::OptId(account.parent_id.as_deref()),
            Val::Bool(account.rules.is_postable),
            Val::Text(account.rules.parties.as_str()),
            Val::OptText(account.rules.fixed_currency.as_deref()),
            Val::Bool(account.revaluable),
            Val::Bool(account.rules.never_negative),
            Val::Seconds(now),
        ],
    )
    .await?;
    Ok(())
}

/// Writes every column that may change; `meta` only when it does, since a number that Rust cannot hold exactly would come
/// back different.
pub(crate) async fn update(conn: &mut Conn<'_>, account: &Account, new_meta: bool, now: Timestamp) -> Result<()> {
    let meta = account.meta.as_ref().map(json::encode_meta);
    conn.execute(
        "update accounting_accounts set name = $2, contra = $3, parent_id = $4, is_postable = $5, parties = $6, \
         fixed_currency = $7, revaluable = $8, never_negative = $9, archived_at = $10, \
         meta = case when $11 then $12 else meta end, updated_at = $13 where id = $1",
        &[
            Val::Id(&account.id),
            Val::Text(&account.name),
            Val::Bool(account.rules.contra),
            Val::OptId(account.parent_id.as_deref()),
            Val::Bool(account.rules.is_postable),
            Val::Text(account.rules.parties.as_str()),
            Val::OptText(account.rules.fixed_currency.as_deref()),
            Val::Bool(account.revaluable),
            Val::Bool(account.rules.never_negative),
            Val::OptTime(account.archived_at),
            Val::Bool(new_meta),
            Val::Json(meta.as_deref()),
            Val::Seconds(now),
        ],
    )
    .await?;
    Ok(())
}

/// Whether any transfer touches the account.
pub(crate) async fn is_used(conn: &mut Conn<'_>, id: &str) -> Result<bool> {
    conn.exists(
        "select 1 as found from accounting_transfers where debit_account_id = $1 or credit_account_id = $1 limit 1",
        &[Val::Id(id)],
    )
    .await
}

/// The ids of the accounts right below these.
pub(crate) async fn children(conn: &mut Conn<'_>, ids: &[String]) -> Result<Vec<String>> {
    let sql = format!("select id from accounting_accounts where {}", conn.any("parent_id", 1));
    conn.fetch_all(sql, &[Val::Ids(ids)]).await?.iter().map(|row| row.text("id")).collect()
}
