//! Books that something damaged around the crate. PostgreSQL refuses most of it, so its guards are switched off here:
//! whoever owns the tables can do that. The PHP package has tests for some of these, on SQLite.

mod common;

use common::{Ctx, assert_refused, day, db_tests, draft, sale};
use general_ledger::{Account, AccountChange, AccountType, ChartAccount, Line, Reference, Severity};

/// Drops every CHECK constraint of the books.
const NO_CHECKS: &str = "do $$ declare c record; begin
    for c in select conrelid::regclass as books, conname from pg_constraint
             where contype = 'c' and connamespace = current_schema()::regnamespace loop
      execute format('alter table %s drop constraint %I', c.books, c.conname);
    end loop; end $$";

/// Runs a raw write past every guard of the database.
async fn damage(ctx: &mut Ctx, sql: &str) {
    let (before, after) = if ctx.is_postgres() {
        (format!("{NO_CHECKS}; set session_replication_role = replica"), "set session_replication_role = origin")
    } else {
        ("pragma foreign_keys = off".into(), "pragma foreign_keys = on")
    };
    ctx.db.exec(before).await;
    ctx.db.exec(sql).await;
    ctx.db.exec(after).await;
}

/// "severity invariant: message", without ids.
async fn findings(ctx: &mut Ctx) -> Vec<String> {
    let report = ctx.accounting.verify(&mut ctx.db, None).await.unwrap();
    let text = |b: &general_ledger::Breach| {
        let words: Vec<&str> = b.message.split(' ').filter(|word| word.len() != 26).collect();
        format!("{} {}: {}", b.severity.as_str(), b.invariant, words.join(" "))
    };
    report.breaches.iter().map(text).collect()
}

/// A date that PostgreSQL stores and this crate cannot read.
const UNREADABLE: &str = "10000-01-01";

db_tests! {
    async fn a_ledger_that_cannot_be_read_does_not_hide_the_others(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        damage(&mut ctx, &format!("update accounting_ledgers set starts_on = '{UNREADABLE}' where id = '{}'", other.id)).await;
        damage(&mut ctx, &format!("delete from accounting_transfers where entry_id = '{}'", entry.id)).await;
        let report = ctx.accounting.verify(&mut ctx.db, None).await.unwrap();
        let of = |id: &str| report.breaches.iter().filter(|b| b.ledger_id == id).collect::<Vec<_>>();
        assert!(of(&ctx.ledger.id).iter().any(|b| b.message.contains("has 0 of its 1 transfers")));
        assert_eq!(1, of(&other.id).len());
        assert_eq!(Severity::Unchecked, of(&other.id)[0].severity);
        assert!(of(&other.id)[0].message.starts_with("the ledger cannot be read"), "{report:?}");
        assert_eq!(1, report.exit_code());
    }

    async fn a_period_that_cannot_be_read_does_not_hide_the_others(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 100, "2026-02-10")).await.unwrap();
        ctx.post(&sale("S3", 100, "2026-03-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        ctx.hard_close("2026-02").await.unwrap();
        damage(&mut ctx, &format!("update accounting_periods set starts_on = '{UNREADABLE}' where key = '2026-01'")).await;
        damage(&mut ctx, "update accounting_period_balances set net_amount = net_amount + 1
            where period_id = (select id from accounting_periods where key = '2026-02')").await;
        damage(&mut ctx, "update accounting_periods set status = 'bogus' where key = '2026-03'").await;
        let found = findings(&mut ctx).await;
        for expected in [
            "integrity entries_within_their_period: period 2026-01 bounds disagree with the calendar",
            "integrity entries_within_their_period: period 2026-03 has the unknown status 'bogus'",
            "integrity closed_periods_unchanged: stored totals of period 2026-02 disagree with its lines",
        ] {
            assert!(found.iter().any(|f| f == expected), "{expected}\n{found:#?}");
        }
        assert!(!found.iter().any(|f| f.contains("check failed")), "{found:#?}");
    }

    /// Balances are read from the totals of closed periods, so January's entries disappear from them.
    async fn an_entry_whose_period_is_gone_is_found(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.post(&sale("S2", 10, "2026-02-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        damage(&mut ctx, "delete from accounting_periods where key = '2026-01'").await;
        assert_eq!(
            vec!["integrity entries_within_their_period: entry belongs to no period"],
            findings(&mut ctx).await
        );
    }

    async fn a_ledger_that_is_gone_is_found(mut ctx: Ctx) {
        let other = ctx.other_ledger("Other", "UTC").await;
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let gone = ctx.ledger.id.clone();
        damage(&mut ctx, &format!("delete from accounting_ledgers where id = '{gone}'")).await;
        for left in ["accounts and periods", "periods"] {
            if left == "periods" {
                damage(&mut ctx, &format!("delete from accounting_accounts where ledger_id = '{gone}'")).await;
            }
            let report = ctx.accounting.verify(&mut ctx.db, None).await.unwrap();
            assert_eq!(1, report.breaches.len(), "{left}: {report:?}");
            let breach = &report.breaches[0];
            assert_eq!(("ledger_exists", &gone), (breach.invariant.as_str(), &breach.ledger_id));
            assert_eq!(
                format!("accounts or periods of ledger {gone} remain, but the ledger does not exist; they were not checked"),
                breach.message
            );
            assert_eq!(1, report.exit_code());
        }
        assert!(ctx.accounting.verify(&mut ctx.db, Some(&[&other.id])).await.unwrap().ok());
    }

    async fn a_transfer_moved_to_a_ledger_that_does_not_exist_is_found(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        damage(&mut ctx, "update accounting_transfers set ledger_id = '01hzzzzzzzzzzzzzzzzzzzzzzz'").await;
        assert_eq!(vec!["integrity entries_well_formed: entry has 0 of its 1 transfers"], findings(&mut ctx).await);
    }

    async fn an_ordinary_entry_that_poses_as_a_year_end_close_is_found(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.freeze_at("2027-01-05 10:00:00");
        ctx.close_year("2026", "3900").await.unwrap().unwrap();
        ctx.post(&sale("S2", 5, "2026-12-31")).await.unwrap();
        ctx.close_year("2026", "3900").await.unwrap().unwrap(); // the second run
        assert_eq!([""; 0], findings(&mut ctx).await[..]);

        let found = "integrity entries_well_formed: entry is marked a year-end close but is not keyed and dated as one";
        let id = ctx.ledger.id.clone();
        // Each step comes closer to a real one, until nothing tells it apart. (PostgreSQL's guards take such a raw insert.)
        for (change, expected) in [
            ("source_type = 'accounting_fiscal_year'".to_owned(), vec![found]),
            ("purpose = 'year_end_close:3', source_id = '2026'".into(), vec![found]),
            (format!("source_id = '{id}:2026'"), vec![found]),
            ("entry_date = '2026-12-31', period_id = (select id from accounting_periods where key = '2026-12')".into(), vec![found]),
            ("is_adjustment = true, purpose = 'year_end_close:03'".into(), vec![found]),
            (format!("purpose = 'year_end_close:3', source_id = '{id}:none'"), vec![found]),
            (format!("source_id = '{id}:0000'"), vec![found]), // a year whose days the calendar cannot name
            (format!("source_id = '{id}:2026'"), vec![]),
        ] {
            damage(&mut ctx, &format!("update accounting_entries set {change} where description = 'Sale S1'")).await;
            damage(&mut ctx, "update accounting_transfers set entry_date =
                (select e.entry_date from accounting_entries e where e.id = entry_id)").await;
            assert_eq!(expected, findings(&mut ctx).await, "{change}");
        }
    }

    async fn an_ordinary_entry_that_poses_as_a_revaluation_is_found(mut ctx: Ctx) {
        let euros = ChartAccount::new("1160", "Euros", AccountType::Asset).fixed_currency("EUR").revaluable();
        ctx.seed(&[ChartAccount::new("7000", "Exchange", AccountType::Revenue), euros]).await;
        ctx.use_exchange_account(Some("7000")).await;
        let bought = draft("t", "1", "p", "2026-01-10", "x").increase(Line::new("1160", 100).currency("EUR").base_amount(100));
        ctx.post(&bought.unwrap().decrease(("1100", 100)).unwrap()).await.unwrap();
        for worth in [110, 120] {
            let rate = |_: &Account, _: &str, _: i64| Ok(worth);
            ctx.accounting.revalue(&mut ctx.db, &ctx.ledger, day("2026-01-31"), rate, None).await.unwrap().unwrap();
        }
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        assert_eq!([""; 0], findings(&mut ctx).await[..]);

        let found = "integrity entries_well_formed: entry is marked a revaluation but is not keyed and dated as one";
        let id = ctx.ledger.id.clone();
        for (change, expected) in [
            ("source_type = 'accounting_revaluation'".to_owned(), vec![found]),
            (format!("purpose = 'revaluation', source_id = '{id}:2026-01-11'"), vec![found]),
            (format!("source_id = '{id}:2026-01-10'"), vec![]),
        ] {
            damage(&mut ctx, &format!("update accounting_entries set {change} where description = 'Sale S1'")).await;
            assert_eq!(expected, findings(&mut ctx).await, "{change}");
        }
    }

    /// The list is cut, not the books read whole: every entry of a ledger may have been changed.
    async fn many_false_year_end_closes_are_a_list_that_says_it_was_cut(mut ctx: Ctx) {
        for i in 0..1_002 {
            ctx.post(&sale(&i.to_string(), 1, "2026-01-10")).await.unwrap();
        }
        damage(&mut ctx, "update accounting_entries set source_type = 'accounting_fiscal_year'").await;
        let found = findings(&mut ctx).await;
        assert_eq!(1_001, found.len());
        assert_eq!(
            "integrity entries_well_formed: more than 1000 system entries keyed otherwise; only the first 1000 are listed",
            found[1_000]
        );
    }

    /// Written past post(), which refuses such a type: a report shows the rows there are, before and after a close.
    async fn the_rows_of_a_party_type_with_a_colon_are_read_as_they_are(mut ctx: Ctx) {
        let invoice = draft("inv", "1", "issue", "2026-01-10", "Invoice")
            .increase(Line::new("1200", 100).party(&Reference::new("customer", 7)))
            .and_then(|d| d.increase(("4000", 100)));
        ctx.post(&invoice.unwrap()).await.unwrap();
        damage(&mut ctx, "update accounting_transfers set debit_party_type = 'customer:eu'").await;
        let odd = Reference::new("customer:eu", 7);
        assert_eq!(100, ctx.bal_of("1200", &odd).await);
        ctx.hard_close("2026-01").await.unwrap();
        assert_eq!(100, ctx.bal_of("1200", &odd).await);
    }

    async fn a_damaged_timezone_does_not_hide_a_changed_period(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        ctx.hard_close("2026-01").await.unwrap();
        damage(&mut ctx, "update accounting_transfers set amount = 90, base_amount = 90").await;
        damage(&mut ctx, "update accounting_ledgers set timezone = 'Nowhere/None'").await;
        let found = findings(&mut ctx).await;
        let changed = "integrity closed_periods_unchanged: closed period 2026-01 changed since its close";
        assert!(found.iter().any(|breach| breach.starts_with(changed)), "{found:#?}");
        assert!(found.iter().any(|breach| breach.starts_with("unchecked never_negative_balances:")), "{found:#?}");
    }

    /// PostgreSQL's guards take this raw close. It ends all posting in the ledger.
    async fn a_period_closed_before_its_end_is_found(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let other = ctx.other_ledger("Other", "UTC").await;
        let empty = ctx.accounting.hard_close_period(&mut ctx.db, &other, "2026-01", None).await.unwrap().checksum.unwrap();
        let columns = "id, ledger_id, key, fiscal_year, starts_on, ends_before";
        let values = format!("'01period000000000000000001', '{}', '2099-12', '2099', '2099-12-01', '2100-01-01'", ctx.ledger.id);
        ctx.db.exec(format!("insert into accounting_periods ({columns}) values ({values})")).await;
        let close = "status = 'closed', closed_at = '2026-03-15 10:00:00', entry_count = 0";
        ctx.db.exec(format!("update accounting_periods set {close}, checksum = '{empty}' where key = '2099-12'")).await;
        assert_refused!(ctx.post(&sale("S2", 100, "2026-03-10")).await, PeriodClosed, "inside a closed period");
        let found = "integrity closed_periods_unchanged: period 2099-12 was hard-closed before it ended (2100-01-01), \
                     which allow_early_close is off for; postings up to its end are refused";
        assert_eq!(vec![found], findings(&mut ctx).await);
        ctx.freeze_at("2100-01-01 10:00:00");
        assert_eq!([""; 0], findings(&mut ctx).await[..]);
    }

    async fn an_unused_account_of_an_unknown_type_leaves_the_reports(mut ctx: Ctx) {
        ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        damage(&mut ctx, "update accounting_accounts set type = 'bogus' where code = '5000'").await;
        let (from, to) = (day("2026-01-01"), day("2026-12-31"));
        let trial = ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await.unwrap();
        assert_eq!(["1100", "4000"], trial.rows.iter().map(|r| r.code.as_str()).collect::<Vec<_>>()[..]);
        let income = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, from, to).await.unwrap();
        assert_eq!(100, income.net_income().unwrap());
        damage(&mut ctx, "update accounting_accounts set type = 'bogus' where code = '1100'").await;
        assert_refused!(ctx.accounting.trial_balance(&mut ctx.db, &ctx.ledger, None).await, Database, "bogus");
    }

    /// On PostgreSQL its guards refuse each of these writes; on SQLite only this check finds them.
    async fn rows_that_disagree_with_their_entry_are_found(mut ctx: Ctx) {
        let entry = ctx.post(&sale("S1", 100, "2026-01-10")).await.unwrap();
        let reversal = ctx.reverse(&entry, "test").await.unwrap();
        let of = |id: &str| format!("where entry_id = '{id}'");
        let (own, mirrored) = (of(&entry.id), of(&reversal.id));
        let side = "integrity transfers_match_their_accounts: debit side of transfer 1 breaks its account's rules";
        let other_side = side.replace("debit", "credit");
        let unmirrored = "integrity reversals_mirror_originals: reversal is not the mirror of its original";
        let flags = "integrity reversals_mirror_originals: entry has reversal flags that disagree with reverses_entry_id";
        for (what, damaged, repaired, expected) in [
            (
                "the date of a transfer",
                format!("update accounting_transfers set entry_date = '2026-01-11' {own}"),
                format!("update accounting_transfers set entry_date = '2026-01-10' {own}"),
                vec![side, other_side.as_str()],
            ),
            (
                "the kind of a mirrored transfer",
                format!("update accounting_transfers set kind = 'closing' {mirrored}"),
                format!("update accounting_transfers set kind = 'normal' {mirrored}"),
                vec![unmirrored],
            ),
            (
                "a reversal that does not say so",
                format!("update accounting_entries set is_reversal = false where id = '{}'", reversal.id),
                format!("update accounting_entries set is_reversal = true where id = '{}'", reversal.id),
                vec![flags],
            ),
        ] {
            damage(&mut ctx, &damaged).await;
            let mut found = findings(&mut ctx).await;
            found.sort_by_key(|f| std::cmp::Reverse(f.clone())); // the order of two sides is the database's
            assert_eq!(expected, found, "{what}");
            damage(&mut ctx, &repaired).await;
            assert_eq!(Vec::<String>::new(), findings(&mut ctx).await, "{what}");
        }
    }

    /// Not damage: what an application reads that the PHP package gives through its models.
    async fn the_journal_is_read_in_pages(mut ctx: Ctx) {
        for (id, date) in [("S1", "2026-02-10"), ("S2", "2026-01-10"), ("S3", "2026-02-10"), ("S4", "2026-03-01")] {
            ctx.post(&sale(id, 100, date)).await.unwrap();
        }
        let other = ctx.other_ledger("Other", "UTC").await;
        ctx.accounting.post(&mut ctx.db, &other, &sale("X", 1, "2026-01-10")).await.unwrap();
        let (from, to) = (day("2026-01-10"), day("2026-02-28"));
        let (mut read, mut last) = (Vec::new(), None);
        loop {
            let page = ctx.accounting.journal(&mut ctx.db, &ctx.ledger, from, to, last.as_ref(), 2).await.unwrap();
            assert!(page.len() <= 2);
            read.extend(page.iter().map(|entry| entry.source.id.clone()));
            last = match page.into_iter().last() {
                Some(entry) => Some(entry),
                None => break,
            };
        }
        assert_eq!(["S2", "S1", "S3"], read[..]);
        assert_refused!(ctx.accounting.journal(&mut ctx.db, &ctx.ledger, to, from, None, 2).await, InvalidArgument);
        let calendar = ctx.accounting.calendar(&ctx.ledger).unwrap();
        assert_eq!("2026-02", calendar.key(from.tomorrow().unwrap().saturating_add(jiff::Span::new().days(30))).unwrap());
        ctx.change_account("4000", AccountChange::new().name("Revenue")).await.unwrap();
        assert_eq!(5, ctx.account("4000").await.natural(-5).unwrap());
    }
}
