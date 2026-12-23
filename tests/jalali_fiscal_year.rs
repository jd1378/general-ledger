//! Port of tests/Feature/JalaliFiscalYearTest.php: a Persian fiscal year that starts in Mehr.

mod common;

use common::{Ctx, day, db_tests, sale};
use general_ledger::{ChartAccount, JalaliMonthlyCalendar, NewLedger};

db_tests! {
    async fn a_mehr_year_closes_on_the_last_day_of_shahrivar(mut ctx: Ctx) {
        // Settings of the application, set before the ledger is created: it takes them over.
        let config = ctx.accounting.config_mut();
        config.calendar = JalaliMonthlyCalendar::NAME.into();
        config.fiscal_year_start_month = 7;
        let new = NewLedger::new("Persian books", "USD", day("2026-01-01"), "UTC");
        let chart: Vec<ChartAccount> = common::chart();
        ctx.ledger = ctx.accounting.create_ledger(&mut ctx.db, &new).await.unwrap();
        ctx.seed(&chart).await;
        assert_eq!("1404", ctx.accounting.calendar(&ctx.ledger).unwrap().fiscal_year("1405-06").unwrap());

        ctx.freeze_at("2026-10-10 10:00:00");
        ctx.post(&sale("S1", 1_000, "2026-03-10")).await.unwrap(); // 1404-12-19
        ctx.post(&sale("S2", 500, "2026-09-22")).await.unwrap(); // 1405-06-31, still fiscal 1404
        ctx.post(&sale("S3", 70, "2026-09-23")).await.unwrap(); // 1405-07-01, fiscal 1405

        let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "1404", "3900", None).await;
        let close = close.unwrap().unwrap();

        assert_eq!(day("2026-09-22"), close.entry_date);
        let shahrivar = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "1405-06").await.unwrap().unwrap();
        assert_eq!((shahrivar.id, shahrivar.fiscal_year.as_str()), (close.period_id, "1404"));
        assert_eq!(1_500, ctx.bal("3900").await);
        assert_eq!(70, ctx.bal("4000").await);
    }
}
