//! What a check of the books reports.

use std::fmt;

use serde_json::{Map, Value};

use super::text::OneLine;

/// What a breach means for whoever reads it, and the exit code of a scheduled check.
///
/// Ordered by how serious it is: an integrity breach outranks a check that could not run, which outranks an attention
/// item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Severity {
    /// A state the crate allows that someone must act on, such as an overdraft left by a reversal.
    Attention,
    /// A check that could not run (or nothing to check): the books are not known to be sound.
    Unchecked,
    /// Rows that break a rule or changed after a close: a bypass, a bug or tampering.
    Integrity,
}

impl Severity {
    /// The severity as text: "integrity", "unchecked" or "attention".
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integrity => "integrity",
            Self::Unchecked => "unchecked",
            Self::Attention => "attention",
        }
    }

    /// 1 for integrity, 3 for unchecked, 4 for attention. 2 is left out: many tools use it for invalid arguments.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Integrity => 1,
            Self::Unchecked => 3,
            Self::Attention => 4,
        }
    }
}

/// One finding of a check.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Breach {
    /// The name of the check.
    pub invariant: String,
    /// The ledger it was found in; empty when no ledger was given.
    pub ledger_id: String,
    /// What is wrong, for logs and developers.
    pub message: String,
    /// The same as data: ids, codes and amounts.
    pub context: Map<String, Value>,
    /// How serious it is.
    pub severity: Severity,
}

impl Breach {
    /// A check lists at most this many breaches of one kind, then says it stopped.
    pub const LIST_LIMIT: usize = 1000;

    /// An integrity breach without context.
    pub fn new(invariant: impl Into<String>, ledger_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            invariant: invariant.into(),
            ledger_id: ledger_id.into(),
            message: message.into(),
            context: Map::new(),
            severity: Severity::Integrity,
        }
    }

    /// The same breach with another severity.
    #[must_use]
    pub fn severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }

    /// The same breach with one more value of context.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.context.insert(key.to_owned(), value.into());
        self
    }

    /// The marker a check adds after [`Breach::LIST_LIMIT`] breaches, so a capped list is never read as the total.
    pub fn truncated(invariant: impl Into<String>, ledger_id: impl Into<String>, what: &str) -> Self {
        let limit = Self::LIST_LIMIT;
        Self::new(invariant, ledger_id, format!("more than {limit} {what}; only the first {limit} are listed"))
            .with("truncated", true)
    }
}

/// The message as one line, also when an id in it holds a line break.
impl fmt::Display for Breach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        OneLine(&self.message).fmt(f)
    }
}

/// Everything a run of the checks found.
#[derive(Debug, Clone, PartialEq, Default)]
#[must_use]
#[non_exhaustive]
pub struct InvariantReport {
    /// The findings, by ledger, then by check.
    pub breaches: Vec<Breach>,
}

impl InvariantReport {
    /// Whether every check ran and passed.
    pub fn ok(&self) -> bool {
        self.breaches.is_empty()
    }

    /// The most serious severity reported, or `None` when every check passed.
    pub fn worst(&self) -> Option<Severity> {
        self.breaches.iter().map(|b| b.severity).max()
    }

    /// The exit code for a scheduler that reads only that: 0 every check passed; 1 an integrity breach; 3 a check could
    /// not run, or nothing was checked; 4 only states someone must act on. The worst finding decides.
    pub fn exit_code(&self) -> u8 {
        self.worst().map_or(0, Severity::exit_code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_severity_decides_the_exit_code() {
        let report = |found: &[Severity]| InvariantReport {
            breaches: found.iter().map(|s| Breach::new("check", "ledger", "found").severity(*s)).collect(),
        };
        assert!(report(&[]).ok());
        for (found, code) in [
            (&[][..], 0),
            (&[Severity::Attention], 4),
            (&[Severity::Attention, Severity::Unchecked], 3),
            (&[Severity::Unchecked, Severity::Integrity, Severity::Attention], 1),
        ] {
            assert_eq!(code, report(found).exit_code(), "{found:?}");
        }
    }
}
