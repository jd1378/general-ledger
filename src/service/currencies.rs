//! The currencies a ledger may use. Exchange rates are not kept here: the application converts with whatever source it
//! trusts and posts both amounts.

use super::accounting::Accounting;
use crate::db::{Conn, currencies};
use crate::domain::ledger::{Currency, assert_currency_code, assert_definable};
use crate::domain::resolve::unknown_currency;
use crate::domain::text;
use crate::error::{Error, Result};

impl Accounting {
    /// Declares a currency and the decimals of its minor unit, the unit amounts are stored in (USD 2, IRR 0, USDT 6; at
    /// most 8). Idempotent: safe on every start. Decimals never change, and the name is kept from the first definition.
    pub async fn define_currency(
        &self,
        conn: impl Into<Conn<'_>>,
        code: &str,
        decimals: u8,
        name: Option<&str>,
    ) -> Result<Currency> {
        let mut conn = conn.into();
        assert_definable(code, decimals)?;
        if let Some(name) = name {
            text::assert_storable(name, "A currency name", Some(255))?;
        }
        let currency = match currencies::find(&mut conn, code).await? {
            Some(currency) => currency,
            None => {
                let new = Currency { code: code.into(), decimals, name: name.map(Into::into) };
                let mut tx = conn.begin().await?;
                let inserted = currencies::insert_if_missing(&mut tx.conn(), &new).await;
                tx.end(inserted).await?;
                currencies::find(&mut conn, code).await?.ok_or_else(|| unknown_currency(code))?
            }
        };
        if currency.decimals != decimals {
            return Err(Error::InvalidArgument(format!(
                "Currency {code} is already defined with {} decimals.",
                currency.decimals
            )));
        }
        Ok(currency)
    }

    /// A defined currency, or `None`.
    pub async fn currency(&self, conn: impl Into<Conn<'_>>, code: &str) -> Result<Option<Currency>> {
        assert_currency_code(code)?;
        currencies::find(&mut conn.into(), code).await
    }

    /// Every defined currency, by code.
    pub async fn currencies(&self, conn: impl Into<Conn<'_>>) -> Result<Vec<Currency>> {
        currencies::all(&mut conn.into()).await
    }

    /// Changes the name of a currency. Its code and decimals never change.
    pub async fn rename_currency(&self, conn: impl Into<Conn<'_>>, code: &str, name: Option<&str>) -> Result<Currency> {
        let mut conn = conn.into();
        assert_currency_code(code)?;
        if let Some(name) = name {
            text::assert_storable(name, "A currency name", Some(255))?;
        }
        let mut tx = conn.begin().await?;
        let renamed = currencies::rename(&mut tx.conn(), code, name).await;
        tx.end(renamed).await?;
        currencies::find(&mut conn, code).await?.ok_or_else(|| unknown_currency(code))
    }

    /// Deletes a currency nothing uses yet, such as a typo. Once a ledger, an account or a transfer uses it, the database
    /// refuses. Returns whether it was there.
    pub async fn delete_currency(&self, conn: impl Into<Conn<'_>>, code: &str) -> Result<bool> {
        assert_currency_code(code)?;
        let mut conn = conn.into();
        // Only a foreign key knows whether something uses it.
        conn.assert_foreign_keys().await?;
        let mut tx = conn.begin().await?;
        let deleted = currencies::delete(&mut tx.conn(), code).await;
        Ok(tx.end(deleted).await? > 0)
    }
}
