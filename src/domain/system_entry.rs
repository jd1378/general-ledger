//! Entries the crate builds itself.

use jiff::civil::Date;
use serde_json::Value;

use super::json;
use super::pairer::{PairedTransfer, ResolvedLine};
use super::reference::Reference;

/// What a [`SystemEntry`] moves.
#[derive(Debug, Clone)]
pub(crate) enum Body {
    /// Lines balanced per currency, still to be paired.
    Lines(Vec<ResolvedLine>),
    /// Paired already: a reversal mirrors stored rows.
    Transfers(Vec<PairedTransfer>),
}

/// A reversal, a revaluation or a year-end close. It skips the checks of a draft (whether an account is postable, archived,
/// takes the party or is the exchange account): the crate builds the lines, and a revaluation or a year-end close must
/// still reach archived accounts and the exchange account. Not public, and a draft refuses the reserved source types.
#[derive(Debug, Clone)]
pub(crate) struct SystemEntry {
    pub(crate) source: Reference,
    pub(crate) purpose: String,
    pub(crate) date: Date,
    pub(crate) description: String,
    pub(crate) body: Body,
    pub(crate) adjusting: bool,
    pub(crate) actor: Option<Reference>,
    pub(crate) reverses_entry_id: Option<String>,
    pub(crate) meta: Option<Value>,
}

impl SystemEntry {
    pub(crate) fn fingerprint(&self) -> String {
        let party = |line: &ResolvedLine| {
            let party = line.party.as_ref();
            format!(
                "{},{}",
                json::opt_string(party.map(|p| p.kind.as_str())),
                json::opt_string(party.map(|p| p.id.as_str()))
            )
        };
        let parts = match &self.body {
            Body::Transfers(transfers) => transfers
                .iter()
                .map(|t| {
                    format!(
                        "[\"t\",{},{},{},{},{},{},{},{}]",
                        json::string(&t.debit.account_code),
                        party(&t.debit),
                        json::string(&t.credit.account_code),
                        party(&t.credit),
                        json::string(&t.currency),
                        t.amount,
                        t.base_amount,
                        json::string(t.kind.as_str())
                    )
                })
                .collect(),
            Body::Lines(lines) => lines
                .iter()
                .map(|l| {
                    format!(
                        "[\"l\",{},{},{},{},{},{}]",
                        json::string(&l.account_code),
                        party(l),
                        json::string(&l.currency),
                        l.amount,
                        l.base_amount,
                        json::string(l.kind.as_str())
                    )
                })
                .collect(),
        };
        json::fingerprint(
            &format!("\"v4\",{},{}", json::opt_string(self.reverses_entry_id.as_deref()), self.adjusting),
            parts,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::pairer::TransferKind;
    use super::*;
    use jiff::civil::date;

    fn line(
        code: &str,
        amount: i64,
        base_amount: i64,
        party: Option<(&str, &str)>,
        kind: TransferKind,
    ) -> ResolvedLine {
        ResolvedLine {
            account_code: code.into(),
            currency: "USDT".into(),
            amount,
            base_amount,
            party: party.map(|(kind, id)| Reference::new(kind, id)),
            memo: None,
            kind,
        }
    }

    fn entry(body: Body, adjusting: bool, reverses: Option<&str>) -> SystemEntry {
        SystemEntry {
            source: Reference::new("s", 1),
            purpose: "p".into(),
            date: date(2026, 3, 10),
            description: "x".into(),
            body,
            adjusting,
            actor: None,
            reverses_entry_id: reverses.map(Into::into),
            meta: None,
        }
    }

    /// The hashes are what SystemEntry::fingerprint() of the PHP package gives for the same rows.
    #[test]
    fn fingerprints_are_those_of_the_php_package() {
        use TransferKind::*;
        let lines =
            Body::Lines(vec![line("b", 0, -5, Some(("user", "ü/1")), Revaluation), line("a", 0, 5, None, Closing)]);
        assert_eq!(
            "1f98f0611159c229823e2dfca45db4288bf99f42867e2bbacf69068e4c23b0d1",
            entry(lines, true, None).fingerprint()
        );

        let pair = |debit: ResolvedLine, credit: ResolvedLine, kind| PairedTransfer {
            currency: "USDT".into(),
            amount: debit.amount,
            base_amount: debit.base_amount,
            debit,
            credit,
            kind,
        };
        let transfers = Body::Transfers(vec![
            pair(line("a", 5, 6, Some(("user", "1")), Normal), line("b", -5, -6, None, Normal), Exchange),
            pair(line("10", 1, 2, None, Normal), line("b", -1, -2, Some(("u", "2")), Normal), ExchangeResult),
        ]);
        assert_eq!(
            "f543969936d1be022928c7f492f616a7e7c62390c7896395af94caa6d25ccaf1",
            entry(transfers, false, Some("01mah")).fingerprint()
        );
    }
}
