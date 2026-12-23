//! Accounting periods and the certificate a closed one carries.

use jiff::Timestamp;
use jiff::civil::Date;
use sha2::{Digest as _, Sha256};

use super::json;
use super::reference::Reference;

/// What a period still takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PeriodStatus {
    /// Every posting.
    Open,
    /// Adjusting entries only; it can be reopened.
    SoftClosed,
    /// Nothing, for good.
    Closed,
}

impl PeriodStatus {
    /// The stored text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::SoftClosed => "soft_closed",
            Self::Closed => "closed",
        }
    }

    /// The status stored as `text`, or `None`.
    pub fn from_stored(text: &str) -> Option<Self> {
        [Self::Open, Self::SoftClosed, Self::Closed].into_iter().find(|s| s.as_str() == text)
    }
}

/// A period of a ledger that was posted to, prepared or closed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Period {
    /// A lower-case ULID.
    pub id: String,
    /// The ledger it belongs to.
    pub ledger_id: String,
    /// Its name in the ledger's calendar, e.g. "2026-12" or "1405-09".
    pub key: String,
    /// The fiscal year it belongs to, e.g. "2026".
    pub fiscal_year: String,
    /// Its first day.
    pub starts_on: Date,
    /// The next period's first day.
    pub ends_before: Date,
    /// What it still takes.
    pub status: PeriodStatus,
    /// The latest soft close; a reopen leaves it on record.
    pub soft_closed_at: Option<Timestamp>,
    /// Who soft-closed it.
    pub soft_closed_by: Option<Reference>,
    /// The latest reopen.
    pub reopened_at: Option<Timestamp>,
    /// Who reopened it.
    pub reopened_by: Option<Reference>,
    /// The hard close.
    pub closed_at: Option<Timestamp>,
    /// Who hard-closed it.
    pub closed_by: Option<Reference>,
    /// How many entries it held when it was hard-closed.
    pub entry_count: Option<i64>,
    /// The hash over what it held when it was hard-closed.
    pub checksum: Option<String>,
    /// When its row was created.
    pub created_at: Option<Timestamp>,
}

impl Period {
    /// Whether it is hard-closed.
    pub fn is_closed(&self) -> bool {
        self.status == PeriodStatus::Closed
    }

    /// Whether it is soft-closed.
    pub fn is_soft_closed(&self) -> bool {
        self.status == PeriodStatus::SoftClosed
    }
}

/// What one balance of a period sums to: a row of its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PeriodTotal {
    pub(crate) account_id: String,
    pub(crate) currency: String,
    /// "" or "type:id".
    pub(crate) party_key: String,
    pub(crate) net_amount: i64,
    pub(crate) base_debit: i64,
    pub(crate) base_credit: i64,
}

/// What a closed period held at the instant it closed. Hashed as the rows arrive, so a period with a million parties is
/// never held in memory. The rows come in byte order of (account, currency, party key).
pub(crate) struct Certificate(Sha256);

impl Certificate {
    pub(crate) fn new(entry_count: i64) -> Self {
        Self(Sha256::new_with_prefix(format!("[{entry_count}]")))
    }

    pub(crate) fn add(&mut self, row: &PeriodTotal) {
        // One JSON array per row: no party id can imitate a separator.
        self.0.update(format!(
            "\n[{},{},{},{},{},{}]",
            json::string(&row.account_id),
            json::string(&row.currency),
            json::string(&row.party_key),
            row.net_amount,
            row.base_debit,
            row.base_credit
        ));
    }

    pub(crate) fn checksum(self) -> String {
        json::hex(&self.0.finalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hash is what PeriodCertificate::of() of the PHP package gives for the same rows.
    #[test]
    fn a_certificate_is_that_of_the_php_package() {
        let row = |account: &str, party: &str, net_amount, base_debit, base_credit| PeriodTotal {
            account_id: account.into(),
            currency: "USD".into(),
            party_key: party.into(),
            net_amount,
            base_debit,
            base_credit,
        };
        let mut certificate = Certificate::new(3);
        certificate.add(&row("a", "user:ü/1", -5, 0, 5));
        certificate.add(&row("b", "", 5, 5, 0));
        assert_eq!("282230484ea900a4517ed269883da71c47182f1e19f9b3c44a827b5b48202805", certificate.checksum());
    }

    #[test]
    fn a_certificate_checksum_cannot_collide_through_party_ids() {
        let checksum = |rows: &[(&str, i64)]| {
            let mut certificate = Certificate::new(2);
            for (party, net_amount) in rows {
                certificate.add(&PeriodTotal {
                    account_id: "acc".into(),
                    currency: "USD".into(),
                    party_key: (*party).into(),
                    net_amount: *net_amount,
                    base_debit: 0,
                    base_credit: 0,
                });
            }
            certificate.checksum()
        };

        let one_row = checksum(&[("T:x\", 1, 0, 0]\n[\"acc\", \"USD\", \"T:y", 5)]);
        assert_ne!(one_row, checksum(&[("T:x", 1), ("T:y", 5)]));
        // As this crate writes a row, without the spaces.
        let one_row = checksum(&[("T:x\",1,0,0]\n[\"acc\",\"USD\",\"T:y", 5)]);
        assert_ne!(one_row, checksum(&[("T:x", 1), ("T:y", 5)]));
    }
}
