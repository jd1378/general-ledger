//! `accounting_currencies`.

use super::{Conn, Row, Val};
use crate::domain::ledger::Currency;
use crate::error::Result;

fn read(row: &Row) -> Result<Currency> {
    Ok(Currency {
        code: row.text("code")?,
        decimals: u8::try_from(row.int("decimals")?).unwrap_or(u8::MAX),
        name: row.opt_text("name")?,
    })
}

pub(crate) async fn find(conn: &mut Conn<'_>, code: &str) -> Result<Option<Currency>> {
    conn.fetch_optional("select code, decimals, name from accounting_currencies where code = $1", &[Val::Text(code)])
        .await?
        .as_ref()
        .map(read)
        .transpose()
}

/// Two processes may define a currency at once: the row of the first stays.
pub(crate) async fn insert_if_missing(conn: &mut Conn<'_>, currency: &Currency) -> Result<()> {
    conn.execute(
        "insert into accounting_currencies (code, decimals, name) values ($1, $2, $3) on conflict (code) do nothing",
        &[Val::Text(&currency.code), Val::Int(currency.decimals.into()), Val::OptText(currency.name.as_deref())],
    )
    .await?;
    Ok(())
}

pub(crate) async fn rename(conn: &mut Conn<'_>, code: &str, name: Option<&str>) -> Result<u64> {
    conn.execute("update accounting_currencies set name = $2 where code = $1", &[Val::Text(code), Val::OptText(name)])
        .await
}

pub(crate) async fn delete(conn: &mut Conn<'_>, code: &str) -> Result<u64> {
    conn.execute("delete from accounting_currencies where code = $1", &[Val::Text(code)]).await
}
