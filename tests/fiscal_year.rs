//! Port of tests/Feature/FiscalYearTest.php: a fiscal year that starts in July.

mod common;

use common::{Ctx, assert_refused, day, db_tests, sale};
use general_ledger::LedgerChange;

db_tests! {
    async fn a_july_year_closes_on_june_30_and_its_last_period_after_that(mut ctx: Ctx) {
        ctx.change_ledger(LedgerChange::new().fiscal_year_start_month(7).starts_on(day("2026-10-01"))).await.unwrap();
        ctx.freeze_at("2027-07-20 10:00:00");
        ctx.post(&sale("S1", 1_000, "2026-10-10")).await.unwrap();
        ctx.post(&sale("S2", 500, "2027-03-10")).await.unwrap();
        ctx.post(&sale("S3", 70, "2027-07-05")).await.unwrap(); // fiscal year 2027

        for month in ["2026-10", "2026-11", "2026-12", "2027-01", "2027-02", "2027-03", "2027-04", "2027-05"] {
            ctx.hard_close(month).await.unwrap();
        }
        assert_refused!(ctx.hard_close("2027-06").await, PeriodNotClosable, "year-end close of fiscal year 2026");

        let close = ctx.accounting.post_year_end_close(&mut ctx.db, &ctx.ledger, "2026", "3900", None).await;
        let close = close.unwrap().unwrap();

        assert_eq!(day("2027-06-30"), close.entry_date);
        let june = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2027-06").await.unwrap().unwrap();
        assert_eq!(june.id, close.period_id);
        assert_eq!(1_500, ctx.bal("3900").await);
        assert_eq!(70, ctx.bal("4000").await); // fiscal year 2027 stays open
        for (to, net_income) in [("2027-06-30", 1_500), ("2027-07-31", 1_570)] {
            let statement = ctx.accounting.income_statement(&mut ctx.db, &ctx.ledger, day("2026-07-01"), day(to)).await;
            assert_eq!(net_income, statement.unwrap().net_income().unwrap());
        }

        assert!(ctx.hard_close("2027-06").await.unwrap().is_closed());
        let july = ctx.accounting.period(&mut ctx.db, &ctx.ledger, "2027-07").await.unwrap().unwrap();
        assert_eq!("2027", july.fiscal_year);
        assert_eq!(1_570, ctx.bal("1100").await);
        assert_eq!(Vec::<String>::new(), ctx.breaches().await);
    }

    async fn a_fiscal_year_past_the_range_is_refused_for_its_range_not_the_calendar(mut ctx: Ctx) {
        ctx.change_ledger(LedgerChange::new().fiscal_year_start_month(7)).await.unwrap();
        // The first starts in the year 0, the last ends in 10000: years the calendar cannot name.
        for year in ["0000", "9999"] {
            let message = format!("Fiscal year {year} is not within the years 0001 to 9999.");
            assert_refused!(ctx.close_year(year, "3900").await, InvalidArgument, message.as_str());
        }
    }
}
