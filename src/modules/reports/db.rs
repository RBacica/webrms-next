// Reports DB layer — local SQLite port of WebRMS reports.
//
// WINDOW CONVENTION: every query that takes the caller's `from`/`to` treats `to`
// as INCLUSIVE (`>= from AND <= to`) — a report for "1–31 Aug" must contain the
// 31st. The internal helpers called with computed bounds (`sum_window`,
// `scanback_window`, `dept_weekly`) stay half-open (`< to`) on purpose: they are
// handed explicit arithmetic (e.g. `to = tomorrow`), so changing them
// double-counts. Fix the caller's convention here, not there.
//
// All sales windows read from sales_daily (connector-aggregated); stock from
// stock_current; GP optionally uplifted by scanback/rebate receipts
// (rebate_ledger × rebate_contracts) per the design (C2).
use chrono::Datelike;
use sqlx::sqlite::SqlitePool;

#[derive(Debug, serde::Serialize, Clone)]
pub struct DailyRow {
    pub date: String,
    pub txns: i64,
    pub gross_excl_gst: f64,
    pub gross_total: f64,
    pub net: f64,
    /// Cost of sales on OUR receipt-derived basis (`sales_daily.cost_amount`).
    pub cost: f64,
    /// What the tills recorded for the same rows, for disclosure only.
    pub cost_till: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct DailyReport {
    pub from: String,
    pub to: String,
    pub branch: Option<i64>,
    pub daily: Vec<DailyRow>,
    pub totals: DailyRow,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct ProductSales {
    pub upc: String,
    pub name: String,
    pub subdept: String,
    pub units: f64,
    pub gross_excl_gst: f64,
    pub gross_total: f64,
    /// Cost of sales on our basis.
    pub cost: f64,
    /// What the tills recorded, for disclosure only.
    pub cost_till: f64,
    pub net: f64,
    /// gross excl GST − cost (profitability)
    pub margin_amt: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct DeptSales {
    pub dept_id: i64,
    pub dept_name: String,
    pub target_margin: f64,
    pub units: f64,
    pub gross_excl_gst: f64,
    pub gross_total: f64,
    pub cost: f64,
    pub cost_till: f64,
    pub net: f64,
    pub products: Vec<ProductSales>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct DeptWeekly {
    pub dept_id: String,
    pub dept_name: String,
    pub this_week_gross: f64,
    pub last_week_gross: f64,
    pub delta_pct: Option<f64>,
    pub avg_12wk: Option<f64>,
    pub last_week_full_gross: f64,
    pub avg_pct: Option<f64>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct TopMover {
    pub upc: String,
    pub name: String,
    pub dept: String,
    pub parent_upc: Option<String>,
    pub children: Vec<TopMover>,
    pub units: f64,
    pub net: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct DeptMovers {
    pub dept_id: i64,
    pub dept_name: String,
    pub movers: Vec<TopMover>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct OverviewSales {
    pub today: f64,
    pub yesterday: f64,
    pub last_week_same_day: f64,
    pub this_week: f64,
    pub last_week: f64,
    pub four_wk_avg: f64,
    pub today_vs_yesterday_pct: Option<f64>,
    pub today_vs_last_week_pct: Option<f64>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct OverviewStock {
    pub items: i64,        // distinct UPCs with a current stock row
    pub value: f64,        // Σ qty × cost
    pub retail_value: f64, // Σ qty × price1
    pub cost_value: f64,   // = value
    pub gp_value: f64,     // retail − cost
    pub sellout_low: i64,  // items with sellout < 7 days (fast)
    pub stockout: i64,     // items with qty <= 0
    pub low_stock: i64,    // items with 0 < qty <= 3
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct OverviewResponse {
    pub as_of: String,
    pub branch: Option<i64>,
    pub sales: OverviewSales,
    pub voids_today: VoidsSummary,
    pub stock: OverviewStock,
    pub basket: OverviewBasket,
    /// scanback/rebate received in the window (app-only tracking, C2)
    pub scanback_received: f64,
    /// gross profit incl. scanback uplift, for the 7-day window
    pub gp_incl_scanback: f64,
    /// The cost behind `gp_incl_scanback` (our basis) and what the tills recorded
    /// for the same 7 days. Carried so the headline GP can say which basis it is —
    /// it is the first number anyone reads, and it moved by ~1.5 points the day the
    /// reports switched.
    pub gp_cost: f64,
    pub gp_cost_till: f64,
}

#[derive(Debug, serde::Serialize, Clone, Default)]
pub struct VoidsSummary {
    pub count: i64,
    pub value: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct OverviewBasket {
    pub week7_avg: f64,             // avg net per transaction, trailing 7d
    pub items_per_basket: f64,      // avg units per transaction, trailing 7d
    pub depts: Vec<BasketDept>,     // line-level composition by department
    pub dist: Vec<BasketBand>,      // basket-size distribution
    pub weekday: Vec<WeekdayAvg>,   // avg basket by weekday, trailing 28d
    pub peak_hours: Vec<PeakHour>,  // top net hours, trailing 7d
    pub payments: Vec<PaymentShare>,// payment-media share, trailing 7d
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct BasketDept {
    pub dept_id: String,
    pub dept_name: String,
    pub avg_net_per_basket: f64,
    pub avg_units_per_basket: f64,
    pub share_pct: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct BasketBand {
    pub band: String,
    pub txns: i64,
    pub share_pct: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct WeekdayAvg {
    pub dow: i32,
    pub txns: i64,
    pub avg_net: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct PeakHour {
    pub hour: i32,
    pub net: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct PaymentShare {
    pub media: String,
    pub share_pct: f64,
}

// ── helpers ──────────────────────────────────────────────────────────────────

fn iso(d: chrono::NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

async fn sum_window(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<(f64, f64, f64)> {
    // (gross_total, cost, units) over sales_daily in [from, to)
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT CAST(COALESCE(SUM(revenue), 0) AS REAL), CAST(COALESCE(SUM(cost_amount), 0) AS REAL), \
                CAST(COALESCE(SUM(units), 0) AS REAL) \
         FROM sales_daily WHERE sale_date >= ",
    );
    qb.push_bind(from).push(" AND sale_date < ").push_bind(to);
    if let Some(b) = branch {
        qb.push(" AND branch_id = ").push_bind(b);
    }
    let row: (f64, f64, f64) = qb.build_query_as().fetch_one(pool).await?;
    Ok(row)
}

/// What the tills recorded for the same window `sum_window` covers. Never used in
/// an arithmetic result — only to say how far our basis is from theirs.
async fn sum_window_till(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
) -> anyhow::Result<f64> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT CAST(COALESCE(SUM(cost_till_amount), 0) AS REAL) \
         FROM sales_daily WHERE sale_date >= ",
    );
    qb.push_bind(from).push(" AND sale_date < ").push_bind(to);
    if let Some(b) = branch {
        qb.push(" AND branch_id = ").push_bind(b);
    }
    Ok(qb.build_query_scalar().fetch_one(pool).await?)
}

async fn scanback_window(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<f64> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT CAST(COALESCE(SUM(rl.received_amount), 0) AS REAL) \
         FROM rebate_ledger rl \
         JOIN rebate_contracts rc ON rc.id = rl.contract_id \
         WHERE rl.received_date >= ",
    );
    qb.push_bind(from).push(" AND rl.received_date < ").push_bind(to);
    if let Some(b) = branch {
        qb.push(" AND COALESCE(rl.branch_id, 0) = ").push_bind(b);
    }
    let v: f64 = qb.build_query_scalar().fetch_one(pool).await?;
    Ok(v)
}

// ── queries ──────────────────────────────────────────────────────────────────

/// Daily summary: per-day rows + totals over [from, to).
pub async fn daily_summary(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
) -> anyhow::Result<DailyReport> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT sale_date, COUNT(DISTINCT branch_id || '|' || upc), \
                CAST(SUM(revenue) AS REAL), CAST(SUM(cost_amount) AS REAL), CAST(SUM(units) AS REAL), \
                CAST(COALESCE(SUM(cost_till_amount), 0) AS REAL) \
         FROM sales_daily WHERE sale_date >= ",
    );
    qb.push_bind(from).push(" AND sale_date <= ").push_bind(to); // inclusive 'to'
    if let Some(b) = branch {
        qb.push(" AND branch_id = ").push_bind(b);
    }
    qb.push(" GROUP BY sale_date ORDER BY sale_date");
    let rows: Vec<(String, i64, f64, f64, f64, f64)> = qb.build_query_as().fetch_all(pool).await?;
    let mut daily = Vec::new();
    for (date, txns, gross_total, cost, _units, cost_till) in rows {
        daily.push(DailyRow {
            date,
            txns,
            gross_excl_gst: gross_total / 1.15,
            gross_total,
            net: gross_total,
            cost,
            cost_till,
        });
    }
    let totals = DailyRow {
        date: "TOTAL".into(),
        txns: daily.iter().map(|r| r.txns).sum(),
        gross_excl_gst: daily.iter().map(|r| r.gross_excl_gst).sum(),
        gross_total: daily.iter().map(|r| r.gross_total).sum(),
        net: daily.iter().map(|r| r.net).sum(),
        cost: daily.iter().map(|r| r.cost).sum(),
        cost_till: daily.iter().map(|r| r.cost_till).sum(),
    };
    Ok(DailyReport {
        from: from.into(),
        to: to.into(),
        branch,
        daily,
        totals,
    })
}

/// Dept sales: sales_daily × items × departments, grouped per dept/product.
pub async fn dept_sales(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
    dept: Option<i64>,
) -> anyhow::Result<Vec<DeptSales>> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT COALESCE(i.department_id, 0), COALESCE(d.name, 'Unknown'), CAST(COALESCE(d.target_margin, 0) AS REAL), \
                sd_upc.upc, COALESCE(i.description, sd_upc.upc), COALESCE(d.name, ''), \
                SUM(sd_upc.units), CAST(SUM(sd_upc.revenue) AS REAL), CAST(SUM(sd_upc.cost_amount) AS REAL), \
                CAST(SUM(sd_upc.line_margin) AS REAL), \
                CAST(COALESCE(SUM(sd_upc.cost_till_amount), 0) AS REAL) \
         FROM sales_daily sd_upc \
         LEFT JOIN items i ON i.upc = sd_upc.upc \
         LEFT JOIN departments d ON d.id = i.department_id \
         WHERE sd_upc.sale_date >= ",
    );
    qb.push_bind(from).push(" AND sd_upc.sale_date <= ").push_bind(to); // inclusive 'to'
    if let Some(b) = branch {
        qb.push(" AND sd_upc.branch_id = ").push_bind(b);
    }
    if let Some(d) = dept {
        qb.push(" AND i.department_id = ").push_bind(d);
    }
    qb.push(" AND (d.name IS NULL OR d.name NOT IN ('Non Sales','EPay')) \
             GROUP BY i.department_id, d.name, d.target_margin, sd_upc.upc, i.description \
             ORDER BY d.name, SUM(sd_upc.revenue) DESC");
    let rows: Vec<(i64, String, f64, String, String, String, f64, f64, f64, f64, f64)> =
        qb.build_query_as().fetch_all(pool).await?;

    let mut depts: Vec<DeptSales> = Vec::new();
    for (dept_id, dept_name, target_margin, upc, name, subdept, units, gross_total, cost, margin, cost_till) in rows {
        // find or create the dept bucket
        let bucket = match depts.iter_mut().find(|d| d.dept_id == dept_id) {
            Some(b) => b,
            None => {
                depts.push(DeptSales {
                    dept_id,
                    dept_name: dept_name.clone(),
                    target_margin,
                    units: 0.0,
                    gross_excl_gst: 0.0,
                    gross_total: 0.0,
                    cost: 0.0,
                    cost_till: 0.0,
                    net: 0.0,
                    products: Vec::new(),
                });
                depts.last_mut().unwrap()
            }
        };
        let gross_excl = gross_total / 1.15;
        bucket.units += units;
        bucket.gross_excl_gst += gross_excl;
        bucket.gross_total += gross_total;
        bucket.cost += cost;
        bucket.cost_till += cost_till;
        bucket.net += gross_total;
        bucket.products.push(ProductSales {
            upc,
            name,
            subdept,
            units,
            gross_excl_gst: gross_excl,
            gross_total,
            cost,
            cost_till,
            net: gross_total,
            margin_amt: margin,
        });
    }
    Ok(depts)
}

/// Overview: matched sales windows (today / yesterday / last-week same day /
/// this week / last week / 4-wk avg), stock snapshot, scanback + GP uplift.
pub async fn overview(pool: &SqlitePool, branch: Option<i64>) -> anyhow::Result<OverviewResponse> {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let yesterday = today - chrono::Duration::days(1);
    let last_week_same = today - chrono::Duration::days(7);
    let monday = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    let last_monday = monday - chrono::Duration::days(7);
    let f = iso;

    let (t_today, _, _) = sum_window(pool, &f(today), &f(today + chrono::Duration::days(1)), branch).await?;
    let (t_yday, _, _) = sum_window(pool, &f(yesterday), &f(today), branch).await?;
    let (t_lwsd, _, _) = sum_window(pool, &f(last_week_same), &f(last_week_same + chrono::Duration::days(1)), branch).await?;
    let (t_week, _, _) = sum_window(pool, &f(monday), &f(today + chrono::Duration::days(1)), branch).await?;
    let (t_last_week, _, _) = sum_window(pool, &f(last_monday), &f(monday), branch).await?;
    // 4-week avg of the same weekday
    let mut four_total = 0.0f64;
    for w in 1..=4 {
        let d = today - chrono::Duration::days(7 * w);
        let (v, _, _) = sum_window(pool, &f(d), &f(d + chrono::Duration::days(1)), branch).await?;
        four_total += v;
    }
    let four_wk_avg = four_total / 4.0;

    let pct = |a: f64, b: f64| if b > 0.0 { Some((a - b) / b * 100.0) } else { None };

    // stock snapshot (latest per UPC across branches, or branch-scoped)
    let (stock_items, stock_value, stockout, retail_value, low_stock) = {
        // Stock value on OUR receipt-derived cost (item_cost), not the POS master
        // cost: the master disagrees with the item's own invoices for 268 of the
        // 2,161 stocked items that have receipt history at one branch. Items with
        // no stock row at this branch have no item_cost row either, so they fall
        // back to the master — but their on-hand quantity is 0, so they carry no
        // value either way.
        // NOTE the subquery groups by upc and SUMS the quantity. It used to be
        // `GROUP BY upc, qty`, which collapsed branches holding the SAME quantity
        // of a UPC into one row — 4,198 of 17,235 (upc, qty) pairs on the real
        // data sit at more than one branch, and $417,560 (12%) of stock value
        // vanished from this figure while the Stock report showed it. Counts are
        // now per item, not per (item, quantity) pair.
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT COUNT(*), CAST(COALESCE(SUM(x.qty * COALESCE(ic.unit_cost, i.cost, 0)), 0) AS REAL), \
                    SUM(CASE WHEN x.qty <= 0 THEN 1 ELSE 0 END), \
                    CAST(COALESCE(SUM(x.qty * COALESCE(i.price1, 0)), 0) AS REAL), \
                    SUM(CASE WHEN x.qty > 0 AND x.qty <= 3 THEN 1 ELSE 0 END) \
             FROM (SELECT upc, SUM(qty) AS qty FROM stock_current",
        );
        if let Some(b) = branch {
            qb.push(" WHERE branch_id = ").push_bind(b);
        }
        // The join key is the same branch as the stock filter; across branches the
        // group row (0) is the figure weighted by each branch's quantity.
        qb.push(" GROUP BY upc) x \
                 LEFT JOIN items i ON i.upc = x.upc \
                 LEFT JOIN item_cost ic ON ic.upc = x.upc AND ic.branch_id = ");
        match branch {
            Some(b) => { qb.push_bind(b); }
            None => { qb.push("0"); }
        }
        let row: (i64, f64, i64, f64, i64) = qb.build_query_as().fetch_one(pool).await?;
        row
    };

    // ── basket analytics (rollups from 0013/0014) ───────────────────────────
    let wk_from = f(today - chrono::Duration::days(6));
    let wk_to = f(today + chrono::Duration::days(1));
    let mo_from = f(today - chrono::Duration::days(27));
    let (wk_txns, wk_net, wk_units) = hourly_window(pool, &wk_from, &wk_to, branch).await?;
    let week7_avg = if wk_txns > 0 { wk_net / wk_txns as f64 } else { 0.0 };
    let items_per_basket = if wk_txns > 0 { wk_units / wk_txns as f64 } else { 0.0 };
    let depts = basket_depts(pool, &wk_from, &wk_to, branch, wk_txns as f64).await?;
    let dist = basket_bands(pool, &wk_from, &wk_to, branch).await?;
    let weekday = weekday_curve(pool, &mo_from, &wk_to, branch).await?;
    let peak_hours = peak_hours(pool, &wk_from, &wk_to, branch).await?;
    let payments = payment_shares(pool, &wk_from, &wk_to, branch).await?;
    let voids_today = voids_today(pool, &f(today), branch).await?;

    // 7-day window for scanback + GP
    let (wk_gross, wk_cost, _) = sum_window(pool, &wk_from, &wk_to, branch).await?;
    // Same window, same rows, the tills' own figure — for disclosure only.
    let wk_cost_till = sum_window_till(pool, &wk_from, &wk_to, branch).await?;
    let scanback = scanback_window(pool, &wk_from, &wk_to, branch).await?;
    // GP% on the GST-EXCLUSIVE basis, matching branch_ranking(): revenue is
    // stored GST-inclusive, cost is not. Dividing by the inclusive figure
    // inflates GP by the whole GST share — measured at ~10 points on this
    // data (group 7-day: 29.61% inclusive vs 19.06% exclusive).
    let wk_gross_excl = wk_gross / 1.15;
    let gp_incl_scanback = if wk_gross_excl > 0.0 {
        (wk_gross_excl - wk_cost + scanback) / wk_gross_excl * 100.0
    } else {
        0.0
    };

    Ok(OverviewResponse {
        as_of: now.format("%Y-%m-%d %H:%M:%S").to_string(),
        branch,
        sales: OverviewSales {
            today: t_today,
            yesterday: t_yday,
            last_week_same_day: t_lwsd,
            this_week: t_week,
            last_week: t_last_week,
            four_wk_avg,
            today_vs_yesterday_pct: pct(t_today, t_yday),
            today_vs_last_week_pct: pct(t_today, t_lwsd),
        },
        voids_today,
        stock: OverviewStock {
            items: stock_items,
            value: stock_value,
            retail_value,
            cost_value: stock_value,
            gp_value: retail_value - stock_value,
            sellout_low: 0, // sellout needs forecast rates; filled by UI
            stockout,
            low_stock,
        },
        basket: OverviewBasket {
            week7_avg,
            items_per_basket,
            depts,
            dist,
            weekday,
            peak_hours,
            payments,
        },
        scanback_received: scanback,
        gp_incl_scanback,
        gp_cost: wk_cost,
        gp_cost_till: wk_cost_till,
    })
}

/// Top movers by net over the window, optionally within one dept.
pub async fn top_movers(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
    dept: Option<i64>,
    limit: i64,
) -> anyhow::Result<Vec<TopMover>> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT sd.upc, COALESCE(i.description, sd.upc), COALESCE(d.name, ''), \
                CAST(SUM(sd.units) AS REAL), CAST(SUM(sd.revenue) AS REAL) \
         FROM sales_daily sd \
         LEFT JOIN items i ON i.upc = sd.upc \
         LEFT JOIN departments d ON d.id = i.department_id \
         WHERE sd.sale_date >= ",
    );
    qb.push_bind(from).push(" AND sd.sale_date <= ").push_bind(to); // inclusive 'to'
    if let Some(b) = branch {
        qb.push(" AND sd.branch_id = ").push_bind(b);
    }
    if let Some(d) = dept {
        qb.push(" AND i.department_id = ").push_bind(d);
    }
    qb.push(" GROUP BY sd.upc, i.description, d.name \
             ORDER BY SUM(sd.revenue) DESC LIMIT ").push_bind(limit);
    let rows: Vec<(String, String, String, f64, f64)> = qb.build_query_as().fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(upc, name, dept, units, net)| TopMover { upc, name, dept, parent_upc: None, children: Vec::new(), units, net }).collect())
}

/// Dept movers: top 5 per department over the window.
pub async fn dept_movers(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
) -> anyhow::Result<Vec<DeptMovers>> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT i.department_id, COALESCE(d.name, 'Unknown'), sd.upc, COALESCE(i.description, sd.upc), \
                CAST(SUM(sd.units) AS REAL), CAST(SUM(sd.revenue) AS REAL) \
         FROM sales_daily sd \
         LEFT JOIN items i ON i.upc = sd.upc \
         LEFT JOIN departments d ON d.id = i.department_id \
         WHERE sd.sale_date >= ",
    );
    qb.push_bind(from).push(" AND sd.sale_date <= ").push_bind(to); // inclusive 'to'
    if let Some(b) = branch {
        qb.push(" AND sd.branch_id = ").push_bind(b);
    }
    qb.push(" GROUP BY i.department_id, d.name, sd.upc, i.description \
             ORDER BY i.department_id, SUM(sd.revenue) DESC");
    let rows: Vec<(Option<i64>, String, String, String, f64, f64)> =
        qb.build_query_as().fetch_all(pool).await?;

    let mut out: Vec<DeptMovers> = Vec::new();
    for (dept_id, dept_name, upc, name, units, net) in rows {
        let dept_id = dept_id.unwrap_or(0);
        let bucket = match out.iter_mut().find(|d| d.dept_id == dept_id) {
            Some(b) => b,
            None => {
                out.push(DeptMovers { dept_id, dept_name: dept_name.clone(), movers: Vec::new() });
                out.last_mut().unwrap()
            }
        };
        if bucket.movers.len() < 5 {
            bucket.movers.push(TopMover { upc, name, dept: dept_name.clone(), parent_upc: None, children: Vec::new(), units, net });
        }
    }
    Ok(out)
}

/// Dept weekly: this week vs last week vs 12-wk average per department,
/// with a Total row appended (dept_id "0", name "Total").
pub async fn dept_weekly(pool: &SqlitePool, branch: Option<i64>) -> anyhow::Result<Vec<DeptWeekly>> {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let monday = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    let this_from = monday;
    let this_to = today + chrono::Duration::days(1);
    let last_from = monday - chrono::Duration::days(7);
    let last_to = this_from;
    let avg12_from = monday - chrono::Duration::days(12 * 7);

    let mut qb = sqlx::QueryBuilder::new(
        "SELECT COALESCE(i.department_id, 0), COALESCE(d.name, 'Unknown'), \
                CAST(COALESCE(SUM(CASE WHEN sd.sale_date >= ",
    );
    // this week
    qb.push_bind(iso(this_from)).push(" AND sd.sale_date < ").push_bind(iso(this_to))
        .push(" THEN sd.revenue ELSE 0 END), 0) AS REAL), \
                CAST(COALESCE(SUM(CASE WHEN sd.sale_date >= ")
        .push_bind(iso(last_from)).push(" AND sd.sale_date < ").push_bind(iso(last_to))
        .push(" THEN sd.revenue ELSE 0 END), 0) AS REAL), \
                CAST(COALESCE(SUM(CASE WHEN sd.sale_date >= ")
        .push_bind(iso(avg12_from)).push(" AND sd.sale_date < ").push_bind(iso(this_from))
        .push(" THEN sd.revenue ELSE 0 END), 0) AS REAL) \
         FROM sales_daily sd \
         LEFT JOIN items i ON i.upc = sd.upc \
         LEFT JOIN departments d ON d.id = i.department_id \
         WHERE sd.sale_date >= ");
    qb.push_bind(iso(avg12_from)).push(" AND sd.sale_date < ").push_bind(iso(this_to));
    if let Some(b) = branch {
        qb.push(" AND sd.branch_id = ").push_bind(b);
    }
    qb.push(" AND (d.name IS NULL OR d.name NOT IN ('Non Sales','EPay')) \
             GROUP BY i.department_id, d.name ORDER BY 3 DESC");
    let rows: Vec<(i64, String, f64, f64, f64)> = qb.build_query_as().fetch_all(pool).await?;

    let mut out = Vec::new();
    let (mut t_this, mut t_last, mut t_avg12) = (0.0f64, 0.0f64, 0.0f64);
    for (dept_id, dept_name, this_week, last_week, avg12_raw) in rows {
        let avg12 = avg12_raw / 12.0;
        let delta = if last_week > 0.0 { Some((this_week - last_week) / last_week * 100.0) } else { None };
        let avg_pct = if avg12 > 0.0 { Some((last_week - avg12) / avg12 * 100.0) } else { None };
        t_this += this_week;
        t_last += last_week;
        t_avg12 += avg12;
        out.push(DeptWeekly {
            dept_id: dept_id.to_string(),
            dept_name,
            this_week_gross: this_week,
            last_week_gross: last_week,
            delta_pct: delta,
            avg_12wk: Some(avg12),
            last_week_full_gross: last_week,
            avg_pct,
        });
    }
    out.push(DeptWeekly {
        dept_id: "0".into(),
        dept_name: "Total".into(),
        this_week_gross: t_this,
        last_week_gross: t_last,
        delta_pct: if t_last > 0.0 { Some((t_this - t_last) / t_last * 100.0) } else { None },
        avg_12wk: Some(t_avg12),
        last_week_full_gross: t_last,
        avg_pct: if t_avg12 > 0.0 { Some((t_last - t_avg12) / t_avg12 * 100.0) } else { None },
    });
    Ok(out)
}

// ── R-parity ports (old WebRMS Reports view, over the local DB) ──────────────

#[derive(Debug, serde::Serialize, Clone)]
pub struct StockProduct {
    pub upc: String,
    pub name: String,
    pub subdept: String,
    pub on_hand: f64,
    pub price: f64,
    pub retail_value: f64, // on_hand × price ÷ 1.15 (excl GST, matches old report)
    pub cost_value: f64,
    pub units_30: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct StockDept {
    pub dept_name: String,
    pub items: i64,
    pub units: f64,
    pub retail_value: f64,
    pub cost_value: f64,
    pub gp_value: f64,
    pub products: Vec<StockProduct>,
}

/// R-stock: stock valuation by dept from stock_current × items.cost/price.
/// branch = None aggregates all branches' on-hand per UPC.
pub async fn stock_valuation(pool: &SqlitePool, branch: Option<i64>) -> anyhow::Result<Vec<StockDept>> {
    // 30d units per upc (matches the old report's 30-day window)
    let units30: std::collections::HashMap<String, f64> = sqlx::query_as::<_, (String, f64)>(
        "SELECT upc, COALESCE(SUM(units),0) FROM sales_daily \
         WHERE sale_date >= date('now','-30 days') GROUP BY upc",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let items: Vec<(String, String, String, f64, f64, f64)> = if let Some(b) = branch {
        sqlx::query_as(
            "SELECT i.upc, COALESCE(i.description,''), COALESCE(d.name,''), \
                    CAST(COALESCE(ic.unit_cost, NULLIF(i.cost,0), i.cost_ave, i.purchase_cost, 0) AS REAL), \
                    CAST(COALESCE(i.price1,0) AS REAL), \
                    CAST(COALESCE(sc.qty,0) AS REAL) \
             FROM items i \
             LEFT JOIN departments d ON d.id = i.department_id \
             LEFT JOIN stock_current sc ON sc.upc = i.upc AND sc.branch_id = ?1 \
             LEFT JOIN item_cost ic ON ic.upc = i.upc AND ic.branch_id = ?1 \
             WHERE i.is_active = 1 AND i.non_stock = 0 \
               AND COALESCE(d.name,'') NOT IN ('Non Sales','EPay') \
             ORDER BY d.name, i.description",
        )
        .bind(b)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT i.upc, COALESCE(i.description,''), COALESCE(d.name,''), \
                    CAST(COALESCE(ic.unit_cost, NULLIF(i.cost,0), i.cost_ave, i.purchase_cost, 0) AS REAL), \
                    CAST(COALESCE(i.price1,0) AS REAL), \
                    CAST(COALESCE((SELECT SUM(sc.qty) FROM stock_current sc WHERE sc.upc = i.upc),0) AS REAL) \
             FROM items i \
             LEFT JOIN departments d ON d.id = i.department_id \
             LEFT JOIN item_cost ic ON ic.upc = i.upc AND ic.branch_id = 0 \
             WHERE i.is_active = 1 AND i.non_stock = 0 \
               AND COALESCE(d.name,'') NOT IN ('Non Sales','EPay') \
             ORDER BY d.name, i.description",
        )
        .fetch_all(pool)
        .await?
    };

    let mut depts: Vec<StockDept> = Vec::new();
    let mut cur: Option<String> = None;
    let mut products: Vec<StockProduct> = Vec::new();
    for (upc, name, dept, cost, price, qty) in items {
        if cur.as_deref() != Some(dept.as_str()) {
            if let Some(c) = &cur {
                finish_stock_dept(&mut depts, c, &mut products);
            }
            cur = Some(dept);
        }
        products.push(StockProduct {
            upc: upc.clone(),
            name,
            subdept: String::new(),
            on_hand: qty,
            price,
            retail_value: qty * price / 1.15,
            cost_value: qty * cost,
            units_30: units30.get(&upc).copied().unwrap_or(0.0),
        });
    }
    if let Some(c) = &cur {
        finish_stock_dept(&mut depts, c, &mut products);
    }
    Ok(depts)
}

fn finish_stock_dept(depts: &mut Vec<StockDept>, name: &str, products: &mut Vec<StockProduct>) {
    let retail: f64 = products.iter().map(|p| p.retail_value).sum();
    let cost: f64 = products.iter().map(|p| p.cost_value).sum();
    depts.push(StockDept {
        dept_name: name.to_string(),
        items: products.len() as i64,
        units: products.iter().map(|p| p.on_hand).sum(),
        retail_value: retail,
        cost_value: cost,
        gp_value: retail - cost,
        products: std::mem::take(products),
    });
}

/// R-receipts: GRN ↔ AP reconciliation per supplier over a period.
/// goods-in ('G') and returns ('Z') come from receipts; AP from ap_invoices.
#[derive(Debug, serde::Serialize, Clone)]
pub struct ReceiptRow {
    pub supplier_code: String,
    pub supplier_name: String,
    pub goods_in: f64,     // total cost of 'G' receipts
    pub returns: f64,      // 'Z' credit notes
    pub net_grn: f64,      // goods_in − returns
    pub ap_invoiced: f64,  // ap_invoices.invoice_amount in the window
    pub variance: f64,     // ap_invoiced − net_grn
}

pub async fn receipts_report(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
) -> anyhow::Result<Vec<ReceiptRow>> {
    if let Some(_b) = branch {
        // single-branch variant
        let rows: Vec<(String, String, f64, f64, f64)> = sqlx::query_as(
            "SELECT COALESCE(s.code,''), COALESCE(s.name,''), \
                    CAST(COALESCE((SELECT SUM(total_cost) FROM receipts r WHERE r.supplier_id = s.id \
                       AND r.trans_type = 'G' AND r.logged >= ?1 AND r.logged < date(?2,'+1 day') \
                       AND r.branch_id = ?3),0) AS REAL), \
                    CAST(COALESCE((SELECT SUM(total_cost) FROM receipts r WHERE r.supplier_id = s.id \
                       AND r.trans_type = 'Z' AND r.logged >= ?1 AND r.logged < date(?2,'+1 day') \
                       AND r.branch_id = ?3),0) AS REAL), \
                    CAST(COALESCE((SELECT SUM(invoice_amount) FROM ap_invoices a WHERE a.supplier_id = s.id \
                       AND a.invoice_date >= ?1 AND a.invoice_date < date(?2,'+1 day') \
                       AND a.branch_id = ?3),0) AS REAL) \
             FROM suppliers s WHERE s.is_active = 1 ORDER BY s.code",
        )
        .bind(from).bind(to).bind(_b)
        .fetch_all(pool)
        .await?;
        Ok(rows.into_iter().map(|(c, n, g, z, a)| ReceiptRow {
            supplier_code: c.clone(), supplier_name: n.clone(),
            goods_in: g, returns: z, net_grn: g - z, ap_invoiced: a,
            variance: a - (g - z),
        }).collect())
    } else {
        let rows: Vec<(String, String, f64, f64, f64)> = sqlx::query_as(
            "SELECT COALESCE(s.code,''), COALESCE(s.name,''), \
                    CAST(COALESCE((SELECT SUM(total_cost) FROM receipts r WHERE r.supplier_id = s.id \
                       AND r.trans_type = 'G' AND r.logged >= ?1 AND r.logged < date(?2,'+1 day')),0) AS REAL), \
                    CAST(COALESCE((SELECT SUM(total_cost) FROM receipts r WHERE r.supplier_id = s.id \
                       AND r.trans_type = 'Z' AND r.logged >= ?1 AND r.logged < date(?2,'+1 day')),0) AS REAL), \
                    CAST(COALESCE((SELECT SUM(invoice_amount) FROM ap_invoices a WHERE a.supplier_id = s.id \
                       AND a.invoice_date >= ?1 AND a.invoice_date < date(?2,'+1 day')),0) AS REAL) \
             FROM suppliers s WHERE s.is_active = 1 ORDER BY s.code",
        )
        .bind(from).bind(to)
        .fetch_all(pool)
        .await?;
        Ok(rows.into_iter().map(|(c, n, g, z, a)| ReceiptRow {
            supplier_code: c.clone(), supplier_name: n.clone(),
            goods_in: g, returns: z, net_grn: g - z, ap_invoiced: a,
            variance: a - (g - z),
        }).collect())
    }
}

/// R-stocktakes: stocktake export history from stocktake_runs with the costed
/// variance totals (G-3) + per-run counted lines.
#[derive(Debug, serde::Serialize, Clone)]
pub struct StocktakeRunLine {
    pub upc: String,
    pub description: Option<String>,
    pub stock_on_hand: f64,
    pub counted: f64,
    pub unit_cost: Option<f64>,
    pub variance_units: f64,
    pub variance_cost: f64,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct StocktakeRow {
    pub id: String,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub status: String,
    pub branch_id: Option<i64>,
    pub count_file: Option<String>,
    pub ticket_file: Option<String>,
    pub shrink_total: f64,
    pub overage_total: f64,
    pub lines: Vec<StocktakeRunLine>,
}

pub async fn stocktakes_report(pool: &SqlitePool) -> anyhow::Result<Vec<StocktakeRow>> {
    let rows: Vec<(String, String, Option<String>, String, Option<i64>, Option<String>, Option<String>, f64, f64)> =
        sqlx::query_as(
            "SELECT id, started_at, completed_at, status, branch_id, count_file, ticket_file, \
                    CAST(COALESCE(shrink_total,0) AS REAL), CAST(COALESCE(overage_total,0) AS REAL) \
             FROM stocktake_runs ORDER BY started_at DESC LIMIT 100",
        )
        .fetch_all(pool)
        .await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    // one batched query for all runs' lines
    let line_rows: Vec<(String, String, Option<String>, f64, f64, Option<f64>, f64, f64)> =
        sqlx::query_as(
            "SELECT run_id, upc, description, stock_on_hand, counted, unit_cost, \
                    CAST(COALESCE(variance_units,0) AS REAL), CAST(COALESCE(variance_cost,0) AS REAL) \
             FROM stocktake_run_lines WHERE run_id IN (SELECT id FROM stocktake_runs) \
             ORDER BY run_id, upc",
        )
        .fetch_all(pool)
        .await?;
    let mut by_run: std::collections::HashMap<String, Vec<StocktakeRunLine>> =
        std::collections::HashMap::new();
    for (run_id, upc, description, soh, counted, uc, vu, vc) in line_rows {
        by_run.entry(run_id).or_default().push(StocktakeRunLine {
            upc,
            description,
            stock_on_hand: soh,
            counted,
            unit_cost: uc,
            variance_units: vu,
            variance_cost: vc,
        });
    }
    Ok(rows
        .into_iter()
        .map(|(id, s, c, st, b, cf, tf, shrink, overage)| StocktakeRow {
            shrink_total: shrink,
            overage_total: overage,
            lines: by_run.remove(&id).unwrap_or_default(),
            id: id.clone(),
            started_at: s,
            completed_at: c,
            status: st,
            branch_id: b,
            count_file: cf,
            ticket_file: tf,
        })
        .collect())
}

// ── Payment Mix + Hourly Curve (header-level rollups, migration 0013) ────────

#[derive(Debug, serde::Serialize, Clone)]
pub struct PaymentRow {
    pub media: String,
    pub txns: i64,
    pub value: f64,
    pub fees: f64,
    pub change_amt: f64,
}

pub async fn payment_mix(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<PaymentRow>> {
    let rows: Vec<(String, i64, f64, f64, f64)> = if let Some(b) = branch {
        sqlx::query_as(
            "SELECT media, SUM(txns), CAST(SUM(value) AS REAL), CAST(SUM(fees) AS REAL), CAST(SUM(change_amt) AS REAL) \
             FROM sales_payment WHERE branch_id = ?1 AND sale_date >= ?2 AND sale_date <= ?3 \
             GROUP BY media ORDER BY SUM(value) DESC",
        )
        .bind(b).bind(from).bind(to)
        .fetch_all(pool).await?
    } else {
        sqlx::query_as(
            "SELECT media, SUM(txns), CAST(SUM(value) AS REAL), CAST(SUM(fees) AS REAL), CAST(SUM(change_amt) AS REAL) \
             FROM sales_payment WHERE sale_date >= ?1 AND sale_date <= ?2 \
             GROUP BY media ORDER BY SUM(value) DESC",
        )
        .bind(from).bind(to)
        .fetch_all(pool).await?
    };
    Ok(rows.into_iter().map(|(media, txns, value, fees, change_amt)| PaymentRow { media, txns, value, fees, change_amt }).collect())
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct HourlyRow {
    pub hour: i32,
    pub txns: i64,
    pub net: f64,
    pub stations: i64,
}

pub async fn hourly_curve(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<HourlyRow>> {
    let rows: Vec<(i32, i64, f64, i64)> = if let Some(b) = branch {
        sqlx::query_as(
            "SELECT hour, SUM(txns), CAST(SUM(net) AS REAL), COUNT(DISTINCT station) \
             FROM sales_hourly WHERE branch_id = ?1 AND sale_date >= ?2 AND sale_date <= ?3 \
             GROUP BY hour ORDER BY hour",
        )
        .bind(b).bind(from).bind(to)
        .fetch_all(pool).await?
    } else {
        sqlx::query_as(
            "SELECT hour, SUM(txns), CAST(SUM(net) AS REAL), COUNT(DISTINCT station) \
             FROM sales_hourly WHERE sale_date >= ?1 AND sale_date <= ?2 \
             GROUP BY hour ORDER BY hour",
        )
        .bind(from).bind(to)
        .fetch_all(pool).await?
    };
    Ok(rows.into_iter().map(|(hour, txns, net, stations)| HourlyRow { hour, txns, net, stations }).collect())
}

// ── Overview basket analytics helpers (rollups 0013/0014) ─────────────────────

/// (txns, net, units) over sales_hourly + sales_daily in [from, to).
async fn hourly_window(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<(i64, f64, f64)> {
    let (txns, net): (i64, f64) = if let Some(b) = branch {
        sqlx::query_as("SELECT COALESCE(SUM(txns),0), CAST(COALESCE(SUM(net),0) AS REAL) FROM sales_hourly WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3")
            .bind(b).bind(from).bind(to).fetch_one(pool).await?
    } else {
        sqlx::query_as("SELECT COALESCE(SUM(txns),0), CAST(COALESCE(SUM(net),0) AS REAL) FROM sales_hourly WHERE sale_date>=?1 AND sale_date<?2")
            .bind(from).bind(to).fetch_one(pool).await?
    };
    let units: f64 = if let Some(b) = branch {
        sqlx::query_scalar("SELECT CAST(COALESCE(SUM(units),0) AS REAL) FROM sales_daily WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3")
            .bind(b).bind(from).bind(to).fetch_one(pool).await?
    } else {
        sqlx::query_scalar("SELECT CAST(COALESCE(SUM(units),0) AS REAL) FROM sales_daily WHERE sale_date>=?1 AND sale_date<?2")
            .bind(from).bind(to).fetch_one(pool).await?
    };
    Ok((txns, net, units))
}

async fn basket_depts(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>, baskets: f64) -> anyhow::Result<Vec<BasketDept>> {
    let rows: Vec<(String, String, f64, f64)> = if let Some(b) = branch {
        sqlx::query_as(
            "SELECT dept_id, dept_name, CAST(SUM(net) AS REAL), CAST(SUM(units) AS REAL) \
             FROM sales_basket_dept WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3 \
             GROUP BY dept_id, dept_name ORDER BY SUM(net) DESC",
        ).bind(b).bind(from).bind(to).fetch_all(pool).await?
    } else {
        sqlx::query_as(
            "SELECT dept_id, dept_name, CAST(SUM(net) AS REAL), CAST(SUM(units) AS REAL) \
             FROM sales_basket_dept WHERE sale_date>=?1 AND sale_date<?2 \
             GROUP BY dept_id, dept_name ORDER BY SUM(net) DESC",
        ).bind(from).bind(to).fetch_all(pool).await?
    };
    let total: f64 = rows.iter().map(|r| r.2).sum();
    // top 8 departments, remainder rolled into "Other"
    let mut out: Vec<BasketDept> = rows.iter().take(8).map(|(id, name, net, units)| BasketDept {
        dept_id: id.clone(),
        dept_name: name.clone(),
        avg_net_per_basket: if baskets > 0.0 { net / baskets } else { 0.0 },
        avg_units_per_basket: if baskets > 0.0 { units / baskets } else { 0.0 },
        share_pct: if total > 0.0 { net / total * 100.0 } else { 0.0 },
    }).collect();
    if rows.len() > 8 {
        let (r_net, r_units) = rows.iter().skip(8).fold((0.0f64, 0.0f64), |(a, b), r| (a + r.2, b + r.3));
        out.push(BasketDept {
            dept_id: "0".into(),
            dept_name: "Other".into(),
            avg_net_per_basket: if baskets > 0.0 { r_net / baskets } else { 0.0 },
            avg_units_per_basket: if baskets > 0.0 { r_units / baskets } else { 0.0 },
            share_pct: if total > 0.0 { r_net / total * 100.0 } else { 0.0 },
        });
    }
    Ok(out)
}

async fn basket_bands(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<BasketBand>> {
    let rows: Vec<(String, i64)> = if let Some(b) = branch {
        sqlx::query_as("SELECT band, SUM(txns) FROM sales_basket_band WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3 GROUP BY band ORDER BY MIN(rowid)")
            .bind(b).bind(from).bind(to).fetch_all(pool).await?
    } else {
        sqlx::query_as("SELECT band, SUM(txns) FROM sales_basket_band WHERE sale_date>=?1 AND sale_date<?2 GROUP BY band ORDER BY MIN(rowid)")
            .bind(from).bind(to).fetch_all(pool).await?
    };
    let total: i64 = rows.iter().map(|r| r.1).sum();
    Ok(rows.into_iter().map(|(band, txns)| BasketBand {
        band,
        txns,
        share_pct: if total > 0 { txns as f64 / total as f64 * 100.0 } else { 0.0 },
    }).collect())
}

async fn weekday_curve(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<WeekdayAvg>> {
    let rows: Vec<(i32, i64, f64)> = if let Some(b) = branch {
        sqlx::query_as("SELECT dow, SUM(txns), CAST(SUM(net) AS REAL) FROM sales_hourly WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3 GROUP BY dow ORDER BY dow")
            .bind(b).bind(from).bind(to).fetch_all(pool).await?
    } else {
        sqlx::query_as("SELECT dow, SUM(txns), CAST(SUM(net) AS REAL) FROM sales_hourly WHERE sale_date>=?1 AND sale_date<?2 GROUP BY dow ORDER BY dow")
            .bind(from).bind(to).fetch_all(pool).await?
    };
    Ok(rows.into_iter().map(|(dow, txns, net)| WeekdayAvg {
        dow,
        txns,
        avg_net: if txns > 0 { net / txns as f64 } else { 0.0 },
    }).collect())
}

async fn peak_hours(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<PeakHour>> {
    let rows: Vec<(i32, f64)> = if let Some(b) = branch {
        sqlx::query_as("SELECT hour, CAST(SUM(net) AS REAL) FROM sales_hourly WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3 GROUP BY hour ORDER BY SUM(net) DESC LIMIT 4")
            .bind(b).bind(from).bind(to).fetch_all(pool).await?
    } else {
        sqlx::query_as("SELECT hour, CAST(SUM(net) AS REAL) FROM sales_hourly WHERE sale_date>=?1 AND sale_date<?2 GROUP BY hour ORDER BY SUM(net) DESC LIMIT 4")
            .bind(from).bind(to).fetch_all(pool).await?
    };
    let mut v: Vec<PeakHour> = rows.into_iter().map(|(hour, net)| PeakHour { hour, net }).collect();
    v.sort_by_key(|p| p.hour);
    Ok(v)
}

async fn payment_shares(pool: &SqlitePool, from: &str, to: &str, branch: Option<i64>) -> anyhow::Result<Vec<PaymentShare>> {
    let rows: Vec<(String, f64)> = if let Some(b) = branch {
        sqlx::query_as("SELECT media, CAST(SUM(value) AS REAL) FROM sales_payment WHERE branch_id=?1 AND sale_date>=?2 AND sale_date<?3 GROUP BY media ORDER BY SUM(value) DESC")
            .bind(b).bind(from).bind(to).fetch_all(pool).await?
    } else {
        sqlx::query_as("SELECT media, CAST(SUM(value) AS REAL) FROM sales_payment WHERE sale_date>=?1 AND sale_date<?2 GROUP BY media ORDER BY SUM(value) DESC")
            .bind(from).bind(to).fetch_all(pool).await?
    };
    let total: f64 = rows.iter().map(|r| r.1).sum();
    Ok(rows.into_iter().map(|(media, v)| PaymentShare {
        media,
        share_pct: if total > 0.0 { v / total * 100.0 } else { 0.0 },
    }).collect())
}

async fn voids_today(pool: &SqlitePool, today: &str, branch: Option<i64>) -> anyhow::Result<VoidsSummary> {
    let row: Option<(i64, f64)> = if let Some(b) = branch {
        sqlx::query_as("SELECT SUM(count), CAST(COALESCE(SUM(value),0) AS REAL) FROM voids_daily WHERE branch_id=?1 AND sale_date=?2")
            .bind(b).bind(today).fetch_optional(pool).await?
    } else {
        sqlx::query_as("SELECT SUM(count), CAST(COALESCE(SUM(value),0) AS REAL) FROM voids_daily WHERE sale_date=?1")
            .bind(today).fetch_optional(pool).await?
    };
    Ok(match row {
        Some((count, value)) => VoidsSummary { count, value },
        None => VoidsSummary::default(),
    })
}

// ── Overview: promo uplifts (trailing 30d) ───────────────────────────────────

#[derive(Debug, serde::Serialize, Clone)]
pub struct PromoSummary {
    pub measured: i64,
    pub top: Vec<PromoUplift>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct PromoUplift {
    pub description: String,
    pub net: f64,
    pub units: f64,
}

pub async fn promo_summary(pool: &SqlitePool, from: &str, to: &str) -> anyhow::Result<PromoSummary> {
    // Reuse the promotions RBP resolver: each active condition carries its
    // resolved UPCs. Sum sales_daily net/units per condition in the window.
    let conds = crate::modules::promotions::rbp::active_conditions(pool, None).await?;
    let mut measured: i64 = 0;
    let mut top: Vec<PromoUplift> = Vec::new();
    for c in conds {
        if c.upcs.is_empty() { continue; }
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT CAST(COALESCE(SUM(sd.revenue),0) AS REAL), CAST(COALESCE(SUM(sd.units),0) AS REAL) \
             FROM sales_daily sd WHERE sd.sale_date >= ",
        );
        qb.push_bind(from).push(" AND sd.sale_date <= ").push_bind(to) // inclusive 'to'
          .push(" AND sd.upc IN (");
        let mut sep = qb.separated(", ");
        for u in &c.upcs { sep.push_bind(u); }
        sep.push_unseparated(")");
        let (net, units): (f64, f64) = qb.build_query_as().fetch_one(pool).await?;
        if net > 0.0 || units > 0.0 {
            measured += 1;
            top.push(PromoUplift { description: c.description, net, units });
        }
    }
    top.sort_by(|a, b| b.net.partial_cmp(&a.net).unwrap_or(std::cmp::Ordering::Equal));
    top.truncate(3);
    Ok(PromoSummary { measured, top })
}

// ── Departments list (reports dept filter) ───────────────────────────────────

#[derive(Debug, serde::Serialize, Clone)]
pub struct DeptInfo {
    pub id: i64,
    pub name: String,
}

pub async fn departments(pool: &SqlitePool) -> anyhow::Result<Vec<DeptInfo>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT d.id, COALESCE(d.name, '') FROM departments d \
         WHERE COALESCE(d.name, '') NOT IN ('Non Sales', 'EPay') ORDER BY d.name",
    ).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(id, name)| DeptInfo { id, name }).collect())
}

// ── Store (branch) ranking ──────────────────────────────────────────────────
//
// One row per active branch, ranked by gross sales over an INCLUSIVE [from, to]
// window (every other report in this file treats `to` as exclusive — see the
// handler doc-comment). Money comes from sales_daily, transaction counts from
// sales_hourly; both are aggregated in their own subquery so a branch with N
// sale-days and M hourly rows can never multiply the sums.

#[derive(Debug, serde::Serialize, Clone)]
pub struct BranchRank {
    pub rank: i64,
    pub branch_id: i64,
    pub name: String,
    pub short_name: String,
    pub is_ho: bool,
    pub gross_total: f64,
    pub gross_excl_gst: f64,
    /// Cost of sales on OUR receipt-derived basis — this is what `gp_pct` uses.
    pub cost: f64,
    /// What the tills recorded, for disclosure only (never used in the arithmetic).
    pub cost_till: f64,
    /// Gross profit %, GST-exclusive (gross/1.15 − cost). None when no sales.
    pub gp_pct: Option<f64>,
    /// The same gross profit in dollars — the figure `gp_pct` is a percentage of,
    /// so a store's ranking on GP% can be read against what it is worth in cash.
    pub gp_amt: f64,
    pub units: f64,
    /// None when the branch has no sales_hourly rows (never a false zero).
    pub txns: Option<i64>,
    pub sale_days: i64,
    pub avg_sale: Option<f64>,
    pub last_sale_date: Option<String>,
    pub prev_gross: f64,
    pub change_pct: Option<f64>,
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct BranchRanking {
    pub from: String,
    pub to: String,
    pub compared_from: String,
    pub compared_to: String,
    pub total_gross: f64,
    pub branches: Vec<BranchRank>,
}

pub struct SiteTotals {
    pub branch_id: i64,
    pub name: String,
    pub short_name: String,
    pub is_ho: bool,
    pub gross: f64,
    pub cost: f64,
    pub cost_till: f64,
    units: f64,
    sale_days: i64,
    last_sale: Option<String>,
    txns: i64,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// True for a parseable `YYYY-MM-DD` string.
pub fn valid_date(s: &str) -> bool {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// The comparison window immediately preceding `[from, to]`, of equal length.
pub fn previous_window(from: &str, to: &str) -> anyhow::Result<(String, String)> {
    let f = chrono::NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("invalid 'from' date: {from}"))?;
    let t = chrono::NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("invalid 'to' date: {to}"))?;
    let days = (t - f).num_days() + 1;
    if days < 1 {
        anyhow::bail!("'to' must not precede 'from'");
    }
    let prev_to = f - chrono::Duration::days(1);
    let prev_from = prev_to - chrono::Duration::days(days - 1);
    Ok((
        prev_from.format("%Y-%m-%d").to_string(),
        prev_to.format("%Y-%m-%d").to_string(),
    ))
}

async fn site_totals(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    branch: Option<i64>,
) -> anyhow::Result<Vec<SiteTotals>> {
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT b.id, COALESCE(b.name,''), COALESCE(b.short_name,''), b.is_ho, \
                CAST(COALESCE(s.gross,0) AS REAL), CAST(COALESCE(s.cost,0) AS REAL), \
                CAST(COALESCE(s.cost_till,0) AS REAL), \
                CAST(COALESCE(s.units,0) AS REAL), COALESCE(s.sale_days,0), s.last_sale_date, \
                CAST(COALESCE(h.txns,0) AS INTEGER) \
         FROM branches b \
         LEFT JOIN (SELECT branch_id, SUM(revenue) AS gross, SUM(cost_amount) AS cost, \
                           COALESCE(SUM(cost_till_amount), 0) AS cost_till, \
                           SUM(units) AS units, COUNT(DISTINCT sale_date) AS sale_days, \
                           MAX(sale_date) AS last_sale_date \
                    FROM sales_daily WHERE sale_date >= ",
    );
    qb.push_bind(from)
        .push(" AND sale_date <= ")
        .push_bind(to)
        .push(" GROUP BY branch_id) s ON s.branch_id = b.id \
              LEFT JOIN (SELECT branch_id, SUM(txns) AS txns FROM sales_hourly \
                         WHERE sale_date >= ")
        .push_bind(from)
        .push(" AND sale_date <= ")
        .push_bind(to)
        .push(" GROUP BY branch_id) h ON h.branch_id = b.id \
              WHERE b.is_active = 1");
    if let Some(b) = branch {
        qb.push(" AND b.id = ").push_bind(b);
    }
    qb.push(" ORDER BY COALESCE(s.gross,0) DESC, b.id");
    let rows: Vec<(i64, String, String, bool, f64, f64, f64, f64, i64, Option<String>, i64)> =
        qb.build_query_as().fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|(branch_id, name, short_name, is_ho, gross, cost, cost_till, units, sale_days, last_sale, txns)| {
            SiteTotals { branch_id, name, short_name, is_ho, gross, cost, cost_till, units, sale_days, last_sale, txns }
        })
        .collect())
}

/// Rank active branches by gross sales in `[from, to]` (inclusive), with brief
/// stats and a delta against `[prev_from, prev_to]`.
/// Cost-basis coverage for the materialised `item_cost`: how much of the on-hand
/// value rests on receipted layers versus the POS master fallback, and the items
/// where our cost disagrees with the master by the most money at stake.
///
/// `branch` selects the materialised row to read — 0 is the group figure.
pub async fn cost_coverage(pool: &SqlitePool, branch: i64) -> anyhow::Result<serde_json::Value> {
    let by_source: Vec<(String, i64, f64)> = sqlx::query_as(
        "SELECT source, COUNT(*), COALESCE(SUM(unit_cost * soh), 0) FROM item_cost \
         WHERE branch_id = ?1 GROUP BY source ORDER BY source",
    )
    .bind(branch)
    .fetch_all(pool)
    .await?;

    let disagreements: Vec<(String, String, f64, f64, f64, f64)> = sqlx::query_as(
        "SELECT ic.upc, COALESCE(i.description, ''), ic.soh, ic.unit_cost, \
                COALESCE(i.cost, 0), (ic.unit_cost - COALESCE(i.cost, 0)) * ic.soh \
         FROM item_cost ic JOIN items i ON i.upc = ic.upc \
         WHERE ic.branch_id = ?1 AND COALESCE(i.cost, 0) > 0 \
           AND ABS(ic.unit_cost - COALESCE(i.cost, 0)) > 0.01 \
         ORDER BY ABS((ic.unit_cost - COALESCE(i.cost, 0)) * ic.soh) DESC LIMIT 20",
    )
    .bind(branch)
    .fetch_all(pool)
    .await?;

    let total_value: f64 = by_source.iter().map(|(_, _, v)| *v).sum();
    let total_items: i64 = by_source.iter().map(|(_, n, _)| *n).sum();

    // Corrections we hold for receipt lines. Reported with the basis so a locally
    // amended receipt is never invisible — the whole reason this plan exists is
    // that a cost basis nobody can see is a cost basis nobody can trust.
    let corrections: Vec<(String, String)> = sqlx::query_as(
        "SELECT entity_key, conflict_state FROM app_overrides \
         WHERE entity_type = 'receipt_line' AND field = 'qty_unit_cost' ORDER BY entity_key",
    )
    .fetch_all(pool)
    .await?;

    Ok(serde_json::json!({
        "branch": branch,
        "total_items": total_items,
        "total_value": total_value,
        "by_source": by_source.iter().map(|(source, items, value)| serde_json::json!({
            "source": source,
            "items": items,
            "value": value,
            "value_pct": if total_value > 0.0 { value / total_value * 100.0 } else { 0.0 },
        })).collect::<Vec<_>>(),
        "corrections_count": corrections.len(),
        "corrections_drifted": corrections.iter().filter(|(_, s)| s != "clean").count(),
        "corrections": corrections.iter().map(|(key, state)| serde_json::json!({
            "key": key,
            "state": state,
        })).collect::<Vec<_>>(),
        "worst_master_disagreements": disagreements.iter().map(
            |(upc, description, soh, our_cost, master_cost, delta_value)| serde_json::json!({
                "upc": upc,
                "description": description,
                "soh": soh,
                "our_cost": our_cost,
                "master_cost": master_cost,
                "delta_value": delta_value,
            })).collect::<Vec<_>>(),
    }))
}

pub async fn branch_ranking(
    pool: &SqlitePool,
    from: &str,
    to: &str,
    prev_from: &str,
    prev_to: &str,
    branch: Option<i64>,
) -> anyhow::Result<BranchRanking> {
    let current = site_totals(pool, from, to, branch).await?;
    let prior = site_totals(pool, prev_from, prev_to, branch).await?;
    let prev_by_branch: std::collections::HashMap<i64, f64> =
        prior.into_iter().map(|p| (p.branch_id, p.gross)).collect();

    let mut branches: Vec<BranchRank> = current
        .into_iter()
        .map(|t| {
            let gross_excl_gst = t.gross / 1.15;
            let prev_gross = prev_by_branch.get(&t.branch_id).copied().unwrap_or(0.0);
            let gp_amt = gross_excl_gst - t.cost;
            let gp_pct = if gross_excl_gst > 0.0 {
                Some(round2(gp_amt / gross_excl_gst * 100.0))
            } else {
                None
            };
            let txns = if t.txns > 0 { Some(t.txns) } else { None };
            let avg_sale = txns.map(|n| round2(t.gross / n as f64));
            let change_pct = if prev_gross > 0.0 {
                Some(round2((t.gross - prev_gross) / prev_gross * 100.0))
            } else {
                None
            };
            BranchRank {
                rank: 0, // assigned after sorting
                branch_id: t.branch_id,
                name: t.name,
                short_name: t.short_name,
                is_ho: t.is_ho,
                gross_total: round2(t.gross),
                gross_excl_gst: round2(gross_excl_gst),
                cost: round2(t.cost),
                cost_till: round2(t.cost_till),
                gp_pct,
                gp_amt: round2(gp_amt),
                units: t.units,
                txns,
                sale_days: t.sale_days,
                avg_sale,
                last_sale_date: t.last_sale,
                prev_gross: round2(prev_gross),
                change_pct,
            }
        })
        .collect();

    // stable ordering: gross desc (already), ties by branch id asc
    branches.sort_by(|a, b| {
        b.gross_total
            .partial_cmp(&a.gross_total)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.branch_id.cmp(&b.branch_id))
    });
    for (i, b) in branches.iter_mut().enumerate() {
        b.rank = i as i64 + 1;
    }

    let total_gross = round2(branches.iter().map(|b| b.gross_total).sum());
    Ok(BranchRanking {
        from: from.to_string(),
        to: to.to_string(),
        compared_from: prev_from.to_string(),
        compared_to: prev_to.to_string(),
        total_gross,
        branches,
    })
}
