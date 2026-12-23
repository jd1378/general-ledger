//! Every accounting table with names for ids, as `php/Dump.php`. The comparison puts the rows in order.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::link::{Link, quote};
use crate::names::Names;

const TABLES: [(&str, &[&str]); 9] = [
    ("currencies", &["code", "decimals", "name"]),
    (
        "ledgers",
        &[
            "id",
            "owner_type",
            "owner_id",
            "name",
            "base_currency",
            "timezone",
            "starts_on",
            "calendar",
            "fiscal_year_start_month",
            "exchange_account",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "accounts",
        &[
            "id",
            "name",
            "type",
            "contra",
            "parent_id",
            "is_postable",
            "parties",
            "fixed_currency",
            "revaluable",
            "never_negative",
            "archived_at",
            "meta",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "periods",
        &[
            "id",
            "fiscal_year",
            "starts_on",
            "ends_before",
            "status",
            "soft_closed_at",
            "soft_closed_by_type",
            "soft_closed_by_id",
            "reopened_at",
            "reopened_by_type",
            "reopened_by_id",
            "closed_at",
            "closed_by_type",
            "closed_by_id",
            "entry_count",
            "checksum",
            "created_at",
        ],
    ),
    (
        "entries",
        &[
            "id",
            "ledger_id",
            "period_id",
            "number",
            "entry_date",
            "description",
            "source_type",
            "source_id",
            "purpose",
            "fingerprint",
            "transfer_count",
            "is_adjustment",
            "reverses_entry_id",
            "is_reversal",
            "reversed_is_reversal",
            "actor_type",
            "actor_id",
            "meta",
            "created_at",
        ],
    ),
    (
        "transfers",
        &[
            "entry_id",
            "seq",
            "ledger_id",
            "entry_date",
            "debit_account_id",
            "debit_party_type",
            "debit_party_id",
            "credit_account_id",
            "credit_party_type",
            "credit_party_id",
            "currency",
            "base_currency",
            "amount",
            "base_amount",
            "kind",
            "debit_memo",
            "credit_memo",
        ],
    ),
    (
        "period_balances",
        &["period_id", "account_id", "currency", "party_key", "net_amount", "base_debit", "base_credit"],
    ),
    ("balance_locks", &["account_id", "currency", "party_key", "version"]),
    ("sequences", &["ledger_id", "series", "scope", "next_value"]),
];

const FLAGS: [&str; 7] =
    ["contra", "is_postable", "revaluable", "never_negative", "is_adjustment", "is_reversal", "reversed_is_reversal"];

pub async fn tables(link: &mut Link<'_>, names: &mut Names) -> Result<Value, sqlx::Error> {
    let mut out = Map::new();
    for (table, columns) in TABLES {
        let order = match table {
            "transfers" => " order by id",
            // In the order written.
            "entries" => {
                " order by coalesce((select min(t.id) from accounting_transfers t where t.entry_id = accounting_entries.id), 0), id"
            }
            _ => "",
        };
        // Quoted: "key" and "type" are words of SQL.
        let list = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        let mut rows = link.rows(format!("select {list} from accounting_{table}{order}")).await?;
        for row in &mut rows {
            for (i, column) in columns.iter().enumerate() {
                let value = row[i].take();
                row[i] = match (*column, value) {
                    (_, Value::Null) => Value::Null,
                    ("fingerprint", Value::String(stored)) => fingerprint(link, columns, row, stored).await?.into(),
                    ("checksum", Value::String(stored)) => checksum(link, columns, row, &stored).await?.into(),
                    (c, Value::Number(n)) if FLAGS.contains(&c) => (n.as_i64() != Some(0)).into(),
                    (c, Value::String(time)) if c.ends_with("_at") => {
                        shown_time(link.is_postgres(), table, c, time).into()
                    }
                    // Named below: the hashes need the ids.
                    (_, value) => value,
                };
            }
        }
        out.insert(table.into(), json!({"columns": columns, "rows": names.replace(link, rows.into()).await?}));
    }
    Ok(out.into())
}

fn shown_time(is_postgres: bool, table: &str, column: &str, time: String) -> String {
    if !is_postgres {
        return time;
    }
    match (table, column) {
        // The triggers stamp these with the database's own clock.
        ("entries", "created_at") | ("periods", "soft_closed_at" | "reopened_at" | "closed_at") => {
            "database clock".into()
        }
        ("ledgers", _) | ("accounts", "created_at" | "updated_at") => time,
        // PostgreSQL shows a fraction without its trailing zeros.
        _ if time.contains('.') => format!("{time:0<26}"),
        _ => format!("{:0<26}", time + "."),
    }
}

fn cell<'a>(columns: &[&str], row: &'a [Value], column: &str) -> &'a Value {
    columns.iter().position(|c| *c == column).map_or(&Value::Null, |i| &row[i])
}

/// A reversal's fingerprint is taken over an id: computed again here, it is "verified" or "wrong". Any other is shown.
async fn fingerprint(
    link: &mut Link<'_>,
    columns: &[&str],
    row: &[Value],
    stored: String,
) -> Result<String, sqlx::Error> {
    let Some(reverses) = cell(columns, row, "reverses_entry_id").as_str() else { return Ok(stored) };
    let id = cell(columns, row, "id").as_str().unwrap_or_default();
    let transfers = link
        .rows(format!(
            "select d.code, t.debit_party_type, t.debit_party_id, c.code, t.credit_party_type, t.credit_party_id, t.currency, t.amount, t.base_amount, t.kind
             from accounting_transfers t join accounting_accounts d on d.id = t.debit_account_id join accounting_accounts c on c.id = t.credit_account_id
             where t.entry_id = {}",
            quote(id)
        ))
        .await?;
    let mut parts: Vec<String> = transfers
        .into_iter()
        .map(|mut t| {
            t.insert(0, "t".into());
            php_json(&t.into())
        })
        .collect();
    parts.sort_unstable();
    let adjusting = cell(columns, row, "is_adjustment");
    let adjusting = adjusting.as_bool().unwrap_or(adjusting.as_i64() == Some(1));
    Ok(verdict(&php_json(&json!(["v4", reverses, adjusting, parts])), &stored))
}

/// A closed period's checksum is taken over account ids.
async fn checksum(link: &mut Link<'_>, columns: &[&str], row: &[Value], stored: &str) -> Result<String, sqlx::Error> {
    let id = cell(columns, row, "id").as_str().unwrap_or_default();
    let mut balances = link
        .rows(format!(
            "select account_id, currency, party_key, net_amount, base_debit, base_credit from accounting_period_balances where period_id = {}",
            quote(id)
        ))
        .await?;
    balances.sort_by_key(|b| [0, 1, 2].map(|i| b[i].as_str().unwrap_or_default().to_owned()));
    let mut text = php_json(&json!([cell(columns, row, "entry_count")]));
    for balance in balances {
        text.push('\n');
        text.push_str(&php_json(&balance.into()));
    }
    Ok(verdict(&text, stored))
}

fn verdict(text: &str, stored: &str) -> String {
    let hash = Sha256::digest(text).iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    if hash == stored { "verified" } else { "wrong" }.into()
}

/// As PHP's `json_encode` prints it. On purpose not the crate's own function: that one is under test.
fn php_json(value: &Value) -> String {
    let mut out = String::new();
    for c in value.to_string().chars() {
        match c {
            '/' => out.push_str("\\/"),
            ' '..='\u{7f}' => out.push(c),
            _ => c.encode_utf16(&mut [0; 2]).iter().for_each(|unit| {
                let _ = write!(out, "\\u{unit:04x}");
            }),
        }
    }
    out
}
