//! Runs scenarios on the crate and compares it with the PHP package: see compat/README.md.
//!
//! ```sh
//! compat run [--database=sqlite] < scenarios.jsonl > results.jsonl
//! compat compare scenarios.jsonl expected.jsonl actual.jsonl [--all]
//! compat replays scenarios.jsonl results.jsonl > turns.jsonl
//! compat alternate --database=... --php="php run.php --package=..." [--first=php] < turns.jsonl > results.jsonl
//! compat record --postgres=... --php="php run.php --package=..." [--hand-over=name,name] < scenarios.jsonl > recorded.jsonl
//! ```

mod alternation;
mod books;
mod comparison;
mod dump;
mod link;
mod names;
mod php;
mod recording;
mod runner;

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Write as _};

use serde_json::Value;

use comparison::Comparison;
use link::Database;

pub type Failure = Box<dyn std::error::Error + Send + Sync>;

type Lines = Box<dyn Iterator<Item = Result<Value, Failure>>>;

fn lines(input: impl io::Read + 'static) -> Lines {
    Box::new(BufReader::new(input).lines().map(|line| Ok(serde_json::from_str(&line?)?)))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| args.iter().find_map(|a| a.strip_prefix(&format!("--{name}="))).map(str::to_owned);
    let files: Vec<&String> = args.iter().skip(1).filter(|a| !a.starts_with("--")).collect();
    let database = option("database").unwrap_or_else(|| "sqlite".into());
    let mut out = io::stdout().lock();
    match args.first().map(String::as_str) {
        Some("run") => {
            let mut open = Database::open(&database).await?;
            for scenario in lines(io::stdin()) {
                books::reset(&mut open, &database).await?;
                writeln!(out, "{}", books::run(&mut open.link(), &scenario?).await?)?;
            }
        }
        Some("compare") if files.len() == 3 => {
            let [scenarios, expected, actual] = [0, 1, 2].map(|i| File::open(files[i]).map(lines));
            if !compare(scenarios?, expected?, actual?, args.iter().any(|a| a == "--all"))? {
                std::process::exit(1);
            }
        }
        Some("replays") if files.len() == 2 => {
            for (scenario, results) in lines(File::open(files[0])?).zip(lines(File::open(files[1])?)) {
                writeln!(out, "{}", alternation::with_replays(scenario?, &results?))?;
            }
        }
        Some("alternate") => {
            let php = option("php").ok_or("--php is the command that runs php/run.php")?;
            let first = option("first").unwrap_or_else(|| "php".into());
            let mut turns = alternation::Alternation::start(&database, &php, first == "php")?;
            for scenario in lines(io::stdin()) {
                writeln!(out, "{}", turns.run(&scenario?).await?)?;
            }
            eprintln!("{}", turns.summary());
        }
        Some("record") => {
            let php = option("php").ok_or("--php is the command that runs php/run.php")?;
            let postgres = option("postgres").ok_or("--postgres is the URL of a database to wipe")?;
            let hand_over = option("hand-over").unwrap_or_default();
            let mut recording = recording::Recording::start(&php, &postgres)?;
            for scenario in lines(io::stdin()) {
                let scenario = scenario?;
                let mut recorded = recording.record(&scenario)?;
                if hand_over.split(',').any(|name| scenario["name"] == name) {
                    recorded.extend(recording.hand_over(&scenario)?);
                }
                for line in recorded {
                    writeln!(out, "{line}")?;
                }
            }
        }
        _ => return Err("run, compare, replays, alternate or record: see compat/README.md".into()),
    }
    Ok(())
}

/// Prints the first difference of each scenario, or all of them, and what was compared. `true` when there is none.
fn compare(scenarios: Lines, mut expected: Lines, mut actual: Lines, all: bool) -> Result<bool, Failure> {
    let short = |value: &Value| {
        let text = value.to_string();
        if text.chars().count() > 700 { format!("{} ...", text.chars().take(700).collect::<String>()) } else { text }
    };
    let mut comparison = Comparison::default();
    let (mut count, mut different) = (0, 0);
    for scenario in scenarios {
        let scenario = scenario?;
        let (expected, actual) = (expected.next().ok_or("too few results")??, actual.next().ok_or("too few results")??);
        if scenario["name"] != expected["name"] || scenario["name"] != actual["name"] {
            return Err(format!(
                "not the same scenarios: {}, {}, {}",
                scenario["name"], expected["name"], actual["name"]
            )
            .into());
        }
        count += 1;
        let differences = comparison.differences(&scenario, &expected, &actual);
        different += usize::from(!differences.is_empty());
        for d in differences.iter().take(if all { usize::MAX } else { 1 }) {
            println!("{} {}", scenario["name"].as_str().unwrap_or_default(), d.at);
            if d.at.starts_with(|c: char| c.is_ascii_digit()) {
                let op = d.at.split('.').fold(&scenario, |op, i| &op["ops"][i.parse::<usize>().unwrap_or(0)]);
                println!("    {}", short(op));
            }
            println!("    {}\n    expected {}\n    actual   {}", d.path, short(&d.expected), short(&d.actual));
        }
    }
    for ((error, expected, actual), (n, example)) in &comparison.wording {
        println!("other words {n} times, {error}: \"{expected}\" is \"{actual}\" in: {example}");
    }
    for (what, n) in &comparison.untypable {
        println!("does not compile, {n} times: {what}");
    }
    for (what, n) in &comparison.allowed {
        println!("deliberate difference, {n} times: {what}");
    }
    if comparison.left > 0 {
        println!("{} scenarios were left at a deliberate difference that wrote other books", comparison.left);
    }
    let refusals: Vec<String> = comparison.refusals.iter().map(|(error, n)| format!("{error} {n}")).collect();
    println!("refused by both: {}", refusals.join(", "));
    if comparison.replays > 0 {
        println!("answered with the entry that was there: {} replays", comparison.replays);
    }
    println!(
        "{different} of {count} scenarios differ ({} operations, {} table rows, {} values compared)",
        comparison.operations, comparison.rows, comparison.values
    );
    Ok(different == 0)
}
