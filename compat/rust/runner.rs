//! Runs the operations of a scenario (compat/README.md) on the crate, as `php/Runner.php` does on the PHP package.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt as _;
use general_ledger::{
    Account, AccountChange, AccountRef, AccountType, Accounting, Balance, ChartAccount, Config, Currency, Entry,
    EntryDraft, Error, JalaliMonthlyCalendar, Ledger, LedgerChange, Line, MonthlyCalendar, NewHold, NewLedger,
    PartyRule, Period, Reference, StatementOptions, TrialBalanceRow, allocate, format_number,
};
use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::{Map, Value, json};
use sqlx::Connection as _;

use crate::link::Link;
use crate::names::Names;

/// Why an operation returned nothing.
enum Stop {
    Refused(Error),
    /// It names something an earlier refusal left out.
    Skipped(String),
    /// The types of the crate leave no way to write this call.
    Untypable(&'static str),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Refused(e)
    }
}

impl From<sqlx::Error> for Stop {
    fn from(e: sqlx::Error) -> Self {
        Self::Refused(e.into())
    }
}

type Outcome<T = Value> = Result<T, Stop>;

pub struct Runner {
    accounting: Accounting,
    now: Arc<Mutex<Timestamp>>,
    settings: Map<String, Value>,
    pub names: Names,
    ledgers: HashMap<String, String>,
    entries: HashMap<String, String>,
    /// As last read: a purged ledger is still named by its model.
    known_ledgers: HashMap<String, Ledger>,
    known_entries: HashMap<String, Entry>,
}

impl Runner {
    pub fn new() -> Self {
        let now = Arc::new(Mutex::new(Timestamp::UNIX_EPOCH));
        let clock = Arc::clone(&now);
        let mut runner = Self {
            accounting: Accounting::default().with_clock(move || *clock.lock().unwrap()),
            now,
            settings: Map::new(),
            names: Names::default(),
            ledgers: HashMap::new(),
            entries: HashMap::new(),
            known_ledgers: HashMap::new(),
            known_entries: HashMap::new(),
        };
        let defaults = json!({
            "calendar": "monthly", "fiscal_year_start_month": 1, "exchange_account": null, "max_line_amount": 100_000_000_000_000_i64,
            "max_future_days": 31, "sequential_close": true, "allow_early_close": false, "numbering": false, "series": "JE",
        });
        runner.configure(&defaults);
        runner
    }

    /// Goes on where a run left off, of this runner or the PHP one.
    pub async fn resume(&mut self, link: &mut Link<'_>, state: &Value) -> Result<(), Error> {
        let ids = |key: &str| -> HashMap<String, String> {
            let ids = state[key].as_object().into_iter().flatten();
            ids.filter_map(|(alias, id)| Some((alias.clone(), id.as_str()?.to_owned()))).collect()
        };
        self.ledgers = ids("ledgers");
        self.entries = ids("entries");
        self.names = Names::new(&state["names"]);
        self.configure(&state["settings"]);
        for id in self.ledgers.values() {
            if let Some(ledger) = self.accounting.ledger(link.conn(), id).await? {
                self.known_ledgers.insert(id.clone(), ledger);
            }
        }
        Ok(())
    }

    pub fn state(&self) -> Value {
        json!({"ledgers": self.ledgers, "entries": self.entries, "names": self.names.all(), "settings": self.settings})
    }

    pub fn configure(&mut self, set: &Value) {
        self.settings.extend(set.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())));
        let s = |key: &str| &self.settings[key];
        *self.accounting.config_mut() = Config {
            calendar: calendar_name(s("calendar").as_str().unwrap_or_default()),
            fiscal_year_start_month: s("fiscal_year_start_month").as_u64().map_or(0, |m| m as u8),
            exchange_account: s("exchange_account").as_str().map(Into::into),
            max_line_amount: s("max_line_amount").as_i64(),
            max_future_days: s("max_future_days").as_u64().map(|d| d as u32),
            sequential_close: s("sequential_close") == true,
            allow_early_close: s("allow_early_close") == true,
            numbering_enabled: s("numbering") == true,
            numbering_series: s("series").as_str().unwrap_or_default().into(),
        };
    }

    /// What the operation returned, `{"error": ...}`, `{"skipped": alias}` or `{"untypable": reason}`.
    pub async fn run(&mut self, link: &mut Link<'_>, op: &Value) -> Result<Value, sqlx::Error> {
        if let Some(at) = op["at"].as_str() {
            *self.now.lock().unwrap() = at.parse().expect("a time in UTC");
        }
        let result = match Box::pin(self.call(link, op)).await {
            Ok(value) => value,
            Err(Stop::Refused(e)) => error(&e),
            Err(Stop::Skipped(alias)) => json!({"skipped": alias}),
            Err(Stop::Untypable(reason)) => json!({"untypable": reason}),
        };
        self.names.replace(link, result).await
    }

    async fn call(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        match op["op"].as_str().unwrap_or_default() {
            "configure" => {
                self.configure(&op["set"]);
                done()
            }
            "define_currency" => {
                let decimals = decimals(&op["decimals"])?;
                let currency =
                    self.accounting.define_currency(link.conn(), text(op, "code"), decimals, op["name"].as_str());
                Ok(currency_shown(&currency.await?))
            }
            "update_currency" => self.update_currency(link, op).await,
            "delete_currency" => {
                self.currency(link, op).await?;
                self.accounting.delete_currency(link.conn(), text(op, "code")).await?;
                done()
            }
            "create_ledger" => self.create_ledger(link, op).await,
            "update_ledger" => self.update_ledger(link, op).await,
            "seed_chart" => {
                let ledger = self.ledger(link, op).await?;
                let rows = op["chart"].as_array().into_iter().flatten();
                let chart = rows.map(chart_account).collect::<Outcome<Vec<_>>>()?;
                self.accounting.seed_chart(link.conn(), &ledger, &chart).await?;
                done()
            }
            "update_account" => self.update_account(link, op).await,
            "purge" => {
                let ledger = self.ledger(link, op).await?;
                self.accounting.purge_ledger(link.conn(), &ledger).await?;
                done()
            }
            "post" => {
                let ledger = self.ledger(link, op).await?;
                let draft = self.draft(link, op).await?;
                let entry = self.accounting.post(link.conn(), &ledger, &draft).await?;
                Ok(self.entry(op, Some(entry)))
            }
            "preview" => self.preview(link, op).await,
            "reverse" => {
                let entry =
                    self.entries.get(text(op, "entry")).ok_or_else(|| Stop::Skipped(text(op, "entry").into()))?;
                let entry = self.stored_entry(link, &entry.clone()).await?;
                let ledger = self.ledger(link, op).await?;
                let (actor, date) = (reference(&op["actor"]), op["date"].as_str().map(day).transpose()?);
                let reversal = self
                    .accounting
                    .reverse(link.conn(), &ledger, &entry, text(op, "reason"), actor.as_ref(), date)
                    .await?;
                Ok(self.entry(op, Some(reversal)))
            }
            "hold_place" | "hold_settle" | "hold_release" | "hold_status" => self.hold(link, op).await,
            "next_number" => {
                let ledger = self.ledger(link, op).await?;
                let (series, scope) = (text(op, "series"), text(op, "scope"));
                let number = self.accounting.next_number(link.conn(), &ledger, series, scope).await?;
                Ok(json!({"number": number, "text": format_number(series, scope, number)?}))
            }
            "allocate" => {
                let weights: Vec<i64> =
                    op["weights"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
                Ok(json!({"parts": allocate(int(&op["total"])?, &weights)?}))
            }
            "transaction" => self.transaction(link, op).await,
            "raw" => self.raw(link, op).await,
            "foreign_keys" => {
                if !link.is_postgres() {
                    link.execute(format!("PRAGMA foreign_keys = {}", if op["on"] == true { "on" } else { "off" }))
                        .await?;
                }
                done()
            }
            "prepare_periods" => {
                let ledger = self.ledger(link, op).await?;
                let (from, to) = (day(text(op, "from"))?, day(text(op, "to"))?);
                self.accounting.prepare_periods(link.conn(), &ledger, from, to).await?;
                done()
            }
            "soft_close" => {
                let (ledger, actor) = (self.ledger(link, op).await?, reference(&op["actor"]));
                let period = self.accounting.soft_close_period(link.conn(), &ledger, text(op, "key"), actor.as_ref());
                Ok(period_shown(&period.await?))
            }
            "reopen" => {
                let (ledger, actor) = (self.ledger(link, op).await?, reference(&op["actor"]));
                let period = self.accounting.reopen_period(link.conn(), &ledger, text(op, "key"), actor.as_ref());
                Ok(period_shown(&period.await?))
            }
            "hard_close" => {
                let (ledger, actor) = (self.ledger(link, op).await?, reference(&op["actor"]));
                let period = self.accounting.hard_close_period(link.conn(), &ledger, text(op, "key"), actor.as_ref());
                Ok(period_shown(&period.await?))
            }
            "period_key" => {
                let ledger = self.ledger(link, op).await?;
                Ok(json!({"key": self.accounting.period_key(&ledger, day(text(op, "date"))?)?}))
            }
            "revalue" => self.revalue(link, op).await,
            "year_end_close" => {
                let (ledger, actor) = (self.ledger(link, op).await?, reference(&op["actor"]));
                let (year, retained) = (text(op, "year"), text(op, "retained"));
                let entry =
                    self.accounting.post_year_end_close(link.conn(), &ledger, year, retained, actor.as_ref()).await?;
                Ok(self.entry(op, entry))
            }
            "balance" => {
                let account = self.account(link, op, text(op, "account")).await?;
                let (as_of, party) = (as_of(op)?, reference(&op["party"]));
                let currency = op["currency"].as_str();
                let balance = self.accounting.balance(link.conn(), &account, as_of, party.as_ref(), currency).await?;
                Ok(json!({"balance": balance_shown(&balance)}))
            }
            "balances" => {
                let account = self.account(link, op, text(op, "account")).await?;
                let (as_of, party) = (as_of(op)?, reference(&op["party"]));
                let balances = self.accounting.balances(link.conn(), &account, as_of, party.as_ref()).await?;
                Ok(json!({"balances": balances.iter().map(balance_shown).collect::<Vec<_>>()}))
            }
            "base_balance" => {
                let account = self.account(link, op, text(op, "account")).await?;
                let (as_of, party) = (as_of(op)?, reference(&op["party"]));
                Ok(json!({"base": self.accounting.base_balance(link.conn(), &account, as_of, party.as_ref()).await?}))
            }
            "trial_balance" => {
                let ledger = self.ledger(link, op).await?;
                let trial = self.accounting.trial_balance(link.conn(), &ledger, as_of(op)?).await?;
                let (debit, credit) = (trial.total_debit()?, trial.total_credit()?);
                Ok(
                    json!({"rows": rows(&trial.rows)?, "debit": debit, "credit": credit, "balanced": trial.is_balanced()?}),
                )
            }
            "income_statement" => {
                let ledger = self.ledger(link, op).await?;
                let (from, to) = (day(text(op, "from"))?, day(text(op, "to"))?);
                let income = self.accounting.income_statement(link.conn(), &ledger, from, to).await?;
                Ok(json!({"rows": rows(&income.rows)?, "net_income": income.net_income()?}))
            }
            "statement" => self.statement(link, op).await,
            "verify" => self.verify(link, op).await,
            other => panic!("unknown operation {other}"),
        }
    }

    // ---- Setup

    async fn currency(&self, link: &mut Link<'_>, op: &Value) -> Outcome<Currency> {
        let currency = self.accounting.currency(link.conn(), text(op, "code")).await?;
        currency.ok_or_else(|| Stop::Skipped(text(op, "code").into()))
    }

    async fn update_currency(&self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let currency = self.currency(link, op).await?;
        let set = &op["set"];
        if !set["decimals"].is_null() && set["decimals"] != currency.decimals {
            return Err(Stop::Untypable("the decimals of a currency cannot be changed"));
        }
        let Some(name) = set.get("name") else { return Ok(currency_shown(&currency)) };
        Ok(currency_shown(&self.accounting.rename_currency(link.conn(), &currency.code, name.as_str()).await?))
    }

    async fn create_ledger(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let mut new =
            NewLedger::new(text(op, "name"), text(op, "base"), day(text(op, "starts_on"))?, text(op, "timezone"));
        if let Some(owner) = reference(&op["owner"]) {
            new = new.owner(&owner);
        }
        if let Some(calendar) = op["calendar"].as_str() {
            new = new.calendar(calendar_name(calendar));
        }
        if !op["fiscal_year_start_month"].is_null() {
            new = new.fiscal_year_start_month(small(&op["fiscal_year_start_month"])?);
        }
        if let Some(code) = op["exchange_account"].as_str() {
            new = new.exchange_account(code);
        }
        let ledger = self.accounting.create_ledger(link.conn(), &new).await?;
        self.names.set(&ledger.id, text(op, "as"));
        self.ledgers.insert(text(op, "as").into(), ledger.id.clone());
        self.known_ledgers.insert(ledger.id.clone(), ledger);
        Ok(json!({"ledger": op["as"]}))
    }

    async fn update_ledger(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let ledger = self.ledger(link, op).await?;
        let mut change = LedgerChange::new();
        for (key, value) in op["set"].as_object().into_iter().flatten() {
            let new = value.as_str().unwrap_or_default();
            change = match key.as_str() {
                "name" => change.name(new),
                "base_currency" => change.base_currency(new),
                "timezone" => change.timezone(new),
                "starts_on" => change.starts_on(day(new)?),
                "calendar" => change.calendar(calendar_name(new)),
                "fiscal_year_start_month" => change.fiscal_year_start_month(small(value)?),
                "exchange_account" => change.exchange_account(value.as_str()),
                "owner" => change.owner(reference(value).as_ref()),
                other => panic!("unknown setting {other}"),
            };
        }
        self.accounting.update_ledger(link.conn(), &ledger, &change).await?;
        done()
    }

    async fn update_account(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let set = &op["set"];
        let mut change = AccountChange::new();
        let ledger = self.ledger(link, op).await?;
        if let Some(parent) = set.get("parent") {
            let parent = match parent.as_str() {
                Some(code) => {
                    let of = op["parent_of"].as_str().unwrap_or(text(op, "ledger"));
                    Some(self.account(link, &json!({"ledger": of}), code).await?)
                }
                None => None,
            };
            change = change.parent(parent.as_ref());
        }
        let account = self.accounting.account(link.conn(), &ledger, text(op, "account")).await?;
        for (key, value) in set.as_object().into_iter().flatten() {
            let on = value == true;
            change = match key.as_str() {
                "parent" => change,
                "name" => change.name(value.as_str().unwrap_or_default()),
                "archived" => change.archived(on),
                "revaluable" => change.revaluable(on),
                "is_postable" => change.postable(on),
                "contra" => change.contra(on),
                "never_negative" => change.never_negative(on),
                "parties" => change.parties(parties(value)?),
                "fixed_currency" => change.fixed_currency(value.as_str()),
                "meta" => change.meta(meta(value)?),
                _ => return Err(Stop::Untypable("the code and type of an account cannot be changed")),
            };
        }
        self.accounting.update_account(link.conn(), &account, &change).await?;
        done()
    }

    // ---- Writing

    async fn draft(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome<EntryDraft> {
        let source = reference(&op["source"]).expect("a source");
        let mut draft = EntryDraft::new(&source, text(op, "purpose"), day(text(op, "date"))?, text(op, "description"))?;
        for l in op["lines"].as_array().into_iter().flatten() {
            if let Some(currency) = l["gain"].as_str() {
                draft = draft.exchange_gain(currency, int(&l["base"])?)?;
                continue;
            }
            if let Some(currency) = l["loss"].as_str() {
                draft = draft.exchange_loss(currency, int(&l["base"])?)?;
                continue;
            }
            let code = l["up"].as_str().or(l["down"].as_str()).expect("an account");
            let account: AccountRef = match l["of"].as_str() {
                Some(of) => (&self.account(link, &json!({"ledger": of}), code).await?).into(),
                None => code.into(),
            };
            let mut line = Line::new(account, int(&l["amount"])?);
            if let Some(party) = reference(&l["party"]) {
                line = line.party(&party);
            }
            if let Some(currency) = l["currency"].as_str() {
                line = line.currency(currency);
            }
            if !l["base"].is_null() {
                line = line.base_amount(int(&l["base"])?);
            }
            if let Some(memo) = l["memo"].as_str() {
                line = line.memo(memo);
            }
            draft = if l.get("up").is_some() { draft.increase(line)? } else { draft.decrease(line)? };
        }
        if op["adjusting"] == true {
            draft = draft.as_adjusting_entry();
        }
        if let Some(actor) = reference(&op["actor"]) {
            draft = draft.by(&actor)?;
        }
        if let Some(meta) = meta(&op["meta"])? {
            draft = draft.meta(meta)?;
        }
        Ok(draft)
    }

    async fn preview(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let ledger = self.ledger(link, op).await?;
        let draft = self.draft(link, op).await?;
        let preview = self.accounting.preview(link.conn(), &ledger, &draft).await?;
        let side = |l: &general_ledger::ResolvedLine| json!([l.account_code, party_shown(l.party.as_ref()), l.memo]);
        Ok(json!({
            "journal": preview.journal(),
            "lines": preview.lines.iter().map(|l| json!([
                l.account_code, party_shown(l.party.as_ref()), l.currency, l.amount, l.base_amount, l.memo, l.kind.as_str(),
            ])).collect::<Vec<_>>(),
            "transfers": preview.transfers.iter().map(|t| json!([
                side(&t.debit), side(&t.credit), t.currency, t.amount, t.base_amount, t.kind.as_str(),
            ])).collect::<Vec<_>>(),
        }))
    }

    async fn hold(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let ledger = self.ledger(link, op).await?;
        let source = reference(&op["source"]).expect("a source");
        let (actor, description) = (reference(&op["actor"]), op["description"].as_str());
        let entry = match text(op, "op") {
            "hold_status" => {
                let status = self.accounting.holds(&ledger).status(link.conn(), &source).await?;
                return Ok(json!({"status": status.map(|s| s.as_str())}));
            }
            "hold_place" => {
                let from: AccountRef = match op["from_of"].as_str() {
                    Some(of) => (&self.account(link, &json!({"ledger": of}), text(op, "from")).await?).into(),
                    None => text(op, "from").into(),
                };
                let mut hold = NewHold::new(from, text(op, "held_in"), int(&op["amount"])?);
                if let Some(party) = reference(&op["party"]) {
                    hold = hold.party(&party);
                }
                if let Some(currency) = op["currency"].as_str() {
                    hold = hold.currency(currency);
                }
                if !op["base"].is_null() {
                    hold = hold.base_amount(int(&op["base"])?);
                }
                if let Some(description) = description {
                    hold = hold.description(description);
                }
                if let Some(actor) = &actor {
                    hold = hold.by(actor);
                }
                self.accounting.holds(&ledger).place(link.conn(), &source, &hold).await?
            }
            "hold_settle" => {
                let paid_base = Some(&op["paid_base"]).filter(|v| !v.is_null()).map(int).transpose()?;
                let holds = self.accounting.holds(&ledger);
                holds
                    .settle(link.conn(), &source, text(op, "paid_from"), paid_base, description, actor.as_ref())
                    .await?
            }
            _ => self.accounting.holds(&ledger).release(link.conn(), &source, description, actor.as_ref()).await?,
        };
        Ok(self.entry(op, Some(entry)))
    }

    async fn revalue(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let (ledger, actor) = (self.ledger(link, op).await?, reference(&op["actor"]));
        let to_base = |account: &Account, currency: &str, units: i64| {
            if let Some(value) = op["values"][format!("{}/{currency}", account.code)].as_i64() {
                return Ok(value);
            }
            let rate = &op["rates"][currency];
            let (n, d) = (rate[0].as_i64().unwrap_or(0), rate[1].as_i64().unwrap_or(1));
            // Cut towards zero, as Rust divides.
            Ok(i64::try_from(i128::from(units) * i128::from(n) / i128::from(d)).expect("a value of 64 bits"))
        };
        let date = day(text(op, "date"))?;
        let entry = self.accounting.revalue(link.conn(), &ledger, date, to_base, actor.as_ref()).await?;
        Ok(self.entry(op, entry))
    }

    /// Several operations in the caller's own transaction, which then commits or rolls back.
    async fn transaction(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let mut results = Vec::new();
        let rollback = op["rollback"] == true;
        // The two arms differ in the type of the transaction only.
        let end = match link {
            Link::Sqlite(c) => {
                let mut tx = c.begin().await?;
                for op in op["ops"].as_array().into_iter().flatten() {
                    results.push(self.run(&mut Link::Sqlite(&mut tx), op).await?);
                }
                if rollback { tx.rollback().await } else { tx.commit().await }
            }
            Link::Postgres(c) => {
                let mut tx = c.begin().await?;
                if let Some(level) = op["isolation"].as_str() {
                    Link::Postgres(&mut tx).execute(format!("set transaction isolation level {level}")).await?;
                }
                for op in op["ops"].as_array().into_iter().flatten() {
                    results.push(self.run(&mut Link::Postgres(&mut tx), op).await?);
                }
                if rollback { tx.rollback().await } else { tx.commit().await }
            }
        };
        let end = match end {
            Ok(()) if rollback => "rolled back".into(),
            Ok(()) => "committed".into(),
            Err(e) => error(&e.into()),
        };
        Ok(json!({"ops": results, "end": end}))
    }

    /// SQL that goes around the crate and its guards, to plant what verify() must find. {alias} stands for an id.
    async fn raw(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let mut sql = String::new();
        let mut rest = text(op, "sql");
        while let Some((before, after)) = rest.split_once('{') {
            let (name, after) = after.split_once('}').expect("a closing brace");
            let id = self.names.id(link, name).await?.ok_or_else(|| Stop::Skipped(name.into()))?;
            sql += before;
            sql += &id;
            rest = after;
        }
        sql += rest;
        let (off, on) = if link.is_postgres() {
            ("SET session_replication_role = 'replica'", "SET session_replication_role = 'origin'")
        } else {
            ("PRAGMA foreign_keys = off", "PRAGMA foreign_keys = on")
        };
        link.execute(off).await?;
        let rows = link.execute(sql).await;
        link.execute(on).await?;
        let rows = rows?;
        for (alias, id) in op["renames"].as_object().into_iter().flatten() {
            let id = id.as_str().unwrap_or_default();
            self.entries.insert(alias.clone(), id.into());
            self.names.set(id, alias);
        }
        Ok(json!({"rows": rows}))
    }

    // ---- Reading

    async fn statement(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let account = self.account(link, op, text(op, "account")).await?;
        let options = StatementOptions {
            party: reference(&op["party"]),
            currency: op["currency"].as_str().map(Into::into),
            detailed: op["detailed"] == true,
        };
        let (from, to) = (day(text(op, "from"))?, day(text(op, "to"))?);
        let statement = self.accounting.statement(link.conn(), &account, from, to, options).await?;
        let mut stream = pin!(statement.lines(link.conn()));
        let mut lines = Vec::new();
        while let Some(line) = stream.next().await {
            let l = line?;
            lines.push(json!([
                l.date.to_string(),
                l.entry_id,
                l.number,
                l.description,
                l.counter_accounts,
                l.memo,
                l.debit,
                l.credit,
                l.balance,
                l.currency,
            ]));
        }
        Ok(json!({"lines": lines}))
    }

    async fn verify(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome {
        let report = if op["ledger"].is_null() {
            self.accounting.verify(link.conn(), None).await?
        } else {
            let ledger = self.ledger(link, op).await?;
            self.accounting.verify(link.conn(), Some(&[&ledger.id])).await?
        };
        let mut breaches = Vec::new();
        for b in &report.breaches {
            let mut message = b.message.clone();
            if message.starts_with("check failed: Database error:") {
                message = "check failed: (database)".into();
            }
            if let Some((before, id, after)) = transfer_in(&message)
                && let Some(name) = self.names.transfer(link, id).await?
            {
                message = format!("{before}transfer {name}{after}");
            }
            let mut context = b.context.clone();
            if let Some(id) = context.get("transfer_id").and_then(Value::as_i64) {
                context.insert("transfer_id".into(), self.names.transfer(link, id).await?.into());
            }
            let breach = json!({
                "ledger": b.ledger_id, "check": b.invariant, "severity": b.severity.as_str(), "message": message, "context": context,
            });
            breaches.push(self.names.replace(link, breach).await?);
        }
        let exit = report.exit_code();
        if op["summary"] == true {
            // Which ones a check lists out of too many is not stated.
            let mut counts = Map::new();
            for b in &breaches {
                let what = if b["context"]["truncated"] == true { text(b, "message") } else { "listed" };
                let key = format!("{} {}: {what}", text(b, "check"), text(b, "severity"));
                let n = counts.get(&key).and_then(Value::as_u64).unwrap_or(0);
                counts.insert(key, (n + 1).into());
            }
            return Ok(json!({"exit": exit, "counts": counts}));
        }
        // Breaches of one check are sorted: most checks read their rows in no stated order.
        let mut order: Vec<(String, String)> = Vec::new();
        let check = |b: &Value| (text(b, "ledger").to_owned(), text(b, "check").to_owned());
        for b in &breaches {
            if !order.contains(&check(b)) {
                order.push(check(b));
            }
        }
        breaches.sort_by_cached_key(|b| (order.iter().position(|o| *o == check(b)), text(b, "message").to_owned()));
        Ok(json!({"exit": exit, "breaches": breaches}))
    }

    // ---- Helpers

    async fn ledger(&mut self, link: &mut Link<'_>, op: &Value) -> Outcome<Ledger> {
        let alias = text(op, "ledger");
        let id = self.ledgers.get(alias).ok_or_else(|| Stop::Skipped(alias.into()))?;
        if let Some(ledger) = self.accounting.ledger(link.conn(), id).await? {
            self.known_ledgers.insert(id.clone(), ledger);
        }
        let gone = "a ledger that this program never read";
        self.known_ledgers.get(id).cloned().ok_or(Stop::Untypable(gone))
    }

    async fn account(&mut self, link: &mut Link<'_>, op: &Value, code: &str) -> Outcome<Account> {
        let ledger = self.ledger(link, op).await?;
        Ok(self.accounting.account(link.conn(), &ledger, code).await?)
    }

    /// An entry as an application has it: read once, perhaps long ago, perhaps of another ledger.
    async fn stored_entry(&mut self, link: &mut Link<'_>, id: &str) -> Outcome<Entry> {
        if let Some(entry) = self.known_entries.get(id) {
            return Ok(entry.clone());
        }
        for ledger in self.accounting.ledgers(link.conn()).await? {
            if let Some(entry) = self.accounting.entry(link.conn(), &ledger, id).await? {
                self.known_entries.insert(id.into(), entry.clone());
                return Ok(entry);
            }
        }
        Err(Stop::Untypable("an entry that this program never read"))
    }

    fn entry(&mut self, op: &Value, entry: Option<Entry>) -> Value {
        let Some(entry) = entry else { return json!({"entry": null}) };
        if let Some(alias) = op["as"].as_str() {
            self.entries.insert(alias.into(), entry.id.clone());
            self.names.set(&entry.id, alias);
        }
        let shown = json!({
            "entry": entry.id, "created": entry.was_recently_created, "number": entry.number, "date": entry.entry_date.to_string(),
            "description": entry.description,
        });
        self.known_entries.insert(entry.id.clone(), entry);
        shown
    }
}

/// "... transfer 12 ...", taken apart.
fn transfer_in(message: &str) -> Option<(&str, i64, &str)> {
    let at = message.find("transfer ")?;
    let (before, after) = (&message[..at], &message[at + "transfer ".len()..]);
    let end = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
    Some((before, after[..end].parse().ok()?, &after[end..]))
}

fn done() -> Outcome {
    Ok(json!({"done": true}))
}

fn text<'a>(op: &'a Value, key: &str) -> &'a str {
    op[key].as_str().unwrap_or_default()
}

fn int(value: &Value) -> Outcome<i64> {
    value.as_i64().ok_or(Stop::Untypable("an amount that is no 64-bit integer"))
}

fn small(value: &Value) -> Outcome<u8> {
    value.as_u64().and_then(|n| n.try_into().ok()).ok_or(Stop::Untypable("a month below 0 or above 255"))
}

fn decimals(value: &Value) -> Outcome<u8> {
    value.as_u64().and_then(|n| n.try_into().ok()).ok_or(Stop::Untypable("decimals below 0 or above 255"))
}

fn day(text: &str) -> Outcome<Date> {
    let shape = |(i, b): (usize, u8)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() };
    let date = if text.len() == 10 && text.bytes().enumerate().all(shape) { text.parse().ok() } else { None };
    date.ok_or(Stop::Untypable("a date that is none"))
}

fn as_of(op: &Value) -> Outcome<Option<Date>> {
    op["as_of"].as_str().map(day).transpose()
}

fn reference(value: &Value) -> Option<Reference> {
    Some(Reference::new(value[0].as_str()?, value[1].as_str()?))
}

fn meta(value: &Value) -> Outcome<Option<Value>> {
    match value {
        Value::Null => Ok(None),
        Value::Object(_) => Ok(Some(value.clone())),
        // PHP has one kind of array: an empty one is an empty object too.
        Value::Array(items) if items.is_empty() => Ok(Some(json!({}))),
        _ => Err(Stop::Untypable("a meta that is no object")),
    }
}

fn parties(value: &Value) -> Outcome<PartyRule> {
    value.as_str().and_then(PartyRule::from_stored).ok_or(Stop::Untypable("a parties rule that is none"))
}

fn calendar_name(name: &str) -> String {
    match name {
        "monthly" => MonthlyCalendar::NAME.into(),
        "jalali" => JalaliMonthlyCalendar::NAME.into(),
        other => other.into(),
    }
}

fn chart_account(row: &Value) -> Outcome<ChartAccount> {
    const KEYS: [&str; 10] = [
        "code",
        "name",
        "type",
        "parent",
        "postable",
        "parties",
        "fixed_currency",
        "revaluable",
        "never_negative",
        "contra",
    ];
    let fields = row.as_object().expect("a row");
    if fields.keys().any(|key| !KEYS.contains(&key.as_str()))
        || !["code", "name", "type"].iter().all(|k| row[k].is_string())
    {
        return Err(Stop::Untypable("a chart row with a key too many or too few"));
    }
    let flag = |key: &str, default: bool| match row.get(key) {
        None => Ok(default),
        Some(value) => value.as_bool().ok_or(Stop::Untypable("a flag that is neither true nor false")),
    };
    let account_type =
        AccountType::from_stored(text(row, "type")).ok_or(Stop::Untypable("an account type that is none"))?;
    let mut account = ChartAccount::new(text(row, "code"), text(row, "name"), account_type);
    if let Some(parent) = row["parent"].as_str() {
        account = account.parent(parent);
    }
    if !flag("postable", true)? {
        account = account.group();
    }
    if let Some(rule) = row.get("parties") {
        account = account.parties(parties(rule)?);
    }
    if let Some(currency) = row["fixed_currency"].as_str() {
        account = account.fixed_currency(currency);
    }
    if flag("revaluable", false)? {
        account = account.revaluable();
    }
    if flag("never_negative", false)? {
        account = account.never_negative();
    }
    Ok(if flag("contra", false)? { account.contra() } else { account })
}

fn currency_shown(c: &Currency) -> Value {
    json!({"currency": c.code, "decimals": c.decimals, "name": c.name})
}

fn period_shown(p: &Period) -> Value {
    json!({"period": p.key, "status": p.status.as_str(), "entries": p.entry_count})
}

fn balance_shown(b: &Balance) -> Value {
    json!([b.currency, b.amount, b.base_amount])
}

fn party_shown(party: Option<&Reference>) -> Value {
    party.map_or(Value::Null, |p| json!([p.kind, p.id]))
}

fn rows(rows: &[TrialBalanceRow]) -> Outcome<Vec<Value>> {
    let shown = |r: &TrialBalanceRow| {
        Ok(json!([r.account_id, r.code, r.name, r.account_type.as_str(), r.net, r.contra, r.parent_id, r.balance()?]))
    };
    rows.iter().map(shown).collect()
}

/// The PHP exception class an error stands for, its text and its fields.
fn error(e: &Error) -> Value {
    let class = match e {
        Error::InsufficientBalance(i) => {
            return json!({
                "error": "InsufficientBalance", "message": e.to_string(), "account": i.account_code, "currency": i.currency,
                "party": party_shown(i.party.as_ref()), "lowest": i.lowest, "date": i.date.to_string(),
            });
        }
        Error::Database(e) => return json!({"error": "Database", "driver_message": e.to_string()}),
        Error::InvalidEntry(_) => "InvalidEntry",
        Error::PeriodClosed(_) => "PeriodClosed",
        Error::PeriodNotClosable(_) => "PeriodNotClosable",
        Error::LedgerNotFound(_) => "LedgerNotFound",
        Error::IdempotencyConflict(_) => "IdempotencyConflict",
        Error::CannotReverse(_) => "CannotReverse",
        Error::ImmutableRecord(_) => "ImmutableRecord",
        Error::InvalidArgument(_) => "InvalidArgument",
        Error::Configuration(_) => "Logic",
        Error::Overflow(_) => "Overflow",
        other => panic!("an error this program does not know: {other}"),
    };
    json!({"error": class, "message": e.to_string()})
}
