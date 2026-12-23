//! Names for ids, as `php/Names.php`: a ledger or an entry by its alias, an account as "L1/1100", a period as
//! "L1/2026-03", a transfer as "e1#2".

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value};

use crate::link::{Link, quote};

#[derive(Debug, Default)]
pub struct Names(HashMap<String, String>);

impl Names {
    pub fn new(names: &Value) -> Self {
        let names = names.as_object().into_iter().flatten();
        Self(names.filter_map(|(id, name)| Some((id.clone(), name.as_str()?.to_owned()))).collect())
    }

    pub fn all(&self) -> Map<String, Value> {
        self.0.iter().map(|(id, name)| (id.clone(), name.as_str().into())).collect()
    }

    /// The first name stays: a replay returns an entry that has one.
    pub fn set(&mut self, id: &str, name: &str) {
        self.0.entry(id.to_owned()).or_insert_with(|| name.to_owned());
    }

    async fn find(&mut self, link: &mut Link<'_>, id: &str) -> Result<Option<String>, sqlx::Error> {
        if let Some(name) = self.0.get(id) {
            return Ok(Some(name.clone()));
        }
        for (table, column) in [("accounts", "code"), ("periods", "key")] {
            let sql = format!("select ledger_id, {column} from accounting_{table} where id = {}", quote(id));
            if let Some(row) = link.rows(sql).await?.first() {
                let (ledger, key) = (row[0].as_str().unwrap_or_default(), row[1].as_str().unwrap_or_default());
                let name = format!("{}/{key}", self.0.get(ledger).map_or("", String::as_str));
                self.0.insert(id.to_owned(), name.clone());
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// The id of a name.
    pub async fn id(&self, link: &mut Link<'_>, name: &str) -> Result<Option<String>, sqlx::Error> {
        let by_name = |wanted: &str| self.0.iter().find(|(_, name)| *name == wanted).map(|(id, _)| id.clone());
        if let Some(id) = by_name(name) {
            return Ok(Some(id));
        }
        let Some((ledger, key)) = name.split_once('/') else { return Ok(None) };
        let Some(ledger) = by_name(ledger) else { return Ok(None) };
        for (table, column) in [("accounts", "code"), ("periods", "key")] {
            let sql = format!(
                "select id from accounting_{table} where ledger_id = {} and {column} = {}",
                quote(&ledger),
                quote(key)
            );
            if let Some(id) = link.text(sql).await? {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    pub async fn transfer(&mut self, link: &mut Link<'_>, id: i64) -> Result<Option<String>, sqlx::Error> {
        let rows = link.rows(format!("select entry_id, seq from accounting_transfers where id = {id}")).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let entry = self.find(link, row[0].as_str().unwrap_or_default()).await?.unwrap_or_default();
        Ok(Some(format!("{entry}#{}", row[1])))
    }

    /// `value` with every id in it named.
    pub async fn replace(&mut self, link: &mut Link<'_>, mut value: Value) -> Result<Value, sqlx::Error> {
        let mut ids = BTreeSet::new();
        each_text(&mut value, &mut |text| ids.extend(ulids(text).map(|(start, end)| text[start..end].to_owned())));
        let mut names = HashMap::new();
        for id in ids {
            let name = self.find(link, &id).await?.unwrap_or_else(|| "an unknown id".into());
            names.insert(id, name);
        }
        each_text(&mut value, &mut |text| {
            let mut out = String::new();
            let mut from = 0;
            for (start, end) in ulids(text) {
                out.push_str(&text[from..start]);
                out.push_str(&names[&text[start..end]]);
                from = end;
            }
            if from > 0 {
                out.push_str(&text[from..]);
                *text = out;
            }
        });
        Ok(value)
    }
}

fn each_text(value: &mut Value, f: &mut impl FnMut(&mut String)) {
    match value {
        Value::String(text) => f(text),
        Value::Array(items) => items.iter_mut().for_each(|item| each_text(item, f)),
        Value::Object(fields) => fields.values_mut().for_each(|item| each_text(item, f)),
        _ => {}
    }
}

/// Where the ULIDs of a text are: runs of exactly 26 lower-case letters and digits that are one.
fn ulids(text: &str) -> impl Iterator<Item = (usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            let start = at;
            while at < bytes.len() && (bytes[at].is_ascii_lowercase() || bytes[at].is_ascii_digit()) {
                at += 1;
            }
            let run = &bytes[start..at];
            if run.len() == 26 && run[0] <= b'7' && !run.iter().any(|b| b"ilou".contains(b)) {
                return Some((start, at));
            }
            if at == start {
                at += 1;
            }
        }
        None
    })
}
