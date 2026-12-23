//! Lines with their side decided, and the transfers they are stored as.

use std::collections::BTreeMap;

use super::reference::Reference;

/// Why a transfer row exists. Only `Normal` comes from lines you write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TransferKind {
    /// A line as written.
    Normal,
    /// Generated: nets a currency exchange through the exchange account.
    Exchange,
    /// Generated: conversion rounding absorbed by the exchange account.
    Rounding,
    /// A declared exchange gain or loss.
    ExchangeResult,
    /// A revaluation of a balance in another currency.
    Revaluation,
    /// The year-end close.
    Closing,
}

impl TransferKind {
    /// Every kind, in the order the PHP package lists them.
    pub const ALL: [Self; 6] =
        [Self::Normal, Self::Exchange, Self::Rounding, Self::ExchangeResult, Self::Revaluation, Self::Closing];

    /// The stored text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Exchange => "exchange",
            Self::Rounding => "rounding",
            Self::ExchangeResult => "exchange_result",
            Self::Revaluation => "revaluation",
            Self::Closing => "closing",
        }
    }

    /// The kind stored as `text`, or `None`.
    pub fn from_stored(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

/// A line with its side decided: signed, debit-positive amounts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResolvedLine {
    /// The account's code.
    pub account_code: String,
    /// The currency `amount` is in.
    pub currency: String,
    /// Signed, debit > 0, minor units of `currency`.
    pub amount: i64,
    /// Signed, debit > 0, the line's effect in the base currency.
    pub base_amount: i64,
    /// The customer, user or supplier the line is for.
    pub party: Option<Reference>,
    /// The line's own text.
    pub memo: Option<String>,
    /// Why the line exists.
    pub kind: TransferKind,
}

impl ResolvedLine {
    /// Whether the line is on the debit side.
    pub fn is_debit(&self) -> bool {
        self.amount > 0 || (self.amount == 0 && self.base_amount > 0)
    }

    /// "type:id", or "" without a party.
    pub(crate) fn party_key(&self) -> String {
        self.party.as_ref().map(|p| format!("{}:{}", p.kind, p.id)).unwrap_or_default()
    }

    /// PHP sorts these keys as byte strings, and `str` compares by byte too: the same lines give the same transfers
    /// on both sides.
    fn sort_key(&self) -> String {
        [
            if self.is_debit() { "0" } else { "1" },
            &self.account_code,
            &self.party_key(),
            &format!("{:020}", self.amount.unsigned_abs()),
            &format!("{:020}", self.base_amount.unsigned_abs()),
            // A missing memo sorts apart from an empty one, so the stored memos do not depend on input order either.
            &self.memo.as_ref().map_or_else(|| "0".to_owned(), |memo| format!("1{memo}")),
            self.kind.as_str(),
        ]
        .join("\x1f")
    }
}

/// A transfer about to be stored (or shown by a preview). Amounts are never negative.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PairedTransfer {
    /// The line it debits.
    pub debit: ResolvedLine,
    /// The line it credits.
    pub credit: ResolvedLine,
    /// The currency `amount` is in.
    pub currency: String,
    /// How much of `currency` moves.
    pub amount: i64,
    /// What that moves in the base currency.
    pub base_amount: i64,
    /// Why the row exists.
    pub kind: TransferKind,
}

/// Lines that cannot be stored as transfers, and why.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unpairable(pub(crate) String);

/// What a line still has to give: its units and base amount, both unsigned.
struct Remaining<'a> {
    line: &'a ResolvedLine,
    units: i64,
    base: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Units,
    Base,
}

impl Remaining<'_> {
    fn left(&self, pass: Pass) -> i64 {
        match pass {
            Pass::Units => self.units,
            Pass::Base => self.base,
        }
    }
}

/// Turns lines balanced per currency, in amount and base amount, into balanced transfers. Deterministic (the same set
/// of lines always gives the same transfers, whatever order they were written in), integer-only and without
/// multiplication. A line of `i64::MIN` (whose negation does not fit) and a balance paired with itself are refused.
///
/// Per currency, debit lines are matched against credit lines twice:
///   A. on units: each step moves min(units left) and min(base left);
///   B. on base left over (rounding, exchange results, revaluation): rows of amount 0.
///
/// Which debit ends up paired with which credit carries no meaning; readers work from the entry, never from the
/// pairing.
pub(crate) fn pair(lines: &[ResolvedLine]) -> Result<Vec<PairedTransfer>, Unpairable> {
    let mut by_currency: BTreeMap<&str, Vec<&ResolvedLine>> = BTreeMap::new();
    for line in lines {
        if line.amount == i64::MIN || line.base_amount == i64::MIN {
            return Err(Unpairable("A line amount does not fit a 64-bit integer once negated.".into()));
        }
        if line.amount == 0 && line.base_amount == 0 {
            continue;
        }
        if line.amount.signum() * line.base_amount.signum() < 0 {
            return Err(Unpairable("A line cannot move units and base amount in opposite directions.".into()));
        }
        by_currency.entry(&line.currency).or_default().push(line);
    }

    let mut out = Vec::new();
    for (currency, mut group) in by_currency {
        group.sort_by_cached_key(|line| line.sort_key());
        let (mut debits, mut credits): (Vec<_>, Vec<_>) = group
            .into_iter()
            .map(|line| Remaining { line, units: line.amount.abs(), base: line.base_amount.abs() })
            .partition(|r| r.line.is_debit());

        match_sides(&mut debits, &mut credits, currency, Pass::Units, &mut out)?;
        match_sides(&mut debits, &mut credits, currency, Pass::Base, &mut out)?;

        if debits.iter().chain(&credits).any(|r| r.units != 0 || r.base != 0) {
            return Err(Unpairable(format!("Lines in {currency} do not balance; nothing to pair them with.")));
        }
    }

    Ok(out)
}

fn match_sides(
    debits: &mut [Remaining<'_>],
    credits: &mut [Remaining<'_>],
    currency: &str,
    pass: Pass,
    out: &mut Vec<PairedTransfer>,
) -> Result<(), Unpairable> {
    let mut debits = debits.iter_mut().filter(|r| r.left(pass) != 0).peekable();
    let mut credits = credits.iter_mut().filter(|r| r.left(pass) != 0).peekable();
    while let (Some(debit), Some(credit)) = (debits.peek_mut(), credits.peek_mut()) {
        if debit.line.account_code == credit.line.account_code && debit.line.party == credit.line.party {
            // Callers never put one balance on both sides; a transfer to itself means they did.
            return Err(Unpairable(format!("Account {} would be paired with itself.", debit.line.account_code)));
        }
        let units = if pass == Pass::Units { debit.units.min(credit.units) } else { 0 };
        let base = debit.base.min(credit.base);
        debit.units -= units;
        credit.units -= units;
        debit.base -= base;
        credit.base -= base;
        out.push(PairedTransfer {
            debit: debit.line.clone(),
            credit: credit.line.clone(),
            currency: currency.to_owned(),
            amount: units,
            base_amount: base,
            kind: if debit.line.kind == TransferKind::Normal { credit.line.kind } else { debit.line.kind },
        });
        let (debit_done, credit_done) = (debit.left(pass) == 0, credit.left(pass) == 0);
        if debit_done {
            debits.next();
        }
        if credit_done {
            credits.next();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(code: &str, currency: &str, amount: i64, base_amount: i64) -> ResolvedLine {
        ResolvedLine {
            account_code: code.into(),
            currency: currency.into(),
            amount,
            base_amount,
            party: None,
            memo: None,
            kind: TransferKind::Normal,
        }
    }

    fn party_line(code: &str, currency: &str, amount: i64, base_amount: i64, id: &str) -> ResolvedLine {
        ResolvedLine { party: Some(Reference::new("user", id)), ..line(code, currency, amount, base_amount) }
    }

    fn codes(transfers: &[PairedTransfer]) -> Vec<(&str, &str, i64)> {
        transfers.iter().map(|t| (t.debit.account_code.as_str(), t.credit.account_code.as_str(), t.amount)).collect()
    }

    #[test]
    fn a_one_to_many_entry_pairs_the_obvious_way() {
        let t = pair(&[
            line("1200", "USD", 11_000, 11_000),
            line("4000", "USD", -10_000, -10_000),
            line("2300", "USD", -1_000, -1_000),
        ])
        .unwrap();

        assert_eq!(vec![("1200", "2300", 1_000), ("1200", "4000", 10_000)], codes(&t));
    }

    #[test]
    fn the_order_lines_are_written_in_does_not_matter() {
        let lines = [
            line("A", "USD", 500, 500),
            line("B", "USD", 700, 700),
            line("C", "USD", -900, -900),
            line("D", "USD", -300, -300),
        ];
        let mut reversed = lines.clone();
        reversed.reverse();

        assert_eq!(codes(&pair(&lines).unwrap()), codes(&pair(&reversed).unwrap()));
    }

    /// SplitMix64, so a failing run can be repeated.
    struct Rng(u64);

    impl Rng {
        fn between(&mut self, low: i64, high: i64) -> i64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            low + ((z ^ (z >> 31)) % (high - low + 1) as u64) as i64
        }

        fn split(&mut self, total: i64, parts: usize) -> Vec<i64> {
            let mut cuts: Vec<i64> = (1..parts).map(|_| self.between(0, total)).collect();
            cuts.sort_unstable();
            cuts.push(total);
            let mut previous = 0;
            cuts.into_iter().map(|cut| cut - std::mem::replace(&mut previous, cut)).collect()
        }
    }

    /// Property: for any lines balanced per currency in both amount and base amount, every transfer is non-negative
    /// and not empty, never meets one balance (account and party) on both sides, and the transfers reproduce every
    /// line exactly, party included.
    #[test]
    fn transfers_always_reproduce_the_lines() {
        let mut rng = Rng(42);
        for run in 0..500 {
            let mut lines = Vec::new();
            for currency in ["USD", "USDT"] {
                let (total, parts) = (rng.between(1, 1_000_000), rng.between(1, 5) as usize);
                let debits = rng.split(total, parts);
                let parts = rng.between(1, 5) as usize;
                let credits = rng.split(total, parts);
                let base = rng.between(0, 1_000_000);
                let debit_base = rng.split(base, debits.len());
                let credit_base = rng.split(base, credits.len());
                // Some lines share account W, told apart by party (a debit party never equals a credit party, so no
                // balance meets itself).
                for (side, sign, amounts, bases) in [("d", 1, &debits, &debit_base), ("c", -1, &credits, &credit_base)]
                {
                    for (i, (amount, base)) in amounts.iter().zip(bases).enumerate() {
                        lines.push(if rng.between(0, 1) == 1 {
                            party_line("W", currency, sign * amount, sign * base, &format!("{side}{i}"))
                        } else {
                            line(&format!("{}{i}", side.to_uppercase()), currency, sign * amount, sign * base)
                        });
                    }
                }
                // A base-only adjustment on both sides.
                let adjustment = rng.between(0, 50);
                if adjustment > 0 {
                    lines.push(line("ADJ+", currency, 0, adjustment));
                    lines.push(line("ADJ-", currency, 0, -adjustment));
                }
            }

            let mut rebuilt: BTreeMap<_, (i64, i64)> = BTreeMap::new();
            for t in pair(&lines).unwrap() {
                assert!(t.amount >= 0 && t.base_amount >= 0);
                assert!(t.amount > 0 || t.base_amount > 0);
                assert_ne!(
                    (&t.debit.account_code, t.debit.party_key()),
                    (&t.credit.account_code, t.credit.party_key())
                );
                for (line, sign) in [(&t.debit, 1), (&t.credit, -1)] {
                    let sums =
                        rebuilt.entry((line.account_code.clone(), line.party_key(), t.currency.clone())).or_default();
                    sums.0 += sign * t.amount;
                    sums.1 += sign * t.base_amount;
                }
            }
            let mut expected: BTreeMap<_, (i64, i64)> = BTreeMap::new();
            // A line of nothing is no transfer: PHP's version of this test never draws one, so it does not leave them
            // out.
            for l in lines.iter().filter(|l| l.amount != 0 || l.base_amount != 0) {
                let sums = expected.entry((l.account_code.clone(), l.party_key(), l.currency.clone())).or_default();
                sums.0 += l.amount;
                sums.1 += l.base_amount;
            }
            assert_eq!(expected, rebuilt, "run {run}");
        }
    }

    #[test]
    fn lines_it_cannot_store_are_refused() {
        for (what, lines) in [
            ("opposite directions", vec![line("A", "USD", 5, -5), line("B", "USD", -5, 5)]),
            ("unbalanced", vec![line("A", "USD", 5, 5), line("B", "USD", -4, -4)]),
            ("paired with itself", vec![line("A", "USD", 5, 5), line("A", "USD", -5, -5)]),
            (
                "i64::MIN",
                vec![
                    line("A", "USD", i64::MAX, i64::MAX),
                    line("B", "USD", 1, 1),
                    line("C", "USD", i64::MIN, i64::MIN),
                ],
            ),
        ] {
            assert!(pair(&lines).is_err(), "paired lines with {what}");
        }
    }

    #[test]
    fn one_account_pairs_between_two_parties() {
        let t = pair(&[party_line("2150", "USD", 5, 5, "1"), party_line("2150", "USD", -5, -5, "2")]).unwrap();

        let parties: Vec<_> = t.iter().map(|t| (t.debit.party_key(), t.credit.party_key())).collect();
        assert_eq!(vec![("user:1".to_owned(), "user:2".to_owned())], parties);
    }

    #[test]
    fn lines_differing_only_in_kind_pair_the_same_whatever_their_order() {
        let [a, b, c, d] = [
            line("1000", "USD", 100, 100),
            ResolvedLine { kind: TransferKind::Exchange, ..line("1000", "USD", 100, 100) },
            line("2000", "USD", -100, -100),
            line("3000", "USD", -100, -100),
        ];
        let shape = |lines: &[ResolvedLine]| -> Vec<_> {
            pair(lines).unwrap().into_iter().map(|t| (t.debit.account_code, t.credit.account_code, t.kind)).collect()
        };

        assert_eq!(shape(&[a.clone(), b.clone(), c.clone(), d.clone()]), shape(&[b, a, c, d]));
    }

    #[test]
    fn a_null_and_an_empty_memo_pair_the_same_whatever_their_order() {
        let [a, b, c] = [
            line("1200", "USD", 100, 100),
            ResolvedLine { memo: Some(String::new()), ..line("1200", "USD", 100, 100) },
            line("2000", "USD", -200, -200),
        ];
        let shape = |lines: &[ResolvedLine]| -> Vec<_> {
            pair(lines).unwrap().into_iter().map(|t| (t.debit.memo, t.amount)).collect()
        };

        assert_eq!(shape(&[a.clone(), b.clone(), c.clone()]), shape(&[b, a, c]));
    }
}
