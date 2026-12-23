//! `accounting_entries` and `accounting_transfers`. Rows are only ever added.

use jiff::Timestamp;
use jiff::civil::Date;

use super::{Conn, Row, Val, reference, unreadable};
use crate::domain::entry::{Entry, FISCAL_YEAR_SOURCE, REVALUATION_SOURCE, Transfer};
use crate::domain::json;
use crate::domain::pairer::{PairedTransfer, TransferKind};
use crate::domain::reference::Reference;
use crate::error::Result;

const COLUMNS: &str = "id, ledger_id, period_id, number, entry_date, description, source_type, source_id, purpose, \
    fingerprint, transfer_count, is_adjustment, is_reversal, reverses_entry_id, actor_type, actor_id, \
    cast(meta as text) as meta, created_at";

fn read(row: &Row) -> Result<Entry> {
    Ok(Entry {
        id: row.text("id")?,
        ledger_id: row.text("ledger_id")?,
        period_id: row.text("period_id")?,
        number: row.opt_text("number")?,
        entry_date: row.date("entry_date")?,
        description: row.text("description")?,
        source: Reference { kind: row.text("source_type")?, id: row.text("source_id")? },
        purpose: row.text("purpose")?,
        fingerprint: row.text("fingerprint")?,
        transfer_count: row.int("transfer_count")?,
        is_adjustment: row.bool("is_adjustment")?,
        is_reversal: row.bool("is_reversal")?,
        reverses_entry_id: row.opt_text("reverses_entry_id")?,
        actor: reference(row, "actor_type", "actor_id")?,
        meta: super::meta(row)?,
        created_at: row.time("created_at")?,
        was_recently_created: false,
    })
}

async fn one(conn: &mut Conn<'_>, condition: &str, args: &[Val<'_>]) -> Result<Option<Entry>> {
    let sql = format!("select {COLUMNS} from accounting_entries where {condition}");
    conn.fetch_optional(sql, args).await?.as_ref().map(read).transpose()
}

/// An entry of this ledger; an id of another ledger's finds nothing.
pub(crate) async fn find(conn: &mut Conn<'_>, ledger_id: &str, id: &str) -> Result<Option<Entry>> {
    one(conn, "id = $1 and ledger_id = $2", &[Val::Id(id), Val::Id(ledger_id)]).await
}

/// The entries dated from `from` to `to`, by date and id, at most `limit`; after the entry `after`.
pub(crate) async fn journal(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    (from, to): (Date, Date),
    after: Option<&Entry>,
    limit: u32,
) -> Result<Vec<Entry>> {
    let mut args = vec![Val::Id(ledger_id), Val::Date(from), Val::Date(to), Val::Int(limit.into())];
    let mut rest = "";
    if let Some(after) = after {
        args.extend([Val::Date(after.entry_date), Val::Id(&after.id)]);
        rest = " and (entry_date, id) > ($5, $6)";
    }
    let sql = format!(
        "select {COLUMNS} from accounting_entries where ledger_id = $1 and entry_date >= $2 and entry_date <= $3{rest} \
         order by entry_date, id limit $4"
    );
    conn.fetch_all_planned(sql, &args).await?.iter().map(read).collect()
}

/// The entry under an idempotency key.
pub(crate) async fn find_by_key(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    source: &Reference,
    purpose: &str,
) -> Result<Option<Entry>> {
    one(
        conn,
        "ledger_id = $1 and source_type = $2 and source_id = $3 and purpose = $4",
        &key(ledger_id, source, purpose),
    )
    .await
}

/// As [`find_by_key`], with the row locked until the transaction ends: the placement of a hold that is being ended.
pub(crate) async fn lock_by_key(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    source: &Reference,
    purpose: &str,
) -> Result<Option<Entry>> {
    let condition =
        format!("ledger_id = $1 and source_type = $2 and source_id = $3 and purpose = $4{}", conn.for_update());
    one(conn, &condition, &key(ledger_id, source, purpose)).await
}

fn key<'a>(ledger_id: &'a str, source: &'a Reference, purpose: &'a str) -> [Val<'a>; 4] {
    [Val::Id(ledger_id), Val::Text(&source.kind), Val::Text(&source.id), Val::Text(purpose)]
}

/// Every entry of a source document, in no particular order.
pub(crate) async fn of_source(conn: &mut Conn<'_>, ledger_id: &str, source: &Reference) -> Result<Vec<Entry>> {
    let sql = format!(
        "select {COLUMNS} from accounting_entries where ledger_id = $1 and source_type = $2 and source_id = $3"
    );
    let args = [Val::Id(ledger_id), Val::Text(&source.kind), Val::Text(&source.id)];
    conn.fetch_all(sql, &args).await?.iter().map(read).collect()
}

/// The entry with its row locked until the transaction ends: the original of a reversal.
pub(crate) async fn lock(conn: &mut Conn<'_>, id: &str) -> Result<Option<Entry>> {
    let condition = format!("id = $1{}", conn.for_update());
    one(conn, &condition, &[Val::Id(id)]).await
}

/// The entry that reverses this one.
pub(crate) async fn reversal_of(conn: &mut Conn<'_>, id: &str) -> Result<Option<Entry>> {
    one(conn, "reverses_entry_id = $1", &[Val::Id(id)]).await
}

pub(crate) async fn transfers(conn: &mut Conn<'_>, entry_id: &str) -> Result<Vec<Transfer>> {
    conn.fetch_all(
        "select id, entry_id, ledger_id, entry_date, seq, debit_account_id, debit_party_type, debit_party_id, \
         credit_account_id, credit_party_type, credit_party_id, currency, base_currency, amount, base_amount, kind, \
         debit_memo, credit_memo from accounting_transfers where entry_id = $1 order by seq",
        &[Val::Id(entry_id)],
    )
    .await?
    .iter()
    .map(|row| {
        let kind = row.text("kind")?;
        Ok(Transfer {
            id: row.int("id")?,
            entry_id: row.text("entry_id")?,
            ledger_id: row.text("ledger_id")?,
            entry_date: row.date("entry_date")?,
            seq: row.int("seq")?,
            debit_account_id: row.text("debit_account_id")?,
            debit_party: reference(row, "debit_party_type", "debit_party_id")?,
            credit_account_id: row.text("credit_account_id")?,
            credit_party: reference(row, "credit_party_type", "credit_party_id")?,
            currency: row.text("currency")?,
            base_currency: row.text("base_currency")?,
            amount: row.int("amount")?,
            base_amount: row.int("base_amount")?,
            kind: TransferKind::from_stored(&kind).ok_or_else(|| unreadable("transfer kind", &kind))?,
            debit_memo: row.opt_text("debit_memo")?,
            credit_memo: row.opt_text("credit_memo")?,
        })
    })
    .collect()
}

/// The highest entry id of the ledger, or of its revaluations.
pub(crate) async fn max_id(conn: &mut Conn<'_>, ledger_id: &str, revaluations_only: bool) -> Result<Option<String>> {
    let (filter, args) = if revaluations_only {
        (" and source_type = $2", vec![Val::Id(ledger_id), Val::Text(REVALUATION_SOURCE)])
    } else {
        ("", vec![Val::Id(ledger_id)])
    };
    let sql = format!("select max(id) as id from accounting_entries where ledger_id = $1{filter}");
    conn.fetch_one(sql, &args).await?.opt_text("id")
}

pub(crate) async fn any(conn: &mut Conn<'_>, ledger_id: &str) -> Result<bool> {
    conn.exists("select 1 as found from accounting_entries where ledger_id = $1 limit 1", &[Val::Id(ledger_id)]).await
}

pub(crate) async fn any_before(conn: &mut Conn<'_>, ledger_id: &str, day: Date) -> Result<bool> {
    conn.exists(
        "select 1 as found from accounting_entries where ledger_id = $1 and entry_date < $2 limit 1",
        &[Val::Id(ledger_id), Val::Date(day)],
    )
    .await
}

/// The entries of every year-end close of the ledger.
pub(crate) async fn year_end_closes(conn: &mut Conn<'_>, ledger_id: &str) -> Result<Vec<Entry>> {
    let sql = format!("select {COLUMNS} from accounting_entries where ledger_id = $1 and source_type = $2");
    conn.fetch_all(sql, &[Val::Id(ledger_id), Val::Text(FISCAL_YEAR_SOURCE)]).await?.iter().map(read).collect()
}

/// The revaluations dated after `day` (and, on `day` itself, those with an id above `after`), each with the date of its
/// reversal, by date and id.
pub(crate) async fn revaluations_after(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    day: Date,
    after: Option<&str>,
) -> Result<Vec<(Entry, Option<Date>)>> {
    let columns: Vec<String> = COLUMNS
        .split(", ")
        .map(|c| c.strip_prefix("cast(").map_or_else(|| format!("e.{c}"), |rest| format!("cast(e.{rest}")))
        .collect();
    let mut args = vec![Val::Id(ledger_id), Val::Text(REVALUATION_SOURCE), Val::Date(day)];
    let same_day = if let Some(id) = after {
        args.push(Val::Id(id));
        " or (e.entry_date = $3 and e.id > $4)"
    } else {
        ""
    };
    let sql = format!(
        "select {}, r.entry_date as reversed_on from accounting_entries e \
         left join accounting_entries r on r.reverses_entry_id = e.id \
         where e.ledger_id = $1 and e.source_type = $2 and (e.entry_date > $3{same_day}) order by e.entry_date, e.id",
        columns.join(", ")
    );
    conn.fetch_all(sql, &args).await?.iter().map(|row| Ok((read(row)?, row.opt_date("reversed_on")?))).collect()
}

/// The date of the last reversal dated after `day` that undoes a revaluation dated on or before it: a run dated before any
/// of them is refused.
pub(crate) async fn revaluation_reversed_after(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    day: Date,
) -> Result<Option<Date>> {
    let row = conn
        .fetch_optional(
            "select r.entry_date from accounting_entries r join accounting_entries e on e.id = r.reverses_entry_id \
             where r.ledger_id = $1 and r.entry_date > $2 and e.source_type = $3 and e.entry_date <= $2 \
             order by r.entry_date desc limit 1",
            &[Val::Id(ledger_id), Val::Date(day), Val::Text(REVALUATION_SOURCE)],
        )
        .await?;
    row.map(|row| row.date("entry_date")).transpose()
}

/// An entry about to be written.
pub(crate) struct NewEntry<'a> {
    pub(crate) id: &'a str,
    pub(crate) ledger_id: &'a str,
    pub(crate) period_id: &'a str,
    pub(crate) number: Option<&'a str>,
    pub(crate) entry_date: Date,
    pub(crate) description: &'a str,
    pub(crate) source: &'a Reference,
    pub(crate) purpose: &'a str,
    pub(crate) fingerprint: &'a str,
    pub(crate) transfer_count: i64,
    pub(crate) is_adjustment: bool,
    pub(crate) reverses_entry_id: Option<&'a str>,
    pub(crate) actor: Option<&'a Reference>,
    pub(crate) meta: Option<&'a serde_json::Value>,
    /// PostgreSQL's guard replaces it with its own clock.
    pub(crate) created_at: Timestamp,
}

pub(crate) async fn insert(conn: &mut Conn<'_>, entry: &NewEntry<'_>) -> Result<()> {
    let meta = entry.meta.map(json::encode_meta);
    let is_reversal = entry.reverses_entry_id.is_some();
    conn.execute(
        "insert into accounting_entries (id, ledger_id, period_id, number, entry_date, description, source_type, source_id, \
         purpose, fingerprint, transfer_count, is_adjustment, reverses_entry_id, is_reversal, reversed_is_reversal, \
         actor_type, actor_id, meta, created_at) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
        &[
            Val::Id(entry.id),
            Val::Id(entry.ledger_id),
            Val::Id(entry.period_id),
            Val::OptText(entry.number),
            Val::Date(entry.entry_date),
            Val::Text(entry.description),
            Val::Text(&entry.source.kind),
            Val::Text(&entry.source.id),
            Val::Text(entry.purpose),
            Val::Text(entry.fingerprint),
            Val::Int(entry.transfer_count),
            Val::Bool(entry.is_adjustment),
            Val::OptId(entry.reverses_entry_id),
            Val::Bool(is_reversal),
            // What the reversed entry's is_reversal must be, for the foreign key that refuses a chain.
            Val::OptBool(is_reversal.then_some(false)),
            Val::OptText(entry.actor.map(|a| a.kind.as_str())),
            Val::OptText(entry.actor.map(|a| a.id.as_str())),
            Val::Json(meta.as_deref()),
            Val::Time(entry.created_at),
        ],
    )
    .await?;
    Ok(())
}

/// A transfer about to be written, with the ids of its two accounts.
pub(crate) struct NewTransfer<'a> {
    pub(crate) transfer: &'a PairedTransfer,
    pub(crate) debit_account_id: &'a str,
    pub(crate) credit_account_id: &'a str,
}

/// How many transfers one statement inserts.
const ROWS_PER_INSERT: usize = 500;
const COLUMNS_PER_TRANSFER: usize = 17;
/// Up to this many, the statement stays prepared: that saves a round trip for the usual entry.
const USUAL_ROWS: usize = 8;

pub(crate) async fn insert_transfers(
    conn: &mut Conn<'_>,
    entry_id: &str,
    ledger_id: &str,
    entry_date: Date,
    base_currency: &str,
    transfers: &[NewTransfer<'_>],
) -> Result<()> {
    let mut seq = 0;
    for chunk in transfers.chunks(ROWS_PER_INSERT) {
        let mut args = Vec::with_capacity(chunk.len() * COLUMNS_PER_TRANSFER);
        let mut rows = Vec::with_capacity(chunk.len());
        for new in chunk {
            let t = new.transfer;
            let (debit, credit) = (t.debit.party.as_ref(), t.credit.party.as_ref());
            seq += 1;
            let first = args.len() + 1;
            args.extend([
                Val::Id(entry_id),
                Val::Id(ledger_id),
                Val::Date(entry_date),
                Val::Int(seq),
                Val::Id(new.debit_account_id),
                Val::OptText(debit.map(|p| p.kind.as_str())),
                Val::OptText(debit.map(|p| p.id.as_str())),
                Val::Id(new.credit_account_id),
                Val::OptText(credit.map(|p| p.kind.as_str())),
                Val::OptText(credit.map(|p| p.id.as_str())),
                Val::Text(&t.currency),
                Val::Text(base_currency),
                Val::Int(t.amount),
                Val::Int(t.base_amount),
                Val::Text(t.kind.as_str()),
                Val::OptText(t.debit.memo.as_deref()),
                Val::OptText(t.credit.memo.as_deref()),
            ]);
            let row: Vec<String> = (first..=args.len()).map(|n| format!("${n}")).collect();
            rows.push(format!("({})", row.join(", ")));
        }
        let sql = format!(
            "insert into accounting_transfers (entry_id, ledger_id, entry_date, seq, debit_account_id, debit_party_type, \
             debit_party_id, credit_account_id, credit_party_type, credit_party_id, currency, base_currency, amount, \
             base_amount, kind, debit_memo, credit_memo) values {}",
            rows.join(", ")
        );
        if chunk.len() <= USUAL_ROWS {
            conn.execute(sql, &args).await?
        } else {
            conn.execute_once(sql, &args).await?
        };
    }
    Ok(())
}
