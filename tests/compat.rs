//! What the PHP package did, operation by operation, on the crate: results, refusals and every stored row. The recordings
//! and how to make them again: compat/README.md.
#![cfg(all(feature = "postgres", feature = "sqlite"))]

mod common;

#[path = "../compat/rust/books.rs"]
#[allow(dead_code)]
mod books;
#[path = "../compat/rust/comparison.rs"]
#[allow(dead_code)]
mod comparison;
#[path = "../compat/rust/dump.rs"]
mod dump;
#[path = "../compat/rust/link.rs"]
#[allow(dead_code)]
mod link;
#[path = "../compat/rust/names.rs"]
mod names;
#[path = "../compat/rust/runner.rs"]
#[allow(dead_code)]
mod runner;

use common::{Kind, TestDb, db_tests};
use comparison::Comparison;
use link::Link;
use serde_json::{Value, json};

type Failure = Box<dyn std::error::Error + Send + Sync>;

fn recorded(kind: Kind) -> impl Iterator<Item = Value> {
    let on = if kind == Kind::Sqlite { "sqlite" } else { "postgres" };
    let lines = include_str!("fixtures/compat.jsonl").lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    lines.filter(move |line| line["on"].as_array().unwrap().contains(&on.into()))
}

fn link(db: &mut TestDb) -> Link<'_> {
    match db {
        TestDb::Sqlite(c) => Link::Sqlite(c),
        TestDb::Postgres(c, _) => Link::Postgres(c),
    }
}

db_tests! {
    async fn the_crate_does_what_php_did(mut db: TestDb) {
        let mut comparison = Comparison::default();
        for line in recorded(db.kind()) {
            let mut link = link(&mut db);
            books::clear(&mut link).await.unwrap();
            let actual = books::run(&mut link, &line["scenario"]).await.unwrap();
            let differences = comparison.differences(&line["scenario"], &line["expected"], &actual);
            assert!(differences.is_empty(), "{}: {:#?}", line["scenario"]["name"], differences[0]);
        }
        assert!(comparison.operations > 2000, "only {} operations were compared", comparison.operations);
        // Books that PHP had begun: a retry of what it wrote finds the entry.
        assert!(comparison.replays > 40, "only {} replays", comparison.replays);
    }
}

/// A comparison that cannot fail would prove nothing: a change of any value PHP recorded must be seen.
#[test]
fn a_change_of_any_recorded_value_is_seen() {
    fn leaves(value: &mut Value, change: &mut impl FnMut(&mut Value)) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(|v| leaves(v, change)),
            Value::Object(fields) => {
                // Not what PHP did, or not compared: the names of the columns, and the texts of refusals.
                let is_error = fields.contains_key("error");
                let named = fields.iter_mut().filter(|(key, _)| {
                    !matches!(key.as_str(), "columns" | "driver_message" | "cut_short")
                        && !(is_error && *key == "message")
                });
                named.for_each(|(_, v)| leaves(v, change));
            }
            leaf => change(leaf),
        }
    }
    let line = recorded(Kind::Sqlite).find(|line| line["scenario"]["name"] == "everyday").unwrap();
    let (scenario, expected) = (&line["scenario"], &line["expected"]);
    let mut count = 0;
    for part in ["results", "tables"] {
        leaves(&mut expected[part].clone(), &mut |_| count += 1);
    }
    let mut unseen = Vec::new();
    for n in (0..count).step_by(7) {
        let mut changed = expected.clone();
        let mut at = 0;
        let mut before = Value::Null;
        for part in ["results", "tables"] {
            leaves(&mut changed[part], &mut |leaf| {
                if at == n {
                    before = leaf.clone();
                    *leaf = match &*leaf {
                        Value::Number(n) => (n.as_i64().unwrap() + 1).into(),
                        Value::Bool(b) => (!b).into(),
                        _ => json!("changed"),
                    };
                }
                at += 1;
            });
        }
        if Comparison::default().differences(scenario, expected, &changed).is_empty() {
            unseen.push((n, before));
        }
    }
    assert!(count > 1000 && unseen.is_empty(), "{count} values, unseen: {unseen:?}");
}
