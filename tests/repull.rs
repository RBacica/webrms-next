// `repull_sales_window` tests.
//
// The re-pull now carries the transactions themselves (`sales_tickets` /
// `sales_lines`) and derives `sales_daily` from them. What these tests hold to is
// unchanged: the re-pull must *replace* a window, never accumulate into it, and it
// must not touch dates outside the window it was asked for — `sales_daily` is an
// ADD aggregate, so re-adding without clearing would double every figure in range.
//
// A stub connector feeds the re-pull instead of a live POS, which also exercises
// the keyset paging loop.

use async_trait::async_trait;
use webrms_next::connector::*;

/// The fixture is the test's own shape now — `LiveSaleLine` went with the
/// `ItemMovement` pull it existed to serve.
struct Fixture {
    branch_id: i32,
    upc: String,
    sale_date: String,
    units: f64,
    revenue: f64,
    cost: f64,
    line_type: String,
}

struct Stub {
    lines: Vec<Fixture>,
}

fn line(upc: &str, date: &str, units: f64, revenue: f64, cost: f64, lt: &str) -> Fixture {
    Fixture {
        branch_id: 2,
        upc: upc.to_string(),
        sale_date: date.to_string(),
        units,
        revenue,
        cost,
        line_type: lt.to_string(),
    }
}

#[async_trait]
impl Connector for Stub {
    async fn probe(&self) -> anyhow::Result<ProbeInfo> {
        Ok(ProbeInfo { db_ok: true, engine: "stub".into(), branch_ids: vec![2] })
    }
    async fn pull_branches(&self) -> anyhow::Result<Vec<LiveBranch>> { Ok(vec![]) }
    async fn pull_departments(&self) -> anyhow::Result<Vec<LiveDepartment>> { Ok(vec![]) }
    async fn pull_suppliers(&self) -> anyhow::Result<Vec<LiveSupplier>> { Ok(vec![]) }
    async fn pull_items(&self, _hw: &HighWater, _l: i64) -> anyhow::Result<PullResult<LiveItem>> {
        Ok(PullResult { rows: vec![], next_key: None })
    }
    async fn pull_barcodes(&self, _upcs: &[String]) -> anyhow::Result<Vec<LiveBarcode>> { Ok(vec![]) }
    async fn pull_stock(&self, _b: i32) -> anyhow::Result<Vec<LiveStock>> { Ok(vec![]) }
    async fn pull_payments(&self, _b: i32, _s: &str) -> anyhow::Result<Vec<LivePayment>> { Ok(vec![]) }
    async fn pull_hourly(&self, _b: i32, _s: &str) -> anyhow::Result<Vec<LiveHourly>> { Ok(vec![]) }
    async fn pull_basket(&self, _b: i32, _s: &str) -> anyhow::Result<LiveBasket> {
        Ok(LiveBasket { depts: vec![], bands: vec![], voids: vec![] })
    }
    async fn pull_receipts(&self, _hw: &HighWater, _l: i64) -> anyhow::Result<PullResult<LiveReceipt>> {
        Ok(PullResult { rows: vec![], next_key: None })
    }
    async fn pull_ap(&self, _hw: &HighWater, _l: i64) -> anyhow::Result<PullResult<LiveApInvoice>> {
        Ok(PullResult { rows: vec![], next_key: None })
    }
    async fn pull_promos(&self) -> anyhow::Result<Vec<LivePromoRule>> { Ok(vec![]) }
    async fn pull_pricing_groups(&self) -> anyhow::Result<Vec<LivePricingGroup>> { Ok(vec![]) }
    async fn pull_pricing_sets(&self) -> anyhow::Result<Vec<LivePricingSet>> { Ok(vec![]) }

    /// Serves the tickets inside the requested window, capped at `limit` — which is
    /// all the caller may rely on: a full response means "range too big, split it".
    async fn pull_tickets(
        &self,
        from: &str,
        to: &str,
        limit: i64,
    ) -> anyhow::Result<PullResult<LiveTicket>> {
        let page: Vec<LiveTicket> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.sale_date.as_str() >= from && l.sale_date.as_str() <= to)
            .take(limit as usize)
            .map(|(i, l)| LiveTicket {
                branch_id: l.branch_id,
                trans_no: (i + 1).to_string(),
                station: 1,
                logged: format!("{} 12:00:00", l.sale_date),
                logged_utc: None,
                trans_type: Some("C".into()),
                trans_status: Some("C".into()),
                the_user: None,
                salesperson: None,
                customer: None,
                receipt_no: None,
                lines_no: Some(1),
                total_before_tax: Some(l.revenue / 1.15),
                total_after_tax: Some(l.revenue),
                rounding: Some(0.0),
                scan_time: None,
                pay_time: None,
                shift_id: None,
            })
            .collect();
        Ok(PullResult { rows: page, next_key: None })
    }

    /// One line per ticket, mirroring `lines`.
    async fn pull_ticket_lines(
        &self,
        from: &str,
        to: &str,
        limit: i64,
    ) -> anyhow::Result<PullResult<LiveTicketLine>> {
        let page: Vec<LiveTicketLine> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.sale_date.as_str() >= from && l.sale_date.as_str() <= to)
            .take(limit as usize)
            .map(|(i, l)| LiveTicketLine {
                branch_id: l.branch_id,
                trans_no: (i + 1).to_string(),
                station: 1,
                line: 1,
                sale_date: l.sale_date.clone(),
                upc: l.upc.clone(),
                line_type: Some(l.line_type.clone()),
                quantity: l.units,
                price: if l.units != 0.0 { l.revenue / l.units } else { 0.0 },
                sub_before_tax: Some(l.revenue / 1.15),
                sub_after_tax: Some(l.revenue),
                discount_id: None,
                tax_no: None,
                is_voided: false,
                reason: None,
                cost_till: l.cost,
            })
            .collect();
        Ok(PullResult { rows: page, next_key: None })
    }
}

/// `sales_daily` has FKs to branches and items, so stand those up first.
async fn seed_prereqs(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, description, cost, price1, is_active) VALUES \
         (1, '5010677014205', 'Jameson 1L', 4.0, 10.0, 1), \
         (2, '0000000000001', 'Other item', 1.0, 2.0, 1)",
    )
    .execute(pool)
    .await
    .unwrap();
    // A delivery, so our basis is a real layer rather than the master fallback — and
    // deliberately NOT the cost the fixture's sale lines carry, so the test can tell
    // our figure and the till's apart.
    sqlx::query(
        "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) \
         VALUES (800, 2, 800, 1, 'G', 60.0, '2026-11-20 09:00:00')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) \
         VALUES (800, '5010677014205', 20.0, 3.00, 60.0)",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_window_rows(pool: &sqlx::SqlitePool) {
    seed_prereqs(pool).await;
    // one row outside the window: the DELETE must not touch it
    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, \
                normal_units, promo_price, cost_amount, line_margin) \
         VALUES (2, '0000000000001', '2026-11-30', 1.0, 10.0, 0, 1, 10.0, 5.0, 5.0)",
    )
    .execute(pool)
    .await
    .unwrap();
    // a stale row INSIDE the window that the re-pull must replace, not add to
    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, \
                normal_units, promo_price, cost_amount, line_margin) \
         VALUES (2, '5010677014205', '2026-12-01', 99.0, 9999.0, 0, 99, 101.0, 0.0, 0.0)",
    )
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn repull_replaces_the_window_and_is_idempotent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_window_rows(&pool).await;

    let stub = Stub {
        lines: vec![
            line("5010677014205", "2026-12-01", 4.0, 100.0, 40.0, "N"),
            line("5010677014205", "2026-12-02", 1.0, 25.0, 10.0, "S"),
        ],
    };

    let n = webrms_next::ingest::repull_sales_window(&pool, &stub, "2026-12-01", "2026-12-31")
        .await
        .expect("repull");
    assert_eq!(n, 2, "both lines in the window");

    let (rev, cost, till_cost, margin, units): (f64, f64, f64, f64, f64) = sqlx::query_as(
        "SELECT COALESCE(SUM(revenue),0), COALESCE(SUM(cost_amount),0), \
                COALESCE(SUM(cost_till_amount),0), COALESCE(SUM(line_margin),0), \
                COALESCE(SUM(units),0) \
         FROM sales_daily WHERE upc = '5010677014205'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((rev - 125.0).abs() < 1e-6, "100 + 25 = 125, got {rev} (the stale 9999 must be gone)");
    // cost_amount is OUR basis now — the 3.00 layer, not the lines' 40.00/10.00
    assert!((cost - 15.0).abs() < 1e-6, "5 units from the 3.00 layer = 15.00, got {cost}");
    // ...and the till's own figure is kept beside it, per unit x units:
    // (40.00 x 4) + (10.00 x 1) = 170.00
    assert!(
        (till_cost - 170.0).abs() < 1e-6,
        "the till's figure must survive on its own column, got {till_cost}"
    );
    // margin follows the cost in use, or the two disagree
    assert!((margin - 110.0).abs() < 1e-6, "125.00 - 15.00 = 110.00, got {margin}");
    assert!((units - 5.0).abs() < 1e-6, "4 + 1 = 5, got {units}");

    // run it again: an ADD aggregate would now read 250 — the window must replace
    let again = webrms_next::ingest::repull_sales_window(&pool, &stub, "2026-12-01", "2026-12-31")
        .await
        .expect("second repull");
    assert_eq!(again, 2);
    let rev2: f64 = sqlx::query_scalar("SELECT COALESCE(SUM(revenue),0) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        (rev2 - 135.0).abs() < 1e-6,
        "125 in-window + 10 outside = 135 after a second run, got {rev2} (250 would mean double-counting)"
    );

    // and the out-of-window row survived untouched
    let outer: f64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(revenue),0) FROM sales_daily WHERE sale_date = '2026-11-30'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((outer - 10.0).abs() < 1e-6, "the DELETE must be bounded to the window, got {outer}");
}

#[tokio::test]
async fn a_sale_for_an_unknown_code_still_lands() {
    // AKPOS sells pseudo-items with no Items row (MAN_DISCOUNT is a real one:
    // one line, -154.98, branch 14, Nov 2026). `sales_daily.upc` references
    // items(upc), so this used to abort the whole batch and silently drop
    // revenue. The line must land, and the placeholder must not pollute stock.
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_prereqs(&pool).await;

    let stub = Stub {
        lines: vec![line("MAN_DISCOUNT", "2026-11-14", 1.0, -154.98, 0.0, "N")],
    };
    let n = webrms_next::ingest::repull_sales_window(&pool, &stub, "2026-11-01", "2026-11-30")
        .await
        .expect("a sale line must not be lost to a missing item row");
    assert_eq!(n, 1);

    let rev: f64 = sqlx::query_scalar("SELECT COALESCE(SUM(revenue),0) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((rev + 154.98).abs() < 1e-6, "the -154.98 discount must land, got {rev}");

    let (non_stock, is_active): (i64, i64) =
        sqlx::query_as("SELECT non_stock, is_active FROM items WHERE upc = 'MAN_DISCOUNT'")
            .fetch_one(&pool)
            .await
            .expect("placeholder item");
    assert_eq!((non_stock, is_active), (1, 0), "placeholder must be non-stock and inactive");
}

#[tokio::test]
async fn an_oversized_range_is_split_not_truncated() {
    // A chunk pull that comes back at the cap cannot be trusted as complete, so
    // the range is halved and retried until each piece fits. This is the path that
    // replaced cursor paging — a keyset over a long range got a plan that never
    // returned, and a truncated pull would silently under-report revenue.
    //
    // cap 3 with 2 lines on each of three days: no single day reaches the cap, but
    // the wide ranges above them do.
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_prereqs(&pool).await;

    let mut lines = Vec::new();
    for (day, amount) in [("2026-12-01", 10.0), ("2026-12-01", 20.0),
                          ("2026-12-02", 30.0), ("2026-12-02", 40.0),
                          ("2026-12-05", 50.0), ("2026-12-05", 60.0)] {
        lines.push(line("5010677014205", day, 1.0, amount, 1.0, "N"));
    }
    let stub = Stub { lines };

    let n = webrms_next::ingest::repull_with_cap(&pool, &stub, "2026-12-01", "2026-12-07", 3)
        .await
        .expect("split repull");
    assert_eq!(n, 6, "every line exactly once, despite the cap");

    let rev: f64 = sqlx::query_scalar("SELECT COALESCE(SUM(revenue),0) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((rev - 210.0).abs() < 1e-6, "10+20+30+40+50+60 = 210, got {rev}");

    let days: i64 = sqlx::query_scalar("SELECT COUNT(DISTINCT sale_date) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(days, 3, "three separate days, not one lumped bucket");

    // and re-running it must still not double
    let again = webrms_next::ingest::repull_with_cap(&pool, &stub, "2026-12-01", "2026-12-07", 3)
        .await
        .expect("second split repull");
    assert_eq!(again, 6);
    let rev2: f64 = sqlx::query_scalar("SELECT COALESCE(SUM(revenue),0) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((rev2 - 210.0).abs() < 1e-6, "idempotent under splitting too, got {rev2}");
}


#[tokio::test]
async fn the_replay_prices_a_sale_at_our_cost_and_leaves_the_till_figure_alone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_prereqs(&pool).await;
    // a delivery of 20 units at 4.00, the day before the sale
    sqlx::query(
        "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) \
         VALUES (900, 2, 900, 1, 'G', 80.0, '2026-12-01 09:00:00')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) \
         VALUES (900, '5010677014205', 20.0, 4.00, 80.0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    // the till says the cost was 7.00 a unit; our layer says 4.00
    let stub = Stub {
        lines: vec![line("5010677014205", "2026-12-02", 2.0, 40.0, 7.00, "N")],
    };
    webrms_next::ingest::repull_sales_window(&pool, &stub, "2026-12-02", "2026-12-02")
        .await
        .expect("repull");

    let (ours, till, src): (f64, f64, String) = sqlx::query_as(
        "SELECT cost_ours, cost_till, cost_ours_source FROM sales_lines \
         WHERE upc = '5010677014205'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((ours - 4.0).abs() < 1e-9, "our basis is the receipt layer, got {ours}");
    assert!((till - 7.00).abs() < 1e-9, "the till's own figure must be untouched, got {till}");
    assert_eq!(src, "fifo");
}
