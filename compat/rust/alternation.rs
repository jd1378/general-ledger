//! PHP and Rust take turns on one database, each going on in what the other wrote.

use serde_json::{Value, json};

use crate::Failure;
use crate::link::Database;
use crate::php::Php;
use crate::runner::Runner;
use crate::{books, dump};

/// Operations that write one entry under an idempotency key.
const POSTINGS: [&str; 7] =
    ["post", "reverse", "hold_place", "hold_settle", "hold_release", "revalue", "year_end_close"];

/// The scenario, and after it every operation that wrote an entry once more, as "replays": the number it has. Each must
/// answer as a retry on the side that did not write the entry. Then each side checks the books ("by").
pub fn with_replays(mut scenario: Value, results: &Value) -> Value {
    let mut again = Vec::new();
    let mut at = Value::Null;
    let ops = scenario["ops"].as_array().cloned().unwrap_or_default();
    for (i, op) in ops.iter().enumerate() {
        if !op["at"].is_null() {
            at = op["at"].clone();
        }
        let result = &results["results"][i];
        let inside = op["ops"].as_array().into_iter().flatten().zip(result["ops"].as_array().into_iter().flatten());
        let written: Vec<(&Value, &Value)> =
            if result["end"] == "committed" { inside.collect() } else { vec![(op, result)] };
        for (op, result) in written {
            if result["created"] == true && POSTINGS.contains(&op["op"].as_str().unwrap_or_default()) {
                let mut op = op.clone();
                op["as"] = format!("again-{}", op["as"].as_str().unwrap_or_default()).into();
                op["replays"] = i.into();
                again.push(op);
            }
        }
    }
    for op in &mut again {
        op["at"] = at.clone();
    }
    // A scenario that only counts has more breaches than a check lists: which of them it lists is up to the database.
    let summary = ops.iter().any(|op| op["summary"] == true);
    again.extend(["php", "rust"].map(|by| json!({"op": "verify", "at": at, "by": by, "summary": summary})));
    scenario["ops"].as_array_mut().expect("operations").extend(again);
    scenario
}

pub struct Alternation {
    database: String,
    is_php_first: bool,
    php: Php,
    turns: usize,
    by_php: usize,
    by_rust: usize,
    across: usize,
}

impl Alternation {
    /// `is_php_first`: PHP creates the tables and empties them for each scenario, else the crate does.
    pub fn start(database: &str, php: &str, is_php_first: bool) -> Result<Self, Failure> {
        Ok(Self {
            database: database.into(),
            is_php_first,
            php: Php::start(php, database)?,
            turns: 0,
            by_php: 0,
            by_rust: 0,
            across: 0,
        })
    }

    pub fn summary(&self) -> String {
        format!(
            "{} turns; {} operations by PHP, {} by Rust; {} of them replays of what the other side wrote",
            self.turns, self.by_php, self.by_rust, self.across
        )
    }

    pub async fn run(&mut self, scenario: &Value) -> Result<Value, Failure> {
        let name = &scenario["name"];
        let mut random = Random::new(name.as_str().unwrap_or_default());
        let mut rust = Runner::new();
        rust.configure(&scenario["config"]);
        let mut state = rust.state();
        if self.is_php_first {
            // No state: empty the database.
            state =
                self.php.ask(&json!({"name": name, "config": scenario["config"], "ops": [], "keep": true}))?["state"]
                    .take();
        }
        let mut database = Database::open(&self.database).await?;
        if !self.is_php_first {
            books::reset(&mut database, &self.database).await?;
        }

        let ops = scenario["ops"].as_array().map_or(&[][..], Vec::as_slice);
        let mut sides: Vec<bool> = Vec::new();
        let mut is_php = random.below(2) == 0;
        while sides.len() < ops.len() {
            let written_by = |i: usize, sides: &[bool]| ops[i]["replays"].as_u64().map(|of| sides[of as usize]);
            let length = 1 + random.below(12);
            for _ in 0..length.min(ops.len() - sides.len()) {
                // A replay goes to the side that did not write the entry.
                let side = match ops[sides.len()]["by"].as_str() {
                    Some(by) => by == "php",
                    None => written_by(sides.len(), &sides).map_or(is_php, |by_php| !by_php),
                };
                sides.push(side);
            }
            is_php = !is_php;
        }
        self.across += ops.iter().filter(|op| !op["replays"].is_null()).count();

        let mut results = Vec::new();
        let mut from = 0;
        while from < ops.len() {
            let to = from + sides[from..].iter().take_while(|side| **side == sides[from]).count();
            self.turns += 1;
            if sides[from] {
                self.by_php += to - from;
                let segment = json!({"name": name, "ops": ops[from..to], "state": state, "keep": true});
                let mut answer = self.php.ask(&segment)?;
                results.append(answer["results"].as_array_mut().ok_or("no results")?);
                state = answer["state"].take();
            } else {
                self.by_rust += to - from;
                rust.resume(&mut database.link(), &state).await?;
                for op in &ops[from..to] {
                    results.push(rust.run(&mut database.link(), op).await?);
                }
                state = rust.state();
            }
            from = to;
        }
        // Both sides look at the end: they must see the same books.
        rust.resume(&mut database.link(), &state).await?;
        let tables = dump::tables(&mut database.link(), &mut rust.names).await?;
        let other = self.php.ask(&json!({"name": name, "ops": [], "state": state}))?["tables"].take();
        Ok(json!({"name": name, "results": results, "tables": tables, "other_tables": other}))
    }
}

/// Small and the same for the same scenario (xorshift).
struct Random(u64);

impl Random {
    fn new(seed: &str) -> Self {
        Self(
            seed.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
                | 1,
        )
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}
