//! What a revaluation and a year-end close adjust. Both read the rows themselves, not the certificates of closed periods.

use std::collections::BTreeMap;
use std::sync::Arc;

use jiff::civil::Date;

use super::{Conn, Val, accounts, reference};
use crate::domain::account::Account;
use crate::domain::ledger::Ledger;
use crate::domain::period_end::{Position, YearResult};
use crate::error::{Error, Result};

/// Every balance in another currency on a revaluable account at the end of `day`, without the empty ones: an ended hold or
/// a settled invoice has nothing to re-measure.
pub(crate) async fn positions(conn: &mut Conn<'_>, ledger: &Ledger, day: Date) -> Result<Vec<Position>> {
    let rows = conn
        .fetch_all(
            "select s.account_id, s.currency, s.party_type, s.party_id, cast(sum(s.amount) as text) as units, \
             cast(sum(s.base_amount) as text) as base_amount \
             from accounting_transfer_sides s join accounting_accounts a on a.id = s.account_id \
             where s.ledger_id = $1 and a.revaluable and a.code <> $2 and s.currency <> $3 and s.entry_date <= $4 \
             group by s.account_id, s.currency, s.party_type, s.party_id \
             having sum(s.amount) <> 0 or sum(s.base_amount) <> 0",
            &[
                Val::Id(&ledger.id),
                Val::Text(ledger.exchange_account.as_deref().unwrap_or_default()),
                Val::Text(&ledger.base_currency),
                Val::Date(day),
            ],
        )
        .await?;
    let mut ids = rows.iter().map(|row| row.text("account_id")).collect::<Result<Vec<_>>>()?;
    ids.sort_unstable();
    ids.dedup();
    let accounts: BTreeMap<String, Arc<Account>> =
        accounts::by_id(conn, &ids).await?.into_iter().map(|(id, account)| (id, Arc::new(account))).collect();
    rows.iter()
        .map(|row| {
            let account = accounts.get(&row.text("account_id")?).ok_or(Error::Database(sqlx::Error::RowNotFound))?;
            Ok(Position {
                account: Arc::clone(account),
                currency: row.text("currency")?,
                party: reference(row, "party_type", "party_id")?,
                units: row.sum("units")?,
                base_amount: row.sum("base_amount")?,
            })
        })
        .collect()
}

/// What the rows dated in `[start, end)` add to each revenue and expense account, where that is not zero.
pub(crate) async fn year_results(
    conn: &mut Conn<'_>,
    ledger_id: &str,
    start: Date,
    end: Date,
) -> Result<Vec<YearResult>> {
    conn.fetch_all(
        "select a.code, s.currency, s.party_type, s.party_id, cast(sum(s.base_amount) as text) as base_amount \
         from accounting_transfer_sides s join accounting_accounts a on a.id = s.account_id \
         where s.ledger_id = $1 and a.type in ('revenue', 'expense') and s.entry_date >= $2 and s.entry_date < $3 \
         group by a.code, s.currency, s.party_type, s.party_id having sum(s.base_amount) <> 0",
        &[Val::Id(ledger_id), Val::Date(start), Val::Date(end)],
    )
    .await?
    .iter()
    .map(|row| {
        Ok(YearResult {
            account_code: row.text("code")?,
            currency: row.text("currency")?,
            party: reference(row, "party_type", "party_id")?,
            base_amount: row.sum("base_amount")?,
        })
    })
    .collect()
}
