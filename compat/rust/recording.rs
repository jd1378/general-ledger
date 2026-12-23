//! What PHP did, recorded for `tests/compat.rs`, which runs without PHP.

use serde_json::{Value, json};

use crate::Failure;
use crate::alternation::with_replays;
use crate::comparison::Comparison;
use crate::php::Php;

pub struct Recording {
    sqlite: Php,
    postgres: Php,
}

impl Recording {
    pub fn start(php: &str, postgres: &str) -> Result<Self, Failure> {
        Ok(Self { sqlite: Php::start(php, "sqlite")?, postgres: Php::start(php, postgres)? })
    }

    /// The lines `{"on": [database], "scenario", "expected"}`: one when PHP did the same on both databases.
    pub fn record(&mut self, scenario: &Value) -> Result<Vec<Value>, Failure> {
        let line = |on: &[&str], expected: Value| json!({"on": on, "scenario": scenario, "expected": expected});
        let on_sqlite = self.sqlite.ask(scenario)?;
        if scenario["only"] == "sqlite" {
            return Ok(vec![line(&["sqlite"], on_sqlite)]);
        }
        let on_postgres = self.postgres.ask(scenario)?;
        let mut comparison = Comparison::default();
        let same = comparison.differences(scenario, &on_sqlite, &on_postgres).is_empty()
            && comparison.allowed.is_empty()
            && comparison.wording.keys().all(|(error, ..)| error == "Database");
        Ok(if same {
            vec![line(&["sqlite", "postgres"], on_sqlite)]
        } else {
            vec![line(&["sqlite"], on_sqlite), line(&["postgres"], on_postgres)]
        })
    }

    /// Books PHP wrote halfway, as rows, and what it did from there on: the other half of the scenario, then every entry
    /// of the first half posted once more.
    pub fn hand_over(&mut self, scenario: &Value) -> Result<Vec<Value>, Failure> {
        let ops = scenario["ops"].as_array().ok_or("no operations")?;
        let (first, second) = ops.split_at(ops.len() / 2);
        let mut lines = Vec::new();
        for (on, php) in [("sqlite", &mut self.sqlite), ("postgres", &mut self.postgres)] {
            let mut half = json!({"name": scenario["name"], "config": scenario["config"], "ops": first});
            let books = php.ask(&merged(&half, json!({"keep": true, "export": true})))?;
            half = with_replays(half, &books);
            let again = half["ops"].as_array().map_or(&[][..], |ops| &ops[first.len()..]);
            let rest = json!({
                "name": format!("{}, from the middle on", scenario["name"].as_str().unwrap_or_default()),
                "ops": ([second, again].concat()), "state": books["state"],
            });
            let expected = php.ask(&rest)?;
            let scenario = merged(&rest, json!({"rows": books["rows"]}));
            lines.push(json!({"on": [on], "scenario": scenario, "expected": expected}));
        }
        Ok(lines)
    }
}

fn merged(value: &Value, more: Value) -> Value {
    let mut value = value.clone();
    if let (Some(fields), Value::Object(more)) = (value.as_object_mut(), more) {
        fields.extend(more);
    }
    value
}
