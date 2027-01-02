// Ingest engine — pull from a Connector into the local SQLite DB.
// Resumable: every table's position lives in `high_watermarks`, so an
// interrupted seed/poll continues where it left off (O-4).

use anyhow::Context;
use serde_json::json;
use sqlx::sqlite::SqlitePool;

use crate::connector::{Connector, HighWater};
use crate::connector::{LiveDepartment, LiveSupplier};

pub const SOURCE_SEED: &str = "seed";
pub const BATCH: i64 = 5000;

/// Full reference pull (branches, departments, suppliers) — small tables,
/// always pulled wholesale. Writes provenance rows + maps ext ids.
pub async fn ingest_reference<C: Connector + ?Sized>(
    pool: &SqlitePool,
    conn: &C,
    source: &str,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;

    // Branches (ext_key = AKPOS ID; local id = same id for the primary HoS DB)
    for b in conn.pull_branches().await? {
        sqlx::query(
            "INSERT INTO branches (id, ext_key, source, source_key, name, short_name, \
                    address, city, region, postcode, country, phone, gst_no, is_ho, last_synced_at) \
             VALUES (?1, ?2, ?3, ?2, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, datetime('now')) \
             ON CONFLICT(id) DO UPDATE SET \
               ext_key=excluded.ext_key, source=excluded.source, source_key=excluded.source_key, \
               name=excluded.name, short_name=excluded.short_name, address=excluded.address, \
               city=excluded.city, region=excluded.region, postcode=excluded.postcode, \
               country=excluded.country, phone=excluded.phone, gst_no=excluded.gst_no, \
               is_ho=excluded.is_ho, last_synced_at=excluded.last_synced_at",
        )
        .bind(b.id)
        .bind(b.id)
        .bind(source)
        .bind(&b.name)
        .bind(&b.short_name)
        .bind(&b.address)
        .bind(&b.city)
        .bind(&b.region)
        .bind(&b.postcode)
        .bind(&b.country)
        .bind(&b.phone)
        .bind(&b.gst_no)
        .bind(b.is_ho)
        .execute(&mut *tx)
        .await?;
    }
    let n = count(&mut tx, "branches").await?;
    tracing::info!("branches: {n} rows");

    for d in conn.pull_departments().await? {
        upsert_department(&mut tx, source, &d).await?;
    }
    let n = count(&mut tx, "departments").await?;
    tracing::info!("departments: {n} rows");

    for s in conn.pull_suppliers().await? {
        upsert_supplier(&mut tx, source, &s).await?;
    }
    let n = count(&mut tx, "suppliers").await?;
    tracing::info!("suppliers: {n} rows");

    tx.commit().await?;
    Ok(())
}

/// Incremental pull for one table. Reads its high-water mark, pulls batches
/// until the source is exhausted, committing each batch (resumable).
pub async fn ingest_items<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let mut hw = load_hw(pool, source, "items").await?;
    let mut total: u64 = 0;
    // O-12: UPCs with app_overrides are protected — the connector must never
    // silently overwrite an app-edited value. Load the set once per ingest.
    let overridden_upcs: std::collections::HashSet<String> =
        sqlx::query_scalar("SELECT DISTINCT entity_key FROM app_overrides WHERE entity_type = 'item'")
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect();
    loop {
        let batch = conn.pull_items(&hw, BATCH).await?;
        let n = batch.rows.len();
        if n == 0 { break; }
        let mut tx = pool.begin().await?;
        for it in &batch.rows {
            upsert_item(&mut tx, source, it, &overridden_upcs).await?;
        }
        // persist high-water inside the same txn as the batch
        if let Some(k) = &batch.next_key {
            set_hw(&mut tx, source, "items", k).await?;
        }
        tx.commit().await?;
        total += n as u64;
        tracing::info!("items: +{n} (total {total}, hw {})", batch.next_key.as_deref().unwrap_or("-"));
        if n < BATCH as usize { break; }
        hw.last_key = batch.next_key;
    }
    Ok(total)
}

pub async fn ingest_stock<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    // stock_current is rebuilt wholesale per branch on every poll (fresh
    // on-hand = latest movement per UPC). No high-water needed.
    let branch_ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM branches WHERE is_active = 1")
        .fetch_all(pool).await?;
    let mut total: u64 = 0;
    let mut tx = pool.begin().await?;
    for b in branch_ids {
        let rows = conn.pull_stock(b).await?;
        let n = rows.len();
        for s in &rows {
            sqlx::query(
                "INSERT INTO stock_current (branch_id, upc, qty, as_of, source) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(branch_id, upc) DO UPDATE SET \
                   qty=excluded.qty, as_of=excluded.as_of, source=excluded.source",
            )
            .bind(s.branch_id).bind(&s.upc).bind(s.qty).bind(&s.as_of).bind(source)
            .execute(&mut *tx).await?;
            total += 1;
        }
        tracing::info!("stock branch {b}: {n} rows");
    }
    tx.commit().await?;
    Ok(total)
}

pub async fn ingest_sales<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let mut hw = load_hw(pool, source, "sales").await?;
    let mut total: u64 = 0;
    loop {
        let batch = conn.pull_sales(&hw, BATCH).await?;
        let n = batch.rows.len();
        if n == 0 { break; }
        let mut tx = pool.begin().await?;
        for s in &batch.rows {
            apply_sale(&mut tx, s).await?;
        }
        if let Some(k) = &batch.next_key {
            set_hw(&mut tx, source, "sales", k).await?;
        }
        tx.commit().await?;
        total += n as u64;
        tracing::info!("sales: +{n} (total {total})");
        if n < BATCH as usize { break; }
        hw.last_key = batch.next_key;
    }
    Ok(total)
}

/// Add one sale line into its `sales_daily` (branch, upc, date) bucket.
///
/// ADD semantics: each line contributes to the bucket. That is right for the
/// incremental pull (each line is seen once) and it is why a re-pull must clear
/// its window first — see `repull_sales_window`.
async fn apply_sale(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    s: &crate::connector::LiveSaleLine,
) -> anyhow::Result<()> {
    // A sale line can reference a code the item master has no row for: AKPOS
    // sells pseudo-items like MAN_DISCOUNT (a manual discount — negative
    // revenue) alongside its barcodes. `sales_daily.upc` REFERENCES items(upc),
    // so without this the insert fails and the whole batch is lost — real
    // revenue dropped by a constraint. Stand up a flagged placeholder instead:
    // non-stock and inactive, so it stays out of stock valuation and the item
    // list, while the sale lands in every revenue figure.
    let created = sqlx::query(
        "INSERT INTO items (upc, source, description, non_stock, is_active) \
         SELECT ?1, 'sales-only', '[sales-only] ' || ?1, 1, 0 \
         WHERE NOT EXISTS (SELECT 1 FROM items WHERE upc = ?1)",
    )
    .bind(&s.upc)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if created > 0 {
        tracing::warn!(
            "sales: '{}' is not in the item master — created a sales-only placeholder (non-stock, inactive)",
            s.upc
        );
    }

    let promo = if s.line_type == "S" { s.units } else { 0.0 };
    let normal = if s.line_type == "N" { s.units } else { 0.0 };
    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, \
                promo_units, normal_units, promo_price, cost_amount, line_margin) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT(branch_id, upc, sale_date) DO UPDATE SET \
           units = units + excluded.units, \
           revenue = revenue + excluded.revenue, \
           promo_units = promo_units + excluded.promo_units, \
           normal_units = normal_units + excluded.normal_units, \
           cost_amount = cost_amount + excluded.cost_amount, \
           line_margin = line_margin + excluded.line_margin",
    )
    .bind(s.branch_id).bind(&s.upc).bind(&s.sale_date)
    .bind(s.units).bind(s.revenue)
    .bind(promo).bind(normal)
    .bind(s.revenue / if s.units != 0.0 { s.units } else { 1.0 })
    .bind(s.cost * s.units)
    .bind(s.revenue - s.cost * s.units)
    .execute(&mut **tx).await?;
    Ok(())
}

/// Repair history: re-pull `sales_daily` for a date window, ignoring (and not
/// advancing) the incremental high-water mark.
///
/// Why this exists: the incremental cursor only ever moves forward, so rows
/// ingested before a pull fix keep the old figures forever — the December 2026
/// revenue defect is still live on any instance that was seeded before the fix.
/// The cursor cannot repair that; a bounded re-pull can.
///
/// Driven by `TransLines` (see `Connector::pull_sales_window`), which recovers the
/// ~1.9% of lines the `ItemMovement` join drops.
///
/// Chunked by week, and each chunk is pulled whole *before* anything is cleared,
/// then cleared and re-added in one transaction. So a chunk is either fully
/// replaced or left exactly as it was — a failed or truncated pull can never leave
/// a range half-cleared. `sales_daily` is an ADD aggregate, so re-adding without
/// clearing would double every figure in the range; clearing is also what makes
/// the command idempotent.
pub async fn repull_sales_window<C: Connector + ?Sized>(
    pool: &SqlitePool,
    conn: &C,
    from: &str,
    to: &str,
) -> anyhow::Result<u64> {
    repull_with_cap(pool, conn, from, to, REPULL_BATCH).await
}

/// Rows a single chunk pull may return. A week of the busiest month is ~25k
/// lines, so a normal week arrives in one query; hitting this means the range
/// holds more than one response and must be split.
const REPULL_BATCH: i64 = 100_000;

/// Days per top-level chunk.
const REPULL_CHUNK_DAYS: i64 = 7;

/// How far back a fresh seed carries sales.
///
/// The tills' own history is short (AKPOS holds ~10 months in total), so a year and
/// a bit covers it with room to spare, and the window is chunked by week so the
/// empty leading weeks cost one cheap query each. Anything older is a deliberate
/// act: `webrms-next repull --from <date>`.
const SEED_HISTORY_DAYS: i64 = 400;

/// `repull_sales_window` with an explicit cap, so tests can force the split path
/// with a handful of rows instead of a hundred thousand.
pub async fn repull_with_cap<C: Connector + ?Sized>(
    pool: &SqlitePool,
    conn: &C,
    from: &str,
    to: &str,
    cap: i64,
) -> anyhow::Result<u64> {
    let start = parse_day(from)?;
    let end = parse_day(to)?;
    anyhow::ensure!(start <= end, "from ({from}) is after to ({to})");

    // A work list rather than recursion: an async fn that calls itself has an
    // unbounded future type (E0391). Seeded with week chunks, newest first so
    // popping works through the range in date order.
    let mut pending: Vec<(chrono::NaiveDate, chrono::NaiveDate)> = Vec::new();
    let mut day = start;
    while day <= end {
        let chunk_end = std::cmp::min(day + chrono::Duration::days(REPULL_CHUNK_DAYS - 1), end);
        pending.push((day, chunk_end));
        day = chunk_end + chrono::Duration::days(1);
    }
    pending.reverse();

    let mut total: u64 = 0;
    while let Some((f, t)) = pending.pop() {
        let fs = f.format("%Y-%m-%d").to_string();
        let ts = t.format("%Y-%m-%d").to_string();

        // Pull the whole chunk before touching a row. Lines are the volume, so a
        // full response on either means the range is too big to trust.
        let lines = conn.pull_ticket_lines(&fs, &ts, cap).await?;
        let n = lines.rows.len();
        let tickets = conn.pull_tickets(&fs, &ts, cap).await?;
        if n as i64 >= cap || tickets.rows.len() as i64 >= cap {
            // A full response: the range may hold more lines than we asked for, so
            // this pull cannot be trusted as complete. Split it and retry — paging
            // instead means a keyset over a long range, whose plan does not return.
            // Nothing has been cleared, so a split costs only the wasted query.
            if f >= t {
                anyhow::bail!(
                    "a single day ({fs}) returned {n} sale lines, at the {cap} cap — raise REPULL_BATCH"
                );
            }
            let mid = f + chrono::Duration::days((t - f).num_days() / 2);
            pending.push((mid + chrono::Duration::days(1), t)); // tail first…
            pending.push((f, mid)); // …so the head comes off next
            continue;
        }

        // Complete in hand: replace in ONE transaction, so the range is either
        // fully replaced or left exactly as it was.
        let mut tx = pool.begin().await?;
        let cleared =
            sqlx::query("DELETE FROM sales_lines WHERE sale_date >= ?1 AND sale_date <= ?2")
                .bind(&fs)
                .bind(&ts)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        // tickets are keyed by the timestamp, lines by the local date the source
        // reports for them; both come from the same value, so the windows agree
        sqlx::query(
            "DELETE FROM sales_tickets WHERE logged >= ?1 AND logged < DATE(?2, '+1 day')",
        )
        .bind(&fs)
        .bind(&ts)
        .execute(&mut *tx)
        .await?;
        for t in &tickets.rows {
            insert_ticket(&mut tx, t).await?;
        }
        for l in &lines.rows {
            insert_line(&mut tx, l).await?;
        }
        derive_sales_daily(&mut tx, &fs, &ts).await?;
        tx.commit().await?;
        tracing::info!(
            "repull: {fs}..{ts}: replaced {cleared} lines with {} lines / {} tickets",
            n,
            tickets.rows.len()
        );
        total += n as u64;
    }

    // Price what was sold at our basis as it stood on the day of the sale. Cheap
    // next to the pull, and it is what makes the lines worth carrying: a restatement
    // with no "today's cost applied to old sales" caveat.
    let priced = crate::cost::replay_line_costs(pool, from, to).await?;
    tracing::info!("repull: priced {priced} sale lines at our own cost basis");
    Ok(total)
}

/// Store one ticket. Idempotent: the re-pull clears its window first, but the
/// incremental path (and any future re-run) must never double a row.
async fn insert_ticket(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    t: &crate::connector::LiveTicket,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO sales_tickets (branch_id, trans_no, station, logged, logged_utc, trans_type, \
                trans_status, the_user, salesperson, customer, receipt_no, lines_no, \
                total_before_tax, total_after_tax, rounding, scan_time, pay_time, shift_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18) \
         ON CONFLICT(branch_id, trans_no, station) DO UPDATE SET \
           logged = excluded.logged, logged_utc = excluded.logged_utc, \
           trans_type = excluded.trans_type, trans_status = excluded.trans_status, \
           the_user = excluded.the_user, salesperson = excluded.salesperson, \
           customer = excluded.customer, receipt_no = excluded.receipt_no, \
           lines_no = excluded.lines_no, total_before_tax = excluded.total_before_tax, \
           total_after_tax = excluded.total_after_tax, rounding = excluded.rounding, \
           scan_time = excluded.scan_time, pay_time = excluded.pay_time, shift_id = excluded.shift_id",
    )
    .bind(t.branch_id).bind(&t.trans_no).bind(t.station)
    .bind(&t.logged).bind(&t.logged_utc).bind(&t.trans_type).bind(&t.trans_status)
    .bind(&t.the_user).bind(&t.salesperson).bind(&t.customer).bind(&t.receipt_no)
    .bind(t.lines_no).bind(t.total_before_tax).bind(t.total_after_tax).bind(t.rounding)
    .bind(t.scan_time).bind(t.pay_time).bind(&t.shift_id)
    .execute(&mut **tx).await?;
    Ok(())
}

/// Store one sale line, exactly as the till recorded it.
///
/// `cost_till` is the POS's own figure and is never overwritten by ours; our basis
/// is filled in beside it by `cost::replay_line_costs`.
async fn insert_line(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    l: &crate::connector::LiveTicketLine,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO sales_lines (branch_id, trans_no, station, line, sale_date, upc, line_type, \
                quantity, price, sub_before_tax, sub_after_tax, discount_id, tax_no, is_voided, \
                reason, cost_till) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
         ON CONFLICT(branch_id, trans_no, station, line) DO UPDATE SET \
           sale_date = excluded.sale_date, upc = excluded.upc, line_type = excluded.line_type, \
           quantity = excluded.quantity, price = excluded.price, \
           sub_before_tax = excluded.sub_before_tax, sub_after_tax = excluded.sub_after_tax, \
           discount_id = excluded.discount_id, tax_no = excluded.tax_no, \
           is_voided = excluded.is_voided, reason = excluded.reason, \
           cost_till = excluded.cost_till",
    )
    .bind(l.branch_id).bind(&l.trans_no).bind(l.station).bind(l.line)
    .bind(&l.sale_date).bind(&l.upc).bind(&l.line_type)
    .bind(l.quantity).bind(l.price).bind(l.sub_before_tax).bind(l.sub_after_tax)
    .bind(l.discount_id).bind(l.tax_no).bind(if l.is_voided { 1 } else { 0 })
    .bind(&l.reason).bind(l.cost_till)
    .execute(&mut **tx).await?;
    Ok(())
}

/// Rebuild `sales_daily` for a window **from the lines we hold**.
///
/// The aggregate is derived, not pulled. That is the point of carrying the
/// transactions: one source of truth, and the reporting rule below is visible here
/// instead of being baked into a query on the POS.
///
/// Two deliberate carry-overs from the old direct pull, because changing either
/// would move historical figures:
///   * the rule is `trans_status = 'C'` — voided lines are NOT filtered out, which
///     is what the previous pull did;
///   * `promo_price` was previously "the unit price of the first line applied"
///     (it was never accumulated, so it depended on pull order). It is now the
///     day's average unit price — deterministic, and the only definition that does
///     not depend on the order rows arrived in.
async fn derive_sales_daily(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    from: &str,
    to: &str,
) -> anyhow::Result<()> {
    // `sales_daily.upc` REFERENCES items(upc) and the tills sell codes the item
    // master has no row for, so stand up the flagged placeholders first — the same
    // rule as the incremental path, and for the same reason: a constraint must
    // never cost us revenue.
    sqlx::query(
        "INSERT INTO items (upc, source, description, non_stock, is_active) \
         SELECT DISTINCT l.upc, 'sales-only', '[sales-only] ' || l.upc, 1, 0 \
         FROM sales_lines l \
         JOIN sales_tickets t ON t.branch_id = l.branch_id AND t.trans_no = l.trans_no \
                              AND t.station = l.station \
         WHERE t.trans_status = 'C' AND l.sale_date >= ?1 AND l.sale_date <= ?2 \
           AND NOT EXISTS (SELECT 1 FROM items WHERE upc = l.upc)",
    )
    .bind(from)
    .bind(to)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM sales_daily WHERE sale_date >= ?1 AND sale_date <= ?2")
        .bind(from)
        .bind(to)
        .execute(&mut **tx)
        .await?;

    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, \
                normal_units, promo_price, cost_amount, line_margin) \
         SELECT l.branch_id, l.upc, l.sale_date, \
                SUM(l.quantity), \
                SUM(l.price * l.quantity), \
                SUM(CASE WHEN l.line_type = 'S' THEN l.quantity ELSE 0 END), \
                SUM(CASE WHEN l.line_type = 'N' THEN l.quantity ELSE 0 END), \
                CASE WHEN SUM(l.quantity) <> 0 \
                     THEN SUM(l.price * l.quantity) / SUM(l.quantity) ELSE 0 END, \
                SUM(l.cost_till * l.quantity), \
                SUM(l.price * l.quantity) - SUM(l.cost_till * l.quantity) \
         FROM sales_lines l \
         JOIN sales_tickets t ON t.branch_id = l.branch_id AND t.trans_no = l.trans_no \
                              AND t.station = l.station \
         WHERE t.trans_status = 'C' AND l.sale_date >= ?1 AND l.sale_date <= ?2 \
         GROUP BY l.branch_id, l.upc, l.sale_date",
    )
    .bind(from)
    .bind(to)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn parse_day(s: &str) -> anyhow::Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|e| anyhow::anyhow!("bad date '{s}': expected YYYY-MM-DD ({e})"))
}

pub async fn ingest_receipts<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let mut hw = load_hw(pool, source, "receipts").await?;
    let mut total: u64 = 0;
    loop {
        let batch = conn.pull_receipts(&hw, BATCH).await?;
        let n = batch.rows.len();
        if n == 0 { break; }
        let mut tx = pool.begin().await?;
        for r in &batch.rows {
            let supplier_id: Option<i64> = sqlx::query_scalar("SELECT id FROM suppliers WHERE code = ?1")
                .bind(r.supplier.as_deref().unwrap_or("")).fetch_optional(&mut *tx).await?;
            let receipt_id: i64 = sqlx::query(
                "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, \
                        invoice_no, total_cost, logged, bill_of_lading, originating_trans_no) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(branch_id, trans_no, station) DO UPDATE SET \
                   trans_type=excluded.trans_type, supplier_id=excluded.supplier_id, \
                   invoice_no=excluded.invoice_no, total_cost=excluded.total_cost, logged=excluded.logged, \
                   bill_of_lading=excluded.bill_of_lading, originating_trans_no=excluded.originating_trans_no",
            )
            .bind(r.branch_id).bind(r.trans_no).bind(r.station).bind(&r.trans_type)
            .bind(supplier_id).bind(&r.invoice_no).bind(r.total_cost).bind(&r.logged)
            .bind(&r.bill_of_lading).bind(r.originating_trans_no)
            .execute(&mut *tx).await?
            .last_insert_rowid();
            // replace detail lines (receipts are append-only in practice)
            sqlx::query("DELETE FROM receipt_lines WHERE receipt_id = ?1").bind(receipt_id).execute(&mut *tx).await?;
            for l in &r.lines {
                sqlx::query(
                    "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost, status, cost_ave_local) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .bind(receipt_id).bind(&l.upc).bind(l.quantity).bind(l.unit_cost)
                .bind(l.ext_cost).bind(&l.status).bind(l.cost_ave_local)
                .execute(&mut *tx).await?;
            }
        }
        if let Some(k) = &batch.next_key {
            set_hw(&mut tx, source, "receipts", k).await?;
        }
        tx.commit().await?;
        total += n as u64;
        tracing::info!("receipts: +{n} (total {total})");
        if n < BATCH as usize { break; }
        hw.last_key = batch.next_key;
    }
    Ok(total)
}

pub async fn ingest_ap<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let mut hw = load_hw(pool, source, "ap").await?;
    let mut total: u64 = 0;
    loop {
        let batch = conn.pull_ap(&hw, BATCH).await?;
        let n = batch.rows.len();
        if n == 0 { break; }
        let mut tx = pool.begin().await?;
        for a in &batch.rows {
            let supplier_id: Option<i64> = sqlx::query_scalar("SELECT id FROM suppliers WHERE code = ?1")
                .bind(a.supplier_code.as_deref().unwrap_or("")).fetch_optional(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO ap_invoices (branch_id, supplier_id, invoice_number, description, \
                        invoice_date, due_date, discount_date, invoice_amount, paid_amount, \
                        discount_amount, discount_pc, po_number, freight, tax_amount1, status, \
                        is_matched, logged) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17) \
                 ON CONFLICT(branch_id, supplier_id, invoice_number) DO UPDATE SET \
                   description=excluded.description, invoice_date=excluded.invoice_date, \
                   due_date=excluded.due_date, discount_date=excluded.discount_date, \
                   invoice_amount=excluded.invoice_amount, paid_amount=excluded.paid_amount, \
                   discount_amount=excluded.discount_amount, discount_pc=excluded.discount_pc, \
                   po_number=excluded.po_number, freight=excluded.freight, \
                   tax_amount1=excluded.tax_amount1, status=excluded.status, \
                   is_matched=excluded.is_matched, logged=excluded.logged",
            )
            .bind(a.branch_id).bind(supplier_id).bind(&a.invoice_number).bind(&a.description)
            .bind(&a.invoice_date).bind(&a.due_date).bind(&a.discount_date)
            .bind(a.invoice_amount).bind(a.paid_amount).bind(a.discount_amount)
            .bind(a.discount_pc).bind(&a.po_number).bind(a.freight).bind(a.tax_amount1)
            .bind(&a.status).bind(a.is_matched).bind(&a.logged)
            .execute(&mut *tx).await?;
        }
        if let Some(k) = &batch.next_key {
            set_hw(&mut tx, source, "ap", k).await?;
        }
        tx.commit().await?;
        total += n as u64;
        tracing::info!("ap: +{n} (total {total})");
        if n < BATCH as usize { break; }
        hw.last_key = batch.next_key;
    }
    Ok(total)
}

pub async fn ingest_promos<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let promos = conn.pull_promos().await?;
    let mut tx = pool.begin().await?;
    for p in &promos {
        sqlx::query(
            "INSERT INTO promo_rules (kind, source, source_key, description, payload, sequence_match, \
                    condition_type, adjustment_type, adjustment_value, effective_start, \
                    effective_end, branch_scope, is_active, last_synced_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, datetime('now')) \
             ON CONFLICT(kind, source, source_key) DO UPDATE SET \
               description=excluded.description, payload=excluded.payload, \
               sequence_match=excluded.sequence_match, condition_type=excluded.condition_type, \
               adjustment_type=excluded.adjustment_type, adjustment_value=excluded.adjustment_value, \
               effective_start=excluded.effective_start, effective_end=excluded.effective_end, \
               branch_scope=excluded.branch_scope, is_active=excluded.is_active, \
               last_synced_at=excluded.last_synced_at",
        )
        .bind(&p.kind).bind(source).bind(&p.source_key).bind(&p.description).bind(&p.payload)
        .bind(&p.sequence_match).bind(&p.condition_type).bind(&p.adjustment_type)
        .bind(p.adjustment_value).bind(&p.effective_start).bind(&p.effective_end)
        .bind(p.branch_scope).bind(!p.inactive)
        .execute(&mut *tx).await?;
    }
    let n = promos.len();
    tx.commit().await?;
    tracing::info!("promos: {n} rows");
    Ok(n as u64)
}

/// RBP set/group materialization (wipe-reload — small reference tables;
/// upsert would leave stale rows behind).
pub async fn ingest_rbp<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<u64> {
    let groups = conn.pull_pricing_groups().await?;
    let sets = conn.pull_pricing_sets().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM pricing_groups").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM pricing_sets").execute(&mut *tx).await?;
    for g in &groups {
        sqlx::query(
            "INSERT INTO pricing_groups (group_id, description, data_key, type, is_active) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(g.group_id).bind(&g.description).bind(&g.data_key).bind(&g.type_).bind(g.is_active)
        .execute(&mut *tx).await?;
    }
    for s in &sets {
        sqlx::query(
            "INSERT INTO pricing_sets (set_id, set_line, group_id, min_qty, max_qty) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(s.set_id).bind(s.set_line).bind(s.group_id).bind(s.min_qty).bind(s.max_qty)
        .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    tracing::info!("rbp: {} groups, {} sets (source {source})", groups.len(), sets.len());
    Ok((groups.len() + sets.len()) as u64)
}

// ── helpers ──────────────────────────────────────────────────────────────────

async fn upsert_department(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, source: &str, d: &LiveDepartment) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO departments (id, ext_key, source, source_key, name, target_margin, last_synced_at) \
         VALUES (?1, ?1, ?2, ?1, ?3, ?4, datetime('now')) \
         ON CONFLICT(id) DO UPDATE SET source=excluded.source, source_key=excluded.source_key, \
           name=excluded.name, target_margin=excluded.target_margin, last_synced_at=excluded.last_synced_at",
    )
    .bind(d.id).bind(source).bind(&d.name).bind(d.target_margin)
    .execute(&mut **tx).await?;
    Ok(())
}

async fn upsert_supplier(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, source: &str, s: &LiveSupplier) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO suppliers (ext_key, source, source_key, code, name, first_name, last_name, \
                disc_group, disc_percent, disc_days, last_synced_at) \
         VALUES (?1, ?2, ?1, ?1, ?3, ?4, ?5, ?6, ?7, ?8, datetime('now')) \
         ON CONFLICT(code) DO UPDATE SET source=excluded.source, source_key=excluded.source_key, \
           name=excluded.name, first_name=excluded.first_name, last_name=excluded.last_name, \
           disc_group=excluded.disc_group, disc_percent=excluded.disc_percent, \
           disc_days=excluded.disc_days, last_synced_at=excluded.last_synced_at",
    )
    .bind(&s.code).bind(source).bind(&s.last_name).bind(&s.first_name)
    .bind(s.disc_group).bind(s.disc_percent).bind(s.disc_days)
    .execute(&mut **tx).await?;
    Ok(())
}

async fn upsert_item(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    source: &str,
    it: &crate::connector::LiveItem,
    overridden_upcs: &std::collections::HashSet<String>,
) -> anyhow::Result<()> {
    let dept_id: Option<i64> = sqlx::query_scalar("SELECT id FROM departments WHERE ext_key = ?1")
        .bind(it.department).fetch_optional(&mut **tx).await?;
    let sup_id: Option<i64> = sqlx::query_scalar("SELECT id FROM suppliers WHERE code = ?1")
        .bind(it.supplier.as_deref().unwrap_or("")).fetch_optional(&mut **tx).await?;

    // O-12 merge rule: when the upc has app_overrides, the APP value wins for
    // the overridden field (never silently clobbered by the connector), and a
    // live value that differs from the override flags external_edit.
    let overrides: std::collections::HashMap<String, serde_json::Value> = if overridden_upcs.contains(&it.upc) {
        sqlx::query_as::<_, (String, String)>(
            "SELECT field, value FROM app_overrides WHERE entity_type = 'item' AND entity_key = ?1",
        )
        .bind(&it.upc)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|(f, v)| (f, serde_json::from_str(&v).unwrap_or(serde_json::Value::Null)))
        .collect()
    } else {
        std::collections::HashMap::new()
    };
    let ov = |field: &str, live: serde_json::Value| -> serde_json::Value {
        overrides.get(field).cloned().unwrap_or(live)
    };
    // resolves supplier override code → id (fallback to live mapping)
    let sup_id_eff: Option<i64> = match overrides.get("supplier_code") {
        Some(v) => match v.as_str() {
            Some(code) if !code.is_empty() => sqlx::query_scalar("SELECT id FROM suppliers WHERE code = ?1")
                .bind(code).fetch_optional(&mut **tx).await?,
            _ => None,
        },
        None => sup_id,
    };

    // tax_code is TEXT locally; the live value is an int code. Normalise both
    // sides to strings for the merge + external-edit comparison.
    let live_tax = it.tax_no.map(|t| t.to_string());
    let tax_eff: Option<String> = overrides.get("tax_code").and_then(|v| v.as_str()).map(|s| s.to_string()).or_else(|| live_tax.clone());

    let live_fields: Vec<(&str, serde_json::Value)> = vec![
        ("sku", json!(it.sku)),
        ("description", json!(it.description)),
        ("supplier_prod_code", json!(it.supplier_prod_code)),
        ("cost", json!(it.cost)),
        ("cost_ave", json!(it.cost_ave)),
        ("purchase_cost", json!(it.purchase_cost)),
        ("price1", json!(it.price1)),
        ("price2", json!(it.price2)),
        ("price3", json!(it.price3)),
        ("price4", json!(it.price4)),
        ("price5", json!(it.price5)),
        ("price6", json!(it.price6)),
        ("price7", json!(it.price7)),
        ("price8", json!(it.price8)),
        ("pack_units", json!(it.pack_units)),
        ("volume_ml", json!(it.volume_ml)),
        ("tax_code", json!(live_tax)),
        ("non_stock", json!(it.non_stock)),
        ("is_active", json!(!it.inactive)),
        ("disc_group", it.disc_group.as_ref().map(|d| json!(d)).unwrap_or(json!(null))),
    ];

    sqlx::query(
        "INSERT INTO items (upc, source, source_key, sku, description, department_id, supplier_id, \
                parent_upc, supplier_prod_code, class, sub_department, disc_group, cost, cost_ave, purchase_cost, \
                price1, price2, price3, price4, price5, price6, price7, price8, \
                tax_code, pack_units, volume_ml, non_stock, is_active, last_synced_at) \
         VALUES (?1, ?2, ?1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                 ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, datetime('now')) \
         ON CONFLICT(upc) DO UPDATE SET \
           source=excluded.source, source_key=excluded.source_key, sku=excluded.sku, \
           description=excluded.description, department_id=excluded.department_id, \
           supplier_id=excluded.supplier_id, parent_upc=excluded.parent_upc, \
           supplier_prod_code=excluded.supplier_prod_code, \
           class=excluded.class, sub_department=excluded.sub_department, disc_group=excluded.disc_group, \
           cost=excluded.cost, cost_ave=excluded.cost_ave, purchase_cost=excluded.purchase_cost, \
           price1=excluded.price1, price2=excluded.price2, price3=excluded.price3, \
           price4=excluded.price4, price5=excluded.price5, price6=excluded.price6, \
           price7=excluded.price7, price8=excluded.price8, tax_code=excluded.tax_code, \
           pack_units=excluded.pack_units, volume_ml=excluded.volume_ml, \
           non_stock=excluded.non_stock, is_active=excluded.is_active, last_synced_at=excluded.last_synced_at",
    )
    .bind(&it.upc).bind(source)
    .bind(ov("sku", json!(it.sku)).as_str().unwrap_or("").to_string())
    .bind(ov("description", json!(it.description)).as_str().unwrap_or("").to_string())
    .bind(dept_id).bind(sup_id_eff).bind(&it.parent_upc)
    .bind(ov("supplier_prod_code", json!(it.supplier_prod_code)).as_str().map(|s| s.to_string()))
    .bind(it.class).bind(it.sub_department)
    .bind(ov("disc_group", json!(it.disc_group)).as_str().map(|s| s.to_string()))
    .bind(ov("cost", json!(it.cost)).as_f64().unwrap_or(it.cost))
    .bind(ov("cost_ave", json!(it.cost_ave)).as_f64().unwrap_or(it.cost_ave))
    .bind(ov("purchase_cost", json!(it.purchase_cost)).as_f64().unwrap_or(it.purchase_cost))
    .bind(ov("price1", json!(it.price1)).as_f64().unwrap_or(it.price1))
    .bind(ov("price2", json!(it.price2)).as_f64().unwrap_or(it.price2))
    .bind(ov("price3", json!(it.price3)).as_f64().unwrap_or(it.price3))
    .bind(ov("price4", json!(it.price4)).as_f64().unwrap_or(it.price4))
    .bind(ov("price5", json!(it.price5)).as_f64().unwrap_or(it.price5))
    .bind(ov("price6", json!(it.price6)).as_f64().unwrap_or(it.price6))
    .bind(ov("price7", json!(it.price7)).as_f64().unwrap_or(it.price7))
    .bind(ov("price8", json!(it.price8)).as_f64().unwrap_or(it.price8))
    .bind(tax_eff)
    .bind(ov("pack_units", json!(it.pack_units)).as_f64().unwrap_or(it.pack_units))
    .bind(ov("volume_ml", json!(it.volume_ml)).as_f64().or(it.volume_ml))
    .bind(ov("non_stock", json!(it.non_stock)).as_bool().unwrap_or(it.non_stock))
    .bind(ov("is_active", json!(!it.inactive)).as_bool().unwrap_or(!it.inactive))
    .execute(&mut **tx).await?;

    // flag external edits: an overridden field whose LIVE value ≠ the stored
    // override means someone changed it directly in Infinity — surface it.
    if !overrides.is_empty() {
        for (field, stored) in &overrides {
            let live = live_fields.iter().find(|(f, _)| f == field).map(|(_, v)| v).unwrap_or(&serde_json::Value::Null);
            let conflict = match (field.as_str(), stored, live) {
                ("description" | "sku" | "supplier_prod_code", serde_json::Value::String(a), serde_json::Value::String(b)) => a != b,
                (_, serde_json::Value::Number(_) | serde_json::Value::Bool(_), _) => stored != live,
                _ => false,
            };
            if conflict {
                sqlx::query("UPDATE app_overrides SET conflict_state = 'external_edit' \
                             WHERE entity_type = 'item' AND entity_key = ?1 AND field = ?2")
                    .bind(&it.upc).bind(field)
                    .execute(&mut **tx).await?;
            }
        }
    }
    Ok(())
}

async fn load_hw(pool: &SqlitePool, source: &str, table: &str) -> anyhow::Result<HighWater> {
    let last: Option<String> = sqlx::query_scalar("SELECT last_key FROM high_watermarks WHERE source = ?1 AND table_name = ?2")
        .bind(source).bind(table).fetch_optional(pool).await?;
    Ok(HighWater { source: source.into(), table: table.into(), last_key: last })
}

async fn set_hw(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, source: &str, table: &str, key: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO high_watermarks (source, table_name, last_key, updated_at) \
         VALUES (?1, ?2, ?3, datetime('now')) \
         ON CONFLICT(source, table_name) DO UPDATE SET last_key=excluded.last_key, updated_at=excluded.updated_at",
    )
    .bind(source).bind(table).bind(key)
    .execute(&mut **tx).await?;
    Ok(())
}

async fn count(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, table: &str) -> anyhow::Result<i64> {
    // sqlx 0.9 rejects dynamic SQL in query() — dispatch on the three known
    // reference tables (internal constants only, never user input).
    let n = match table {
        "branches" => sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM branches").fetch_one(&mut **tx).await?,
        "departments" => sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM departments").fetch_one(&mut **tx).await?,
        "suppliers" => sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM suppliers").fetch_one(&mut **tx).await?,
        other => anyhow::bail!("count: unknown table {other}"),
    };
    Ok(n)
}

/// Run a full seed from a connector into the app DB.
pub async fn run_seed<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str) -> anyhow::Result<()> {
    tracing::info!("=== seed start (source={source}) ===");
    let probe = conn.probe().await.context("probe failed — is the live system reachable?")?;
    tracing::info!("probe: engine={} branches={:?}", probe.engine, probe.branch_ids);

    ingest_reference(pool, conn, source).await?;
    let items = ingest_items(pool, conn, source).await?;
    // Reset the items high-water to Updated-mode ("|" = ts mode from start) so
    // incremental polls catch EDITS to existing UPCs, not just new ones. The
    // first poll re-pulls the catalog once (idempotent upserts), then settles.
    sqlx::query(
        "INSERT INTO high_watermarks (source, table_name, last_key, updated_at) \
         VALUES (?1, 'items', '|', datetime('now')) \
         ON CONFLICT(source, table_name) DO UPDATE SET last_key='|', updated_at=datetime('now')",
    )
    .bind(source)
    .execute(pool)
    .await?;
    let stock = ingest_stock(pool, conn, source).await?;
    // Sales are carried as transactions, not aggregated from `ItemMovement`: the
    // seed is the same lines path the poll uses, so a fresh install and a running
    // one hold the same thing, and the `ItemMovement` defects (missing lines, the
    // fan-out on a repeated UPC) cannot enter through the seed.
    let history_start = (chrono::Local::now().date_naive()
        - chrono::Duration::days(SEED_HISTORY_DAYS))
    .format("%Y-%m-%d")
    .to_string();
    let history_end = (chrono::Local::now().date_naive() + chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let sales = repull_sales_window(pool, conn, &history_start, &history_end).await?;
    let receipts = ingest_receipts(pool, conn, source).await?;
    let ap = ingest_ap(pool, conn, source).await?;
    let promos = ingest_promos(pool, conn, source).await?;
    let rbp = ingest_rbp(pool, conn, source).await?;

    let ext = ingest_sales_ext(pool, conn, source, true).await?;
    let basket = ingest_basket(pool, conn, source, true).await?;
    tracing::info!("=== seed complete: items={items} stock={stock} sales={sales} receipts={receipts} ap={ap} promos={promos} rbp={rbp} ext={ext} basket={basket} ===");
    Ok(())
}

/// Payment-mix + hourly rollups (header-level). Seed: '' = full history;
/// poll: trailing 3 days (idempotent date-keyed upserts, small volume).
pub async fn ingest_sales_ext<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, source: &str, full: bool) -> anyhow::Result<u64> {
    let since = if full {
        String::new()
    } else {
        // trailing 3 days (local date) — re-pulled each poll, upsert-safe
        (chrono::Local::now().date_naive() - chrono::Duration::days(2)).format("%Y-%m-%d").to_string()
    };
    let branch_ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM branches WHERE is_active = 1")
        .fetch_all(pool).await?;
    let mut total: u64 = 0;
    for b in branch_ids {
        let mut tx = pool.begin().await?;
        for p in conn.pull_payments(b, &since).await? {
            sqlx::query(
                "INSERT INTO sales_payment (branch_id, sale_date, media, txns, value, fees, change_amt) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(branch_id, sale_date, media) DO UPDATE SET \
                   txns=excluded.txns, value=excluded.value, fees=excluded.fees, change_amt=excluded.change_amt",
            )
            .bind(p.branch_id).bind(&p.sale_date).bind(&p.media)
            .bind(p.txns).bind(p.value).bind(p.fees).bind(p.change_amt)
            .execute(&mut *tx).await?;
            total += 1;
        }
        for h in conn.pull_hourly(b, &since).await? {
            sqlx::query(
                "INSERT INTO sales_hourly (branch_id, sale_date, hour, dow, station, txns, net) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(branch_id, sale_date, hour, dow, station) DO UPDATE SET \
                   txns=excluded.txns, net=excluded.net",
            )
            .bind(h.branch_id).bind(&h.sale_date).bind(h.hour).bind(h.dow).bind(h.station)
            .bind(h.txns).bind(h.net)
            .execute(&mut *tx).await?;
            total += 1;
        }
        tx.commit().await?;
    }
    let _ = source;
    Ok(total)
}

/// Basket analytics rollups (dept composition + size bands + voids). Full at
/// seed, trailing 3 days per poll (date-keyed upserts, idempotent).
pub async fn ingest_basket<C: Connector + ?Sized>(pool: &SqlitePool, conn: &C, _source: &str, full: bool) -> anyhow::Result<u64> {
    let since = if full {
        String::new()
    } else {
        (chrono::Local::now().date_naive() - chrono::Duration::days(2)).format("%Y-%m-%d").to_string()
    };
    let branch_ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM branches WHERE is_active = 1")
        .fetch_all(pool).await?;
    let mut total: u64 = 0;
    for b in branch_ids {
        let basket = conn.pull_basket(b, &since).await?;
        let mut tx = pool.begin().await?;
        for d in &basket.depts {
            sqlx::query(
                "INSERT INTO sales_basket_dept (branch_id, sale_date, dept_id, dept_name, net, units) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(branch_id, sale_date, dept_id) DO UPDATE SET \
                   dept_name=excluded.dept_name, net=excluded.net, units=excluded.units",
            )
            .bind(b).bind(&d.sale_date).bind(&d.dept_id).bind(&d.dept_name)
            .bind(d.net).bind(d.units)
            .execute(&mut *tx).await?;
            total += 1;
        }
        for band in &basket.bands {
            sqlx::query(
                "INSERT INTO sales_basket_band (branch_id, sale_date, band, txns) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(branch_id, sale_date, band) DO UPDATE SET txns=excluded.txns",
            )
            .bind(b).bind(&band.sale_date).bind(&band.band).bind(band.txns)
            .execute(&mut *tx).await?;
            total += 1;
        }
        for v in &basket.voids {
            sqlx::query(
                "INSERT INTO voids_daily (branch_id, sale_date, count, value) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(branch_id, sale_date) DO UPDATE SET count=excluded.count, value=excluded.value",
            )
            .bind(b).bind(&v.sale_date).bind(v.count).bind(v.value)
            .execute(&mut *tx).await?;
            total += 1;
        }
        tx.commit().await?;
    }
    Ok(total)
}
