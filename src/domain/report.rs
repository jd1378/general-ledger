//! What the reports return.

use jiff::civil::Date;

use super::account::AccountType;
use super::ints;
use crate::error::Result;

/// An account's balance in one currency, natural sign: positive when the account holds what it normally holds (for a
/// contra account, the opposite of its type, e.g. accumulated depreciation positive when credit).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Balance {
    /// The currency `amount` is in.
    pub currency: String,
    /// How much of the currency, in minor units.
    pub amount: i64,
    /// Those rows' effect in the ledger's base currency (their carrying value).
    pub base_amount: i64,
}

/// One account of a trial balance or income statement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrialBalanceRow {
    /// The account's id.
    pub account_id: String,
    /// The account's code.
    pub code: String,
    /// The account's name.
    pub name: String,
    /// The account's type.
    pub account_type: AccountType,
    /// Signed base-currency sum, debit positive.
    pub net: i64,
    /// Whether it is a contra account.
    pub contra: bool,
    /// The group account it rolls up into, if any.
    pub parent_id: Option<String>,
}

impl TrialBalanceRow {
    /// The sum when it is a debit, else 0.
    pub fn debit(&self) -> i64 {
        self.net.max(0)
    }

    /// The sum when it is a credit, without its sign, else 0.
    pub fn credit(&self) -> Result<i64> {
        Ok(ints::neg(self.net)?.max(0))
    }

    /// Positive when the account holds what it normally holds (for a contra account, the opposite of its type). To total
    /// a group, sum `net` over its descendants and give the total the group's sign: a contra child's balance has the
    /// opposite sign of its siblings'.
    pub fn balance(&self) -> Result<i64> {
        self.account_type.natural_balance(self.net, self.contra)
    }
}

/// Every postable account with a balance, by code, in the base currency.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrialBalance {
    /// The accounts whose sum is not zero.
    pub rows: Vec<TrialBalanceRow>,
}

impl TrialBalance {
    /// The sum of the debit column.
    pub fn total_debit(&self) -> Result<i64> {
        ints::sum(self.rows.iter().map(TrialBalanceRow::debit))
    }

    /// The sum of the credit column.
    pub fn total_credit(&self) -> Result<i64> {
        self.rows.iter().try_fold(0, |sum, row| ints::add(sum, row.credit()?))
    }

    /// Always true when every entry balances. It proves nothing about whether the right accounts were used: see the
    /// invariants for that.
    pub fn is_balanced(&self) -> Result<bool> {
        Ok(self.total_debit()? == self.total_credit()?)
    }
}

/// Revenue and expense accounts over a date range, in the base currency.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IncomeStatement {
    /// The accounts whose sum is not zero, by code.
    pub rows: Vec<TrialBalanceRow>,
}

impl IncomeStatement {
    /// Revenue minus expenses: positive is a profit.
    pub fn net_income(&self) -> Result<i64> {
        ints::neg(ints::sum(self.rows.iter().map(|row| row.net))?)
    }
}

/// One line of an account's statement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StatementLine {
    /// The entry's accounting date.
    pub date: Date,
    /// The entry.
    pub entry_id: String,
    /// The entry's number, where the ledger numbers its journal.
    pub number: Option<String>,
    /// The entry's description.
    pub description: String,
    /// The codes of the accounts on the other side of the entry.
    pub counter_accounts: Vec<String>,
    /// The line's own text, in a detailed statement.
    pub memo: Option<String>,
    /// What it debits, else 0.
    pub debit: i64,
    /// What it credits, else 0.
    pub credit: i64,
    /// The running balance after this line, natural sign.
    pub balance: i64,
    /// The currency whose units these amounts are; `None` for base amounts across currencies.
    pub currency: Option<String>,
}
