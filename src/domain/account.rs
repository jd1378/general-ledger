//! Accounts and the rules they put on postings.

use jiff::Timestamp;

use super::ints;
use crate::error::Result;

/// What an account holds; it decides which side "up" is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountType {
    /// Something the business has: cash, receivables, stock.
    Asset,
    /// Something it owes: payables, tax, users' balances.
    Liability,
    /// What belongs to its owners.
    Equity,
    /// What it earned.
    Revenue,
    /// What that cost.
    Expense,
}

impl AccountType {
    /// Every type.
    pub const ALL: [Self; 5] = [Self::Asset, Self::Liability, Self::Equity, Self::Revenue, Self::Expense];

    /// The stored text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Liability => "liability",
            Self::Equity => "equity",
            Self::Revenue => "revenue",
            Self::Expense => "expense",
        }
    }

    /// The type stored as `text`, or `None`.
    pub fn from_stored(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == text)
    }

    /// The one place direction is decided.
    pub fn is_debit_normal(self) -> bool {
        match self {
            Self::Asset | Self::Expense => true,
            Self::Liability | Self::Equity | Self::Revenue => false,
        }
    }

    /// Balance-sheet accounts carry their balance across fiscal years; revenue and expense accounts are closed into
    /// equity at year end.
    pub fn is_permanent(self) -> bool {
        match self {
            Self::Asset | Self::Liability | Self::Equity => true,
            Self::Revenue | Self::Expense => false,
        }
    }

    /// Whether "increase" posts to the debit side. A contra account increases on the opposite side of its type.
    pub fn increases_on_debit(self, contra: bool) -> bool {
        self.is_debit_normal() != contra
    }

    /// A signed ledger sum (debit positive) as the balance a reader expects: positive when the account holds what it
    /// normally holds (for a contra account, the opposite of its type).
    pub fn natural_balance(self, signed_sum: i64, contra: bool) -> Result<i64> {
        if self.increases_on_debit(contra) { Ok(signed_sum) } else { ints::neg(signed_sum) }
    }
}

/// Whether rows on an account name a party: the customer, user or supplier a row belongs to. "User USDT balances" is one
/// account; the party says which user's share a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PartyRule {
    /// A party is refused (most accounts): a stray party is a mistake.
    #[default]
    None,
    /// A party may be given, e.g. revenue you want to report per customer.
    Optional,
    /// Every row needs a party: receivables, payables, user balances.
    Required,
}

impl PartyRule {
    /// Every rule.
    pub const ALL: [Self; 3] = [Self::None, Self::Optional, Self::Required];

    /// The stored text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Optional => "optional",
            Self::Required => "required",
        }
    }

    /// The rule stored as `text`, or `None`.
    pub fn from_stored(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == text)
    }
}

/// The rules that decide which rows an account takes and which side "up" is. Fixed once the account has a transfer,
/// except that `never_negative` can still be turned on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRules {
    /// `false` is a group (header) account: nothing posts to it.
    pub is_postable: bool,
    /// Whether rows name a party.
    pub parties: PartyRule,
    /// Only rows in this currency (a USDT wallet, a USD bank).
    pub fixed_currency: Option<String>,
    /// Goes up on the opposite side of its type (accumulated depreciation, sales returns).
    pub contra: bool,
    /// Ordinary postings may not take the balance, per currency and party, below zero.
    pub never_negative: bool,
}

impl Default for AccountRules {
    fn default() -> Self {
        Self { is_postable: true, parties: PartyRule::None, fixed_currency: None, contra: false, never_negative: false }
    }
}

/// An account of a ledger's chart.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Account {
    /// A lower-case ULID.
    pub id: String,
    /// The ledger it belongs to.
    pub ledger_id: String,
    /// The stable key that postings name. Never changes.
    pub code: String,
    /// For people.
    pub name: String,
    /// Never changes.
    pub account_type: AccountType,
    /// The group account above it.
    pub parent_id: Option<String>,
    /// What it takes.
    pub rules: AccountRules,
    /// Re-measured by a revaluation. Only assets and liabilities.
    pub revaluable: bool,
    /// Set on an account nothing may be posted to any more.
    pub archived_at: Option<Timestamp>,
    /// The application's own data.
    pub meta: Option<serde_json::Value>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
}

impl Account {
    /// Whether "increase" posts a debit to this account.
    pub fn increases_on_debit(&self) -> bool {
        self.account_type.increases_on_debit(self.rules.contra)
    }

    /// A debit-positive signed sum as this account's natural balance.
    pub fn natural(&self, signed_sum: i64) -> Result<i64> {
        self.account_type.natural_balance(signed_sum, self.rules.contra)
    }

    /// Whether it is archived.
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_type_directions() {
        assert!(AccountType::Asset.is_debit_normal());
        assert!(!AccountType::Revenue.is_debit_normal());
        assert_eq!(100, AccountType::Revenue.natural_balance(-100, false).unwrap());
        // A contra revenue account (sales returns) normally holds a debit.
        assert_eq!(-100, AccountType::Revenue.natural_balance(-100, true).unwrap());
        assert_eq!(100, AccountType::Revenue.natural_balance(100, true).unwrap());
        assert!(!AccountType::Expense.is_permanent());
    }
}
