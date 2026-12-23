//! Checks the books and prints every breach. Run it on a schedule (daily is typical):
//!
//! ```text
//! DATABASE_URL=postgres://... cargo run --example verify [LEDGER_ID...]
//! ```
//!
//! It only reports: the books are never "fixed" by a job; a person posts the correcting entry.
//!
//! Exit codes, for schedulers that read only those: 0 every check passed; 1 an integrity breach; 3 a check could not
//! run, or nothing was checked; 4 only states someone must act on (an overdraft left by a reversal). The worst finding
//! decides.

use std::io::Write as _;
use std::process::ExitCode;

use general_ledger::{Accounting, Breach, Config, InvariantReport, Severity};
use sqlx::{Connection as _, PgConnection, SqliteConnection};

#[tokio::main]
async fn main() -> ExitCode {
    let ledger_ids: Vec<String> = std::env::args().skip(1).collect();
    // Not an argument: other users of the machine can read those, and the address may hold a password.
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("Set DATABASE_URL to the database of the books.");
        return ExitCode::from(Severity::Unchecked.exit_code());
    };
    ExitCode::from(run(&url, &ledger_ids).await)
}

/// The exit code of a check of `ledger_ids`, or of every ledger when there are none.
pub async fn run(url: &str, ledger_ids: &[String]) -> u8 {
    match check(url, ledger_ids).await {
        Ok(report) => {
            // A reader that stops early (`| head`) must not change the exit code.
            print(&report).ok();
            report.exit_code()
        }
        // Not 1: that is "integrity breach", not "could not run".
        Err(e) => {
            eprintln!("The check could not run: {e}");
            Severity::Unchecked.exit_code()
        }
    }
}

async fn check(url: &str, ledger_ids: &[String]) -> general_ledger::Result<InvariantReport> {
    // Use the application's own configuration here, with its calendars and its own invariants.
    let accounting = Accounting::new(Config::default());
    let ids: Vec<&str> = ledger_ids.iter().map(String::as_str).collect();
    let ids = (!ids.is_empty()).then_some(ids.as_slice());
    if url.starts_with("sqlite:") {
        accounting.verify(&mut SqliteConnection::connect(url).await?, ids).await
    } else {
        accounting.verify(&mut PgConnection::connect(url).await?, ids).await
    }
}

fn print(report: &InvariantReport) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    for breach in &report.breaches {
        let Breach { ledger_id, severity, invariant, message, .. } = breach;
        writeln!(out, "{ledger_id}\t{}\t{invariant}\t{message}", severity.as_str())?;
    }
    if report.ok() {
        return writeln!(out, "All accounting invariants hold.");
    }
    let count = |severity| report.breaches.iter().filter(|b| b.severity == severity).count();
    let counts: Vec<String> = [Severity::Integrity, Severity::Unchecked, Severity::Attention]
        .into_iter()
        .filter(|severity| count(*severity) > 0)
        .map(|severity| format!("{} {}", count(severity), severity.as_str()))
        .collect();
    writeln!(std::io::stderr(), "{}.", counts.join(", "))
}
