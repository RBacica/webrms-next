// `repull_sales_window` tests.
//
// `sales_daily` is an ADD aggregate — each sale line adds into its
// (branch, upc, date) bucket — so re-pulling a window *without* clearing it would
// double every figure in that window. That is the hazard these tests exist for:
// the re-pull must replace, not accumulate, and it must not touch dates outside
// the window it was asked for.
//
// A stub connector feeds the re-pull instead of a live POS, which also exercises
// the keyset paging loop.

use async_trait::async_trait;
use webrms_next::connector::*;

struct Stub {
    lines: Vec<LiveSaleLine>,
}

fn line(upc: &str, date: &str, units: f64, revenue: f64, cost: f64, lt: &str) -> LiveSaleLine {
    LiveSaleLine {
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
    async fn pull_sales(&self, _hw: &HighWater, _l: i64) -> anyhow::Result<PullResult<LiveSaleLine>> {
        Ok(PullResult { rows: vec![], next_key: None })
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

    /// Serves only the lines inside the requested window, in the caller's cursor
    /// order, honouring `limit` so the paging loop is exercised. The cursor here
    /// is "…|index" — the stub's stand-in for the real natural key.
    async fn pull_sales_window(
        &self,
        from: &str,
        to: &str,
        after: &str,
        limit: i64,
    ) -> anyhow::Result<PullResult<LiveSaleLine>> {
        let start: usize = after
            .split('|')
            .next_back()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let in_window: Vec<&LiveSaleLine> = self
            .lines
            .iter()
            .filter(|l| l.sale_date.as_str() >= from && l.sale_date.as_str() <= to)
            .collect();
        let page: Vec<LiveSaleLine> = in_window
            .iter()
            .skip(start)
            .take(limit as usize)
            .map(|l| (*l).clone())
            .collect();
        let next_key = if page.is_empty() {
            None
        } else {
            Some(format!("0|0|0|{}", start + page.len()))
        };
        Ok(PullResult { rows: page, next_key })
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

    let (rev, cost, units): (f64, f64, f64) = sqlx::query_as(
        "SELECT COALESCE(SUM(revenue),0), COALESCE(SUM(cost_amount),0), COALESCE(SUM(units),0) \
         FROM sales_daily WHERE upc = '5010677014205'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((rev - 125.0).abs() < 1e-6, "100 + 25 = 125, got {rev} (the stale 9999 must be gone)");
    // `cost` on a sale line is PER UNIT (ingest multiplies by units):
    // (40.00 x 4) + (10.00 x 1) = 170.00
    assert!((cost - 170.0).abs() < 1e-6, "4 x 40.00 + 1 x 10.00 = 170.00, got {cost}");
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
async fn repull_pages_through_the_window() {
    // limit is the real batch size, so this checks the loop rather than paging:
    // a window larger than one batch must still land every line exactly once.
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_prereqs(&pool).await;

    let mut lines = Vec::new();
    for i in 0..7 {
        lines.push(line("5010677014205", "2026-12-01", 1.0, 10.0 * (i + 1) as f64, 1.0, "N"));
    }
    let stub = Stub { lines };

    let n = webrms_next::ingest::repull_sales_window(&pool, &stub, "2026-12-01", "2026-12-31")
        .await
        .expect("repull");
    assert_eq!(n, 7, "every line exactly once");
    let rev: f64 = sqlx::query_scalar("SELECT COALESCE(SUM(revenue),0) FROM sales_daily")
        .fetch_one(&pool)
        .await
        .unwrap();
    let expected: f64 = (1..=7).map(|i| 10.0 * i as f64).sum();
    assert!((rev - expected).abs() < 1e-6, "expected {expected}, got {rev}");
}
