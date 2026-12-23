//! Where two runs of one scenario differ.

use std::collections::BTreeMap;

use serde_json::Value;

/// One place where the runs differ.
#[derive(Debug)]
pub struct Difference {
    /// The number of the operation ("12", or "12.3" inside a transaction), or the table.
    pub at: String,
    pub path: String,
    pub expected: Value,
    pub actual: Value,
}

/// Compares runs, and counts what it lets pass.
#[derive(Debug, Default)]
pub struct Comparison {
    /// Operations compared.
    pub operations: usize,
    /// Operations both sides refused, by error.
    pub refusals: BTreeMap<String, usize>,
    /// Entries posted again, where both sides answered with the entry that was there.
    pub replays: usize,
    /// Table rows compared.
    pub rows: usize,
    /// Single values compared, in results and tables.
    pub values: usize,
    /// What the types of the crate rule out, with the error PHP gave.
    pub untypable: BTreeMap<String, usize>,
    /// Differences that PORTING.md lists, by what allows them.
    pub allowed: BTreeMap<&'static str, usize>,
    /// The same error in other words: the error and what the two texts say where they part, with an example.
    pub wording: BTreeMap<(String, String, String), (usize, String)>,
    /// Scenarios left at a deliberate difference that wrote other books.
    pub left: usize,
    series_has_nul: bool,
}

impl Comparison {
    /// The differences in the order of the scenario, the tables last.
    pub fn differences(&mut self, scenario: &Value, expected: &Value, actual: &Value) -> Vec<Difference> {
        let mut found = Vec::new();
        self.series_has_nul = has_nul(&scenario["config"]["series"]);
        let same_state = self.results(&scenario["ops"], &expected["results"], &actual["results"], "", &mut found);
        // Where one side wrote what the other refused, on purpose, the books go apart: nothing later can be compared.
        if same_state {
            self.tables(&expected["tables"], &actual["tables"], &mut found);
            if !actual["other_tables"].is_null() {
                self.tables(&expected["tables"], &actual["other_tables"], &mut found);
            }
        }
        found
    }

    /// `false` when a deliberate difference left other books behind.
    fn results(
        &mut self,
        ops: &Value,
        expected: &Value,
        actual: &Value,
        prefix: &str,
        found: &mut Vec<Difference>,
    ) -> bool {
        for (i, op) in ops.as_array().into_iter().flatten().enumerate() {
            let (at, expected, actual) = (format!("{prefix}{i}"), &expected[i], &actual[i]);
            if !op["ops"].is_null() && actual["ops"].is_array() {
                if !self.results(&op["ops"], &expected["ops"], &actual["ops"], &format!("{at}."), found) {
                    return false;
                }
                self.walk(&expected["end"], &actual["end"], &at, "end", found);
                continue;
            }
            self.operations += 1;
            self.replays +=
                usize::from(!op["replays"].is_null() && expected["created"] == false && actual["created"] == false);
            if let Some(reason) = actual["untypable"].as_str() {
                if let Some(error) = expected["error"].as_str() {
                    *self.untypable.entry(format!("{reason} ({error})")).or_default() += 1;
                } else if expected["skipped"].is_null() {
                    found.push(Difference {
                        at,
                        path: String::new(),
                        expected: expected.clone(),
                        actual: actual.clone(),
                    });
                }
                continue;
            }
            if let Some(reason) = self.deliberate(op, expected, actual) {
                *self.allowed.entry(reason).or_default() += 1;
                if expected["entry"].is_string() || expected["currency"].is_string() || expected["done"] == true {
                    // PHP wrote what the crate refused.
                    self.left += 1;
                    return false;
                }
                continue;
            }
            if op["op"] == "verify" && expected != actual {
                let actual = self.without_new_findings(actual);
                let (expected, actual) = self.without_overflows(expected, &actual);
                self.walk(&expected, &actual, &at, "", found);
                continue;
            }
            self.walk(expected, actual, &at, "", found);
        }
        true
    }

    fn walk(&mut self, expected: &Value, actual: &Value, at: &str, path: &str, found: &mut Vec<Difference>) {
        let join = |key: &str| if path.is_empty() { key.to_owned() } else { format!("{path}.{key}") };
        match (expected, actual) {
            (Value::Array(e), Value::Array(a)) => {
                for i in 0..e.len().max(a.len()) {
                    let (e, a) = (e.get(i).unwrap_or(&Value::Null), a.get(i).unwrap_or(&Value::Null));
                    self.walk(e, a, at, &join(&i.to_string()), found);
                }
            }
            // PHP has one kind of array: an empty map is an empty list.
            (Value::Array(e), Value::Object(a)) | (Value::Object(a), Value::Array(e))
                if e.is_empty() && a.is_empty() => {}
            (Value::Object(e), Value::Object(a)) => {
                if e.get("error") != a.get("error") {
                    found.push(Difference {
                        at: at.into(),
                        path: path.into(),
                        expected: expected.clone(),
                        actual: actual.clone(),
                    });
                    return;
                }
                if let Some(error) = e.get("error").and_then(Value::as_str) {
                    *self.refusals.entry(error.into()).or_default() += 1;
                    self.compare_wording(error, expected, actual);
                }
                let is_error = e.contains_key("error");
                for (key, value) in e {
                    if !is_error || !matches!(key.as_str(), "message" | "driver_message") {
                        self.walk(value, a.get(key).unwrap_or(&Value::Null), at, &join(key), found);
                    }
                }
                for (key, value) in a.iter().filter(|(key, _)| !e.contains_key(*key) && *key != "driver_message") {
                    self.walk(&Value::Null, value, at, &join(key), found);
                }
            }
            _ => {
                self.values += 1;
                if expected != actual {
                    found.push(Difference {
                        at: at.into(),
                        path: path.into(),
                        expected: expected.clone(),
                        actual: actual.clone(),
                    });
                }
            }
        }
    }

    /// A database error says the same when PHP's text has the server's message in it.
    fn compare_wording(&mut self, error: &str, expected: &Value, actual: &Value) {
        let (key, same) = if error == "Database" {
            // Laravel adds the connection and the statement.
            let text = |v: &Value| {
                let text = v["driver_message"].as_str().unwrap_or_default();
                text.split(" (Connection: ").next().unwrap_or_default().to_owned()
            };
            let message = text(actual).replace("error returned from database: ", "");
            let message =
                message.strip_prefix("(code: ").and_then(|m| m.split_once(") ")).map_or(&*message, |(_, m)| m);
            // sqlx adds the line of the server's source.
            let message = message.rsplit_once(" at line ").map_or(message, |(m, _)| m);
            ("driver_message", text(expected).contains(message))
        } else {
            ("message", expected["message"] == actual["message"])
        };
        if !same {
            let (expected, actual) = (&expected[key], &actual[key]);
            let words = |v: &Value| v.as_str().unwrap_or("(none)").split(' ').map(str::to_owned).collect::<Vec<_>>();
            let (mut e, mut a) = (words(expected), words(actual));
            while e.last().is_some_and(|word| a.last() == Some(word)) {
                e.pop();
                a.pop();
            }
            let same = e.iter().zip(&a).take_while(|(e, a)| e == a).count();
            let parting = (error.to_owned(), e[same..].join(" "), a[same..].join(" "));
            self.wording.entry(parting).or_insert_with(|| (0, actual.as_str().unwrap_or_default().into())).0 += 1;
        }
    }

    fn tables(&mut self, expected: &Value, actual: &Value, found: &mut Vec<Difference>) {
        for (table, wanted) in expected.as_object().into_iter().flatten() {
            let sorted = |rows: &Value| {
                let mut rows = rows["rows"].as_array().cloned().unwrap_or_default();
                // Entries and transfers come in the order written; the others have none.
                if table != "entries" && table != "transfers" {
                    rows.sort_by_cached_key(Value::to_string);
                }
                rows
            };
            let (rows, others) = (sorted(wanted), sorted(&actual[table]));
            let at = format!("table {table}");
            if rows.len() != others.len() {
                let path = "number of rows".into();
                found.push(Difference {
                    at: at.clone(),
                    path,
                    expected: rows.len().into(),
                    actual: others.len().into(),
                });
            }
            for (row, other) in rows.iter().zip(&others) {
                self.rows += 1;
                for (c, column) in wanted["columns"].as_array().into_iter().flatten().enumerate() {
                    self.values += 1;
                    let column = column.as_str().unwrap_or_default();
                    if !self.is_same_cell(column, &row[c], &other[c]) {
                        let path = format!("{}, {}: {column}", row[0], row[1]);
                        found.push(Difference {
                            at: at.clone(),
                            path,
                            expected: row[c].clone(),
                            actual: other[c].clone(),
                        });
                    }
                }
            }
        }
    }

    fn is_same_cell(&mut self, column: &str, a: &Value, b: &Value) -> bool {
        // A time PostgreSQL stamps is only known to be there.
        if a == b || (a == "database clock" && !b.is_null()) || (b == "database clock" && !a.is_null()) {
            return true;
        }
        let parsed = |v: &Value| v.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok());
        let same =
            column == "meta" && parsed(a).is_some() && parsed(a) == parsed(b) && sorted_bytes(a) == sorted_bytes(b);
        if same {
            *self.allowed.entry("the keys of a meta are stored in another order").or_default() += 1;
        }
        same
    }

    /// The differences PORTING.md lists, each as narrow as its cause.
    fn deliberate(&self, op: &Value, expected: &Value, actual: &Value) -> Option<&'static str> {
        let says = |v: &Value, key: &str, text: &str| v[key].as_str().is_some_and(|m| m.contains(text));
        let php_answered = expected["error"].is_null() && expected["skipped"].is_null();
        if actual["error"] == "Overflow"
            && (expected["cut_short"] == true
                || (expected["error"] == "Database" && says(expected, "driver_message", "integer overflow")))
        {
            return Some(OVERFLOW);
        }
        let refuses_nul = actual["error"] == "InvalidArgument" && php_answered;
        if refuses_nul
            && says(actual, "message", "A series contains a NUL byte.")
            && (self.series_has_nul || has_nul(&op["series"]))
        {
            return Some("a NUL byte in a series is refused");
        }
        if refuses_nul
            && says(actual, "message", "contains a NUL byte.")
            && (has_nul(&op["name"]) || has_nul(&op["set"]["name"]))
        {
            return Some("a NUL byte in the name of a currency is refused");
        }
        if refuses_nul
            && says(actual, "message", "contains a NUL byte.")
            && op["op"] == "hold_status"
            && op["source"].as_array().is_some_and(|s| s.iter().any(has_nul))
        {
            return Some("a NUL byte in the document of a hold's status is refused");
        }
        // PHP looks at an owner only when it creates the ledger. Later it is stored as it is, or the column is too short.
        let owner = |i: usize| op["set"]["owner"][i].as_str().unwrap_or_default();
        let is_storable =
            |text: &str, length| !text.is_empty() && !text.contains('\0') && text.chars().count() <= length;
        if op["op"] == "update_ledger"
            && actual["error"] == "InvalidArgument"
            && says(actual, "message", "A ledger owner")
            && (expected["done"] == true || says(expected, "driver_message", "value too long"))
            && op["set"]["owner"].is_array()
            && !(is_storable(owner(0), 100) && is_storable(owner(1), 64))
        {
            return Some("a new owner is checked as the first one is");
        }
        let unknown = ["unknown account type '", "unknown period status '", "unknown parties rule '"];
        if actual["error"] == "Database" && unknown.iter().any(|text| says(actual, "driver_message", text)) {
            return Some("a stored type, status or rule that is none is refused");
        }
        let empty = |v: &Value| match v {
            Value::Object(fields) => {
                fields.values().all(|v| *v == 0 || *v == true || v.as_array().is_some_and(Vec::is_empty))
            }
            v => *v == 0 || v.as_array().is_some_and(Vec::is_empty),
        };
        let reports = ["trial_balance", "income_statement", "balance", "balances", "base_balance", "statement"];
        if php_answered
            && reports.iter().any(|report| op["op"] == *report)
            && actual["error"] == "LedgerNotFound"
            && says(actual, "message", "is not in this database")
            && empty(expected)
        {
            return Some("a report on a ledger that is gone is refused");
        }
        if op["op"] == "preview"
            && actual["error"] == "LedgerNotFound"
            && expected["message"].as_str().is_some_and(|message| message.starts_with("Unknown account "))
        {
            return Some("a preview in a ledger that is gone names the ledger");
        }
        None
    }

    /// Damage that only the crate's checks name. PHP reports what else follows from it, or nothing.
    fn without_new_findings(&mut self, actual: &Value) -> Value {
        let mut actual = actual.clone();
        if let Some(breaches) = actual["breaches"].as_array_mut() {
            let all = breaches.len();
            breaches.retain(|b| {
                !b["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("is no year-end close but has the document type of one"))
            });
            if breaches.len() < all {
                *self.allowed.entry("an entry that poses as a year-end close is found").or_default() += 1;
            }
        }
        actual
    }

    /// On SQLite a check of PHP may fail with the driver's error, or stop unnoticed: the crate reports the overflow.
    fn without_overflows(&mut self, expected: &Value, actual: &Value) -> (Value, Value) {
        let overflowed = |b: &Value| {
            matches!(
                b["message"].as_str(),
                Some(
                    "check failed: (integer overflow)" | "check failed: Accounting sum does not fit a 64-bit integer."
                )
            )
        };
        let count = |v: &Value| v["breaches"].as_array().map_or(0, |b| b.iter().filter(|b| overflowed(b)).count());
        let on_sqlite = expected["cut_short"] == true
            || expected["breaches"]
                .as_array()
                .is_some_and(|b| b.iter().any(|b| b["message"] == "check failed: (integer overflow)"));
        // Without a cut, the same checks fail on both sides.
        if !on_sqlite || (expected["cut_short"] != true && count(expected) != count(actual)) {
            return (expected.clone(), actual.clone());
        }
        *self.allowed.entry(OVERFLOW).or_default() += 1;
        let rest = |v: &Value| {
            let mut v = v.clone();
            if let Some(breaches) = v["breaches"].as_array_mut() {
                breaches.retain(|b| !overflowed(b));
            }
            v["exit"] = Value::Null;
            v["cut_short"] = Value::Null;
            v
        };
        (rest(expected), rest(actual))
    }
}

const OVERFLOW: &str = "a sum past 64 bits is Overflow on SQLite too";

fn has_nul(v: &Value) -> bool {
    v.as_str().is_some_and(|text| text.contains('\0'))
}

/// The same characters in another order: no number or text was written in another way.
fn sorted_bytes(v: &Value) -> Vec<u8> {
    let mut bytes = v.as_str().unwrap_or_default().as_bytes().to_vec();
    bytes.sort_unstable();
    bytes
}
