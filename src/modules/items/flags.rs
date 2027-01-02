//! Flagged items — the Stock section's worklist.
//!
//! Three questions, all answerable from data we already hold:
//!
//!   cost   the last receipt disagrees with the item's set cost
//!   dup    two or more UPCs look like the same product, worth consolidating
//!   price  the item's price no longer earns its keep, judged against the department
//!
//! The flags are DERIVED, never stored — recomputed from receipts, items and sales on
//! every request — so fixing an item removes its flag with no cleanup, and no row can
//! go stale or keep reporting a problem that is already gone. The only thing stored is
//! the decision the data cannot work out for itself: "we looked, it is fine"
//! (`item_flags`, migration 0018).
//!
//! The parts that can be *wrong* live in the pure functions at the bottom, which are
//! tested directly: the pack-ratio test, the GST convention, the duplicate grouping
//! key, the rank merge, the dismissal rule, the median. The queries above them fetch
//! and hand over, and are checked against the live database.

use serde_json::json;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

/// `YYYY-MM-DD HH:MM:SS` — the format `item_flags` stores, and deliberately the same
/// one `is_dismissed` compares as a string, so the format is part of the rule.
fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Duplicate candidate rows come from three grouping queries; this is one raw result
/// before merging: the rank the signal carries, and the UPCs it grouped.
#[derive(Debug, Clone, PartialEq)]
pub struct DupGroup {
    pub rank: &'static str,
    pub upcs: Vec<String>,
}

// ── cost: receipted at a cost that does not match the item's set cost ─────────

/// Items whose most recent receipt line disagrees with the set cost on the item.
///
/// `min_pct` is the gap at which it is worth looking. The live default is 0.05: the
/// user chose the wider net over the 10% recommendation, knowing it pulls in the
/// unit-of-measure tail — which is why `pack_ratio_like` is returned on every row and
/// is a filter the view applies by default, not a decoration.
///
/// Rows carry the evidence (which receipt, which invoice, which branch, both costs,
/// the quantity and cash impact) because a flag without evidence is not actionable,
/// and `corrected` when an `app_overrides` correction already covers the line — the
/// list must not report the user's own fixes back to them.
pub async fn cost_flags(
    pool: &SqlitePool,
    min_pct: f64,
    limit: i64,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query(
        "WITH last AS ( \
           SELECT rl.upc, CAST(rl.unit_cost AS REAL) AS unit_cost, \
                  CAST(rl.quantity AS REAL) AS quantity, r.branch_id, r.invoice_no, r.logged, \
                  ROW_NUMBER() OVER (PARTITION BY rl.upc ORDER BY r.logged DESC) AS rn \
           FROM receipt_lines rl JOIN receipts r ON r.id = rl.receipt_id \
           WHERE rl.unit_cost > 0) \
         SELECT i.upc, COALESCE(i.description,'') AS description, i.supplier_id, \
                CAST(i.cost AS REAL) AS set_cost, l.unit_cost AS receipt_cost, l.quantity, \
                COALESCE(l.invoice_no,'') AS invoice_no, substr(l.logged,1,10) AS last_receipt, \
                l.branch_id, \
                (SELECT CAST(c.unit_cost AS REAL) FROM item_cost c WHERE c.upc = i.upc \
                   ORDER BY c.unit_cost DESC LIMIT 1) AS our_cost, \
                (SELECT COUNT(*) FROM app_overrides o WHERE o.entity_type = 'receipt_line' \
                   AND o.field = 'qty_unit_cost' AND o.entity_key LIKE i.upc || '%') AS corrections \
         FROM last l JOIN items i ON i.upc = l.upc \
         WHERE l.rn = 1 AND i.cost > 0 AND ABS(l.unit_cost - i.cost) / i.cost > ? \
         ORDER BY ABS(l.unit_cost - i.cost) * l.quantity DESC LIMIT ?",
    )
    .bind(min_pct)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let dismissed = dismissed_keys(pool, "cost").await?;
    let mut out = Vec::new();
    for r in rows {
        let upc: String = r.get("upc");
        if dismissed.contains(&upc) {
            continue;
        }
        let set_cost: f64 = r.get("set_cost");
        let receipt_cost: f64 = r.get("receipt_cost");
        let quantity: f64 = r.get("quantity");
        let our_cost: Option<f64> = r.get("our_cost");
        let corrections: i64 = r.get("corrections");
        let supplier_id: Option<i64> = r.get("supplier_id");
        let branch_id: Option<i64> = r.get("branch_id");
        out.push(json!({
            "upc": upc,
            "description": r.get::<String, _>("description"),
            "supplier_id": supplier_id,
            "set_cost": round2(set_cost),
            "receipt_cost": round2(receipt_cost),
            "our_cost": our_cost.map(round2),
            "delta": round2(receipt_cost - set_cost),
            "ratio": round2(ratio_of(receipt_cost, set_cost)),
            "pack_ratio_like": pack_ratio_like(receipt_cost, set_cost),
            "quantity": round2(quantity),
            "impact": round2((receipt_cost - set_cost).abs() * quantity),
            "pct": round2((receipt_cost - set_cost).abs() / set_cost * 100.0),
            "invoice_no": r.get::<String, _>("invoice_no"),
            "last_receipt": r.get::<String, _>("last_receipt"),
            "branch_id": branch_id,
            "corrected": corrections > 0,
        }));
    }
    Ok(out)
}

// ── duplicates: two or more UPCs that look like the same product ──────────────

/// Candidate duplicate groups, strongest signal first.
///
/// Three signals, deliberately all three (user decision L4):
///   high    same supplier and same supplier product code
///   medium  same supplier and identical description
///   low     identical description, any supplier
///
/// A pair that matches more than one signal is reported once, at its strongest rank —
/// `merge_dup_groups` keys on the UPC set, so the same candidate group cannot appear
/// twice under two different headings.
pub async fn dup_flags(pool: &SqlitePool, limit: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    let signals: [(&'static str, &str); 3] = [
        (
            "high",
            "SELECT GROUP_CONCAT(DISTINCT upc) FROM items \
             WHERE is_active = 1 AND TRIM(COALESCE(supplier_prod_code,'')) <> '' \
             GROUP BY supplier_id, TRIM(supplier_prod_code) HAVING COUNT(DISTINCT upc) > 1",
        ),
        (
            "medium",
            "SELECT GROUP_CONCAT(DISTINCT upc) FROM items \
             WHERE is_active = 1 AND TRIM(COALESCE(description,'')) <> '' \
             GROUP BY supplier_id, LOWER(TRIM(description)) HAVING COUNT(DISTINCT upc) > 1",
        ),
        (
            "low",
            "SELECT GROUP_CONCAT(DISTINCT upc) FROM items \
             WHERE is_active = 1 AND TRIM(COALESCE(description,'')) <> '' \
             GROUP BY LOWER(TRIM(description)) HAVING COUNT(DISTINCT upc) > 1",
        ),
    ];

    let mut raw: Vec<DupGroup> = Vec::new();
    for (rank, sql) in signals {
        for r in sqlx::query(sql).fetch_all(pool).await? {
            let joined: Option<String> = r.get(0);
            if let Some(j) = joined {
                let upcs: Vec<String> = j.split(',').map(|s| s.trim().to_string()).collect();
                if upcs.len() > 1 {
                    raw.push(DupGroup { rank, upcs });
                }
            }
        }
    }
    let merged = merge_dup_groups(raw);

    // Evidence for every candidate UPC in one pass. The UPC set goes over as JSON
    // rather than an IN list (SQLite's variable limit is 999; description-alone
    // grouping reaches past it on this catalogue).
    let all: Vec<String> = merged.iter().flat_map(|g| g.upcs.clone()).collect();
    let ev = evidence_for(pool, &all).await?;

    let dismissed = dismissed_keys(pool, "dup").await?;
    let mut out = Vec::new();
    for g in merged {
        if out.len() as i64 >= limit {
            break;
        }
        let key = dup_group_key(&g.upcs);
        if dismissed.contains(&key) {
            continue;
        }
        let items: Vec<serde_json::Value> =
            g.upcs.iter().filter_map(|u| ev.get(u).cloned()).collect();
        if items.len() < 2 {
            continue; // an item disappeared between grouping and evidence
        }
        out.push(json!({
            "key": key,
            "rank": g.rank,
            "count": items.len(),
            "items": items,
        }));
    }
    Ok(out)
}

/// Per-UPC evidence, keyed by UPC. One query, JSON array of UPCs in.
async fn evidence_for(
    pool: &SqlitePool,
    upcs: &[String],
) -> anyhow::Result<std::collections::HashMap<String, serde_json::Value>> {
    let mut map = std::collections::HashMap::new();
    if upcs.is_empty() {
        return Ok(map);
    }
    let payload = serde_json::to_string(upcs)?;
    let rows = sqlx::query(
        "SELECT i.upc, COALESCE(i.description,'') AS description, i.sku, i.supplier_id, \
                CAST(i.cost AS REAL) AS cost, CAST(i.price1 AS REAL) AS price1, \
                CAST(COALESCE(i.pack_units,0) AS REAL) AS pack_units, \
                (SELECT d.name FROM departments d WHERE d.id = i.department_id) AS dept, \
                (SELECT s.name FROM suppliers s WHERE s.id = i.supplier_id) AS supplier, \
                CAST(COALESCE((SELECT SUM(sc.qty) FROM stock_current sc WHERE sc.upc = i.upc),0) AS REAL) AS soh, \
                (SELECT MAX(substr(r.logged,1,10)) FROM receipt_lines rl \
                   JOIN receipts r ON r.id = rl.receipt_id WHERE rl.upc = i.upc) AS last_receipt, \
                (SELECT MAX(sl.sale_date) FROM sales_lines sl WHERE sl.upc = i.upc) AS last_sale, \
                (SELECT CAST(c.unit_cost AS REAL) FROM item_cost c WHERE c.upc = i.upc \
                   ORDER BY c.unit_cost DESC LIMIT 1) AS our_cost \
         FROM items i WHERE i.upc IN (SELECT value FROM json_each(?))",
    )
    .bind(&payload)
    .fetch_all(pool)
    .await?;
    for r in rows {
        let upc: String = r.get("upc");
        map.insert(
            upc.clone(),
            json!({
                "upc": upc,
                "description": r.get::<String, _>("description"),
                "sku": r.get::<Option<String>, _>("sku"),
                "supplier_id": r.get::<Option<i64>, _>("supplier_id"),
                "supplier": r.get::<Option<String>, _>("supplier"),
                "dept": r.get::<Option<String>, _>("dept"),
                "cost": round2(r.get::<f64, _>("cost")),
                "our_cost": r.get::<Option<f64>, _>("our_cost").map(round2),
                "price1": round2(r.get::<f64, _>("price1")),
                "pack_units": round2(r.get::<f64, _>("pack_units")),
                "soh": round2(r.get::<f64, _>("soh")),
                "last_receipt": r.get::<Option<String>, _>("last_receipt"),
                "last_sale": r.get::<Option<String>, _>("last_sale"),
            }),
        );
    }
    Ok(map)
}

// ── price: items that no longer earn their keep ───────────────────────────────

/// Items whose GP% is below the target, worst money first.
///
/// GP% is computed on the GST-EXCLUSIVE basis in `gp_pct_ex_gst` — the till stores
/// prices GST-inclusive, and dividing by the inclusive figure overstates GP by about
/// ten points, a trap this project has already paid for once. Keeping that arithmetic
/// in one tested function is the point.
///
/// Each row carries the department's own **target margin** (`departments.target_margin`,
/// which the POS already maintains) and the department's median, because a fixed
/// threshold cannot say whether 18% is normal: in Beer (target 25%) it is short, in
/// another department it may be fine.
pub async fn price_flags(
    pool: &SqlitePool,
    min_gp: f64,
    limit: i64,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query(
        "WITH sold AS ( \
           SELECT upc, CAST(SUM(units) AS REAL) AS units FROM sales_daily \
           WHERE sale_date >= date('now','-30 days') GROUP BY upc), \
         cost AS ( \
           SELECT upc, CAST(MAX(unit_cost) AS REAL) AS uc FROM item_cost \
           WHERE unit_cost > 0 GROUP BY upc) \
         SELECT i.upc, COALESCE(i.description,'') AS description, CAST(i.price1 AS REAL) AS price1, \
                c.uc AS our_cost, s.units, i.department_id, \
                (SELECT d.name FROM departments d WHERE d.id = i.department_id) AS dept, \
                (SELECT CAST(d.target_margin AS REAL) FROM departments d WHERE d.id = i.department_id) AS target \
         FROM sold s JOIN items i ON i.upc = s.upc JOIN cost c ON c.upc = s.upc \
         WHERE i.price1 > 0 AND c.uc > 0",
    )
    .fetch_all(pool)
    .await?;

    // Department medians over every item it sells (not just the flagged ones), so the
    // context figure is the department's real behaviour rather than the flagged set's.
    let mut by_dept: std::collections::HashMap<i64, Vec<f64>> = std::collections::HashMap::new();
    let mut scored: Vec<(serde_json::Value, f64, i64)> = Vec::new();
    for r in &rows {
        let price1: f64 = r.get("price1");
        let our_cost: f64 = r.get("our_cost");
        let gp = gp_pct_ex_gst(price1, our_cost);
        let units: f64 = r.get("units");
        let dept_id: Option<i64> = r.get("department_id");
        if gp <= 0.0 {
            continue; // priced below cost is a different conversation, not a GP review
        }
        if let Some(d) = dept_id {
            by_dept.entry(d).or_default().push(gp);
        }
        let gp_30d = units * (price1 / 1.15 - our_cost);
        scored.push((
            json!({
                "upc": r.get::<String, _>("upc"),
                "description": r.get::<String, _>("description"),
                "price1": round2(price1),
                "our_cost": round2(our_cost),
                "gp_pct": round2(gp * 100.0),
                "units_30d": round2(units),
                "gp_30d": round2(gp_30d),
                "department_id": dept_id,
                "dept": r.get::<Option<String>, _>("dept"),
                "dept_target": r.get::<Option<f64>, _>("target"),
                "dept_median": serde_json::Value::Null,
                // filled in below, for the rows that survive the filter
                "cost_old": serde_json::Value::Null,
                "cost_new": serde_json::Value::Null,
                "cost_move_pct": serde_json::Value::Null,
                "rising_cost": false,
            }),
            gp,
            dept_id.unwrap_or(-1),
        ));
    }

    let medians: std::collections::HashMap<i64, f64> = by_dept
        .iter()
        .filter_map(|(d, xs)| median(xs).map(|m| (*d, m)))
        .collect();

    let dismissed = dismissed_keys(pool, "price").await?;
    let mut out: Vec<serde_json::Value> = scored
        .into_iter()
        .filter(|(v, gp, _)| {
            *gp < min_gp && !dismissed.contains(v["upc"].as_str().unwrap_or_default())
        })
        .map(|(mut v, _gp, dept)| {
            if let Some(m) = medians.get(&dept) {
                v["dept_median"] = json!(round2(m * 100.0));
            }
            v
        })
        .collect();
    out.sort_by(|a, b| {
        b["gp_30d"].as_f64().unwrap_or(0.0).partial_cmp(&a["gp_30d"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out.truncate(limit as usize);

    // Cost movement is fetched here, for the rows that actually made the list, rather
    // than as correlated subqueries in the main query where it ran for every item with
    // sales — 3,155 of them, ~230ms of a 460ms query, to serve ~150 rows.
    let flagged: Vec<String> = out
        .iter()
        .filter_map(|v| v["upc"].as_str().map(|s| s.to_string()))
        .collect();
    let trend = cost_trend_for(pool, &flagged).await?;
    for v in out.iter_mut() {
        let upc = v["upc"].as_str().unwrap_or_default().to_string();
        if let Some((old, new)) = trend.get(&upc) {
            let moved = match (old, new) {
                (Some(o), Some(n)) if *o > 0.0 => Some(pct_change(*o, *n)),
                _ => None,
            };
            v["cost_old"] = json!(old.map(round2));
            v["cost_new"] = json!(new.map(round2));
            v["cost_move_pct"] = json!(moved.map(round2));
            v["rising_cost"] = json!(moved.map(|m| m > 0.0).unwrap_or(false));
        }
    }
    Ok(out)
}

/// Cost movement for a named set of UPCs: the first and last receipted cost within the
/// window, i.e. whether the cost has moved since the price was set. `item_cost_history` is
/// written by nothing, so receipts are the only cost history we have.
async fn cost_trend_for(
    pool: &SqlitePool,
    upcs: &[String],
) -> anyhow::Result<std::collections::HashMap<String, (Option<f64>, Option<f64>)>> {
    let mut map = std::collections::HashMap::new();
    if upcs.is_empty() {
        return Ok(map);
    }
    let payload = serde_json::to_string(upcs)?;
    let rows = sqlx::query(
        r#"SELECT rl.upc,
             (SELECT CAST(rl2.unit_cost AS REAL) FROM receipt_lines rl2
                JOIN receipts r2 ON r2.id = rl2.receipt_id
                WHERE rl2.upc = rl.upc AND rl2.unit_cost > 0 AND r2.logged >= datetime('now','-180 days')
                ORDER BY r2.logged ASC LIMIT 1) AS cost_old,
             (SELECT CAST(rl2.unit_cost AS REAL) FROM receipt_lines rl2
                JOIN receipts r2 ON r2.id = rl2.receipt_id
                WHERE rl2.upc = rl.upc AND rl2.unit_cost > 0
                ORDER BY r2.logged DESC LIMIT 1) AS cost_new
           FROM receipt_lines rl WHERE rl.upc IN (SELECT value FROM json_each(?)) GROUP BY rl.upc"#,
    )
    .bind(&payload)
    .fetch_all(pool)
    .await?;
    for r in rows {
        map.insert(
            r.get::<String, _>("upc"),
            (r.get::<Option<f64>, _>("cost_old"), r.get::<Option<f64>, _>("cost_new")),
        );
    }
    Ok(map)
}

// ── counts ────────────────────────────────────────────────────────────────────

/// Headline counts at the default thresholds, from the same detectors the list uses —
/// a second, cheaper definition of "how many" is a second thing to drift.
pub async fn summary(pool: &SqlitePool) -> anyhow::Result<serde_json::Value> {
    const LIST_CAP: i64 = 2000;
    // Independent reads, so run them together rather than one after another. Measured
    // on the live DB: 1.27s serially, 1.13s joined — a small gain, because they contend
    // for the same file at the end, so the wall time sits near the slowest detector
    // rather than the sum. The shape is right even where the win is modest.
    let (cost, dup, price) = tokio::join!(
        cost_flags(pool, DEFAULT_COST_PCT, LIST_CAP),
        dup_flags(pool, LIST_CAP),
        price_flags(pool, DEFAULT_MIN_GP, LIST_CAP)
    );
    let (cost, dup, price) = (cost?, dup?, price?);
    Ok(json!({
        "cost": {
            "count": cost.len(),
            "impact": round2(cost.iter().filter_map(|r| r["impact"].as_f64()).sum()),
            "real_errors": cost.iter().filter(|r| r["pack_ratio_like"] == json!(false)).count(),
            "min_pct": DEFAULT_COST_PCT,
        },
        "dup": {
            "count": dup.len(),
            "items": dup.iter().map(|g| g["count"].as_i64().unwrap_or(0)).sum::<i64>(),
            "high": dup.iter().filter(|g| g["rank"] == json!("high")).count(),
        },
        "price": {
            "count": price.len(),
            "gp_30d": round2(price.iter().filter_map(|r| r["gp_30d"].as_f64()).sum()),
            "min_gp": DEFAULT_MIN_GP,
        },
    }))
}

/// Defaults, in one place. The cost gap is 5% by decision (L2, chosen over the 10%
/// recommendation); GP target is 20% (L3).
pub const DEFAULT_COST_PCT: f64 = 0.05;
pub const DEFAULT_MIN_GP: f64 = 0.20;

// ── dismissals ────────────────────────────────────────────────────────────────

/// Keys dismissed *and still dismissed* for a kind. A snooze that has expired is not
/// in this set, so the flag returns on its own with no sweeper to run.
pub async fn dismissed_keys(
    pool: &SqlitePool,
    kind: &str,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let rows = sqlx::query(
        "SELECT key, snooze_until FROM item_flags WHERE kind = ? AND state = 'dismissed'",
    )
    .bind(kind)
    .fetch_all(pool)
    .await?;
    let now = now_stamp();
    let mut set = std::collections::HashSet::new();
    for r in rows {
        let key: String = r.get("key");
        let snooze: Option<String> = r.get("snooze_until");
        if is_dismissed(snooze.as_deref(), &now) {
            set.insert(key);
        }
    }
    Ok(set)
}

/// Record "we looked and it is fine". `snooze_days` None = until undone.
pub async fn dismiss(
    pool: &SqlitePool,
    kind: &str,
    key: &str,
    by: &str,
    branch: Option<i64>,
    note: Option<&str>,
    snooze_days: Option<i64>,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO item_flags (kind, key, state, note, branch_id, dismissed_by, dismissed_at, snooze_until) \
         VALUES (?1, ?2, 'dismissed', ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(kind, key) DO UPDATE SET state = 'dismissed', note = excluded.note, \
           branch_id = excluded.branch_id, dismissed_by = excluded.dismissed_by, \
           dismissed_at = excluded.dismissed_at, snooze_until = excluded.snooze_until",
    )
    .bind(kind)
    .bind(key)
    .bind(note)
    .bind(branch)
    .bind(by)
    .bind(now_stamp())
    .bind(snooze_days.map(|d| snooze_stamp(d)))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn undismiss(pool: &SqlitePool, kind: &str, key: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM item_flags WHERE kind = ? AND key = ?")
        .bind(kind)
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}

/// Keys dismissed for a kind, with their state, for the view to show and undo.
pub async fn dismissed_list(pool: &SqlitePool, kind: &str) -> anyhow::Result<serde_json::Value> {
    let rows = sqlx::query(
        "SELECT key, note, dismissed_by, dismissed_at, snooze_until FROM item_flags \
         WHERE kind = ? AND state = 'dismissed' ORDER BY dismissed_at DESC",
    )
    .bind(kind)
    .fetch_all(pool)
    .await?;
    let now = now_stamp();
    let out: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            let snooze: Option<String> = r.get("snooze_until");
            json!({
                "key": r.get::<String, _>("key"),
                "note": r.get::<Option<String>, _>("note"),
                "by": r.get::<Option<String>, _>("dismissed_by"),
                "at": r.get::<Option<String>, _>("dismissed_at"),
                "snooze_until": snooze,
                "active": is_dismissed(snooze.as_deref(), &now),
            })
        })
        .collect();
    Ok(json!(out))
}

// ── the decisions (pure, tested) ──────────────────────────────────────────────

/// Is the receipted cost a whole-number multiple of the set cost?
///
/// This is the difference between a wrong cost and a unit-of-measure convention: a
/// case price against a unit price shows up as 2.00 or 6.00. At the 5% threshold the
/// list is full of these, so the view filters them out by default — a filter is only
/// honest if the test behind it is, which is why it lives here with tests rather than
/// inline in the query.
pub fn pack_ratio_like(receipt_cost: f64, set_cost: f64) -> bool {
    if set_cost <= 0.0 || receipt_cost <= 0.0 {
        return false;
    }
    let r = ratio_of(receipt_cost, set_cost);
    // Symmetric on purpose: a receipt below the set cost is the same convention seen
    // from the other side (we bought loose, the item is costed by the case), and 0.5
    // has to read as a pack just as 2.0 does.
    is_pack_multiple(r) || is_pack_multiple(1.0 / r)
}

/// Pack sizes a supplier actually ships in. A near-integer ratio only excuses a
/// difference when it is one of these: 45.92 rounds to 46, but nobody sells a
/// 46-pack, so that shape is an error rather than a convention.
const PACK_SIZES: [i64; 14] = [2, 3, 4, 5, 6, 8, 10, 12, 15, 16, 18, 20, 24, 30];

fn is_pack_multiple(r: f64) -> bool {
    if !(r >= 1.5) {
        return false; // a small gap is a price change, not a pack
    }
    let nearest = r.round();
    if !PACK_SIZES.contains(&(nearest as i64)) {
        return false;
    }
    (r - nearest).abs() / nearest <= 0.02
}

pub fn ratio_of(receipt_cost: f64, set_cost: f64) -> f64 {
    if set_cost <= 0.0 {
        0.0
    } else {
        receipt_cost / set_cost
    }
}

/// GP% on the GST-exclusive basis. Till prices are GST-inclusive; dividing by the
/// inclusive figure overstates GP by ~10 points on NZ GST.
pub fn gp_pct_ex_gst(price_incl_gst: f64, cost: f64) -> f64 {
    let ex = price_incl_gst / 1.15;
    if ex <= 0.0 {
        0.0
    } else {
        (ex - cost) / ex
    }
}

/// A duplicate group's identity: its UPCs sorted and joined. Two signals covering the
/// same UPCs must produce the same key, or the same pair is listed twice under two
/// ranks — and the ordering the query happened to return must not change the key.
pub fn dup_group_key(upcs: &[String]) -> String {
    let mut v: Vec<&str> = upcs.iter().map(|s| s.as_str()).collect();
    v.sort_unstable();
    v.dedup();
    v.join("|")
}

pub fn rank_strength(rank: &str) -> u8 {
    match rank {
        "high" => 3,
        "medium" => 2,
        _ => 1,
    }
}

/// Merge the three signals' raw groups, keeping one entry per UPC set at its strongest
/// rank and dropping nested subsets (a 2-UPC description match inside a 3-UPC product
/// code match is the same investigation, not a second one).
pub fn merge_dup_groups(groups: Vec<DupGroup>) -> Vec<DupGroup> {
    let mut merged: Vec<DupGroup> = Vec::new();
    for g in groups {
        let mut upcs = g.upcs.clone();
        upcs.sort_unstable();
        upcs.dedup();
        if upcs.len() < 2 {
            continue;
        }
        match merged.iter_mut().find(|m| {
            let mut a = m.upcs.clone();
            a.sort_unstable();
            a == upcs
        }) {
            Some(existing) => {
                if rank_strength(g.rank) > rank_strength(existing.rank) {
                    existing.rank = g.rank;
                }
            }
            None => merged.push(DupGroup { rank: g.rank, upcs }),
        }
    }
    // Drop any group whose UPCs are entirely contained in another group's: the larger
    // set carries the same investigation with more evidence.
    let all: Vec<Vec<String>> = merged
        .iter()
        .map(|g| {
            let mut v = g.upcs.clone();
            v.sort_unstable();
            v
        })
        .collect();
    let mut keep = vec![true; merged.len()];
    for i in 0..all.len() {
        for j in 0..all.len() {
            if i != j && all[i].len() < all[j].len() && all[i].iter().all(|u| all[j].contains(u)) {
                keep[i] = false;
            }
        }
    }
    merged
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, g)| g)
        .collect()
}

/// Dismissed? `snooze_until` None means until undone; a timestamp means until then.
/// Both stamps are `YYYY-MM-DD HH:MM:SS`, so the comparison is a plain string
/// comparison — stated here because it is the assumption the rule rests on.
pub fn is_dismissed(snooze_until: Option<&str>, now: &str) -> bool {
    match snooze_until {
        None => true,
        Some(until) => until > now,
    }
}

pub fn pct_change(from: f64, to: f64) -> f64 {
    if from == 0.0 {
        0.0
    } else {
        (to - from) / from * 100.0
    }
}

pub fn median(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn snooze_stamp(days: i64) -> String {
    (chrono::Local::now() + chrono::Duration::days(days))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_price_against_a_unit_price_reads_as_a_pack_not_an_error() {
        // the live shape: Diplomatico set 60.25, receipted 30.12 (0.4999 -> 1/2.00)
        assert!(pack_ratio_like(30.12, 60.25), "bought loose against a case cost");
        assert!(pack_ratio_like(1.00, 6.00), "6.00x");
        // a genuine error is not excused as a pack
        assert!(!pack_ratio_like(45.92, 1.00), "45.92 rounds to 46, which is not a pack");
        assert!(!pack_ratio_like(6.95, 12.11), "1.74 is not a whole multiple");
        assert!(!pack_ratio_like(13.87, 20.37), "1.47 is not a whole multiple");
        assert!(!pack_ratio_like(0.0, 10.0), "no receipt cost");
        assert!(!pack_ratio_like(10.0, 0.0), "no set cost");
    }

    /// The false negative this filter can produce, pinned so it stays visible: a real
    /// doubling error is indistinguishable from a 2-pack by ratio alone. The view
    /// therefore states how many rows the pack filter is hiding rather than filtering
    /// silently — the first live example of this shape (Disaronno) was a keying error.
    #[test]
    fn a_real_doubling_error_looks_exactly_like_a_two_pack() {
        assert!(pack_ratio_like(96.50, 48.25));
        // which is why "corrected" exists separately, and why the header counts hidden rows
    }

    #[test]
    fn the_pack_test_needs_a_plausible_pack_size_not_merely_a_round_number() {
        assert!(pack_ratio_like(50.0, 100.0), "0.50 -> reciprocal 2.00");
        assert!(pack_ratio_like(198.0, 100.0), "1.98 -> 2.00 within 2%");
        assert!(pack_ratio_like(100.0, 2400.0), "24 cases");
        assert!(!pack_ratio_like(190.0, 100.0), "1.90 is 5% off 2");
        assert!(!pack_ratio_like(140.0, 100.0), "1.40 is no pack");
        assert!(!pack_ratio_like(4600.0, 100.0), "46 is round but not a pack");
    }

    #[test]
    fn gp_is_on_the_gst_exclusive_basis() {
        // 79.99 incl, cost 48.25 -> 69.5565 ex -> 30.63%, not the 39.68% the inclusive
        // figure would give. This is the trap the project already paid for once.
        let gp = gp_pct_ex_gst(79.99, 48.25) * 100.0;
        assert!((gp - 30.63).abs() < 0.02, "got {gp}");
        let inclusive = (79.99 - 48.25) / 79.99 * 100.0;
        assert!(inclusive > 39.0 && inclusive < 40.0);
        assert_eq!(gp_pct_ex_gst(0.0, 10.0), 0.0);
    }

    #[test]
    fn a_duplicate_group_key_does_not_depend_on_the_order_it_arrived_in() {
        let a = vec!["9419".into(), "8870".into(), "9060".into()];
        let b = vec!["9060".into(), "9419".into(), "8870".into()];
        assert_eq!(dup_group_key(&a), dup_group_key(&b));
        assert_eq!(dup_group_key(&a), "8870|9060|9419");
    }

    #[test]
    fn the_same_upc_set_under_two_signals_is_one_investigation() {
        let groups = vec![
            DupGroup { rank: "low", upcs: vec!["b".into(), "a".into()] },
            DupGroup { rank: "high", upcs: vec!["a".into(), "b".into()] },
        ];
        let merged = merge_dup_groups(groups);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].rank, "high", "the strongest signal names the group");
    }

    #[test]
    fn a_nested_group_is_dropped_in_favour_of_the_larger_one() {
        let groups = vec![
            DupGroup { rank: "high", upcs: vec!["a".into(), "b".into(), "c".into()] },
            DupGroup { rank: "medium", upcs: vec!["a".into(), "b".into()] },
        ];
        let merged = merge_dup_groups(groups);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].upcs.len(), 3);
    }

    #[test]
    fn a_single_upc_is_never_a_duplicate_group() {
        let merged = merge_dup_groups(vec![DupGroup { rank: "high", upcs: vec!["a".into()] }]);
        assert!(merged.is_empty());
    }

    #[test]
    fn a_dismissal_lasts_until_undone_or_until_its_snooze_expires() {
        let now = "2027-01-02 12:00:00";
        assert!(is_dismissed(None, now), "no snooze means until undone");
        assert!(is_dismissed(Some("2027-02-01 00:00:00"), now));
        assert!(!is_dismissed(Some("2027-01-02 11:59:59"), now), "expired: comes back");
        assert!(!is_dismissed(Some("2026-12-31 00:00:00"), now));
    }

    #[test]
    fn the_median_is_the_middle_one_and_the_middle_pair_averaged() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[7.0]), Some(7.0));
    }

    #[test]
    fn cost_movement_is_a_percentage_of_where_it_started() {
        assert!((pct_change(10.0, 12.0) - 20.0).abs() < 1e-9);
        assert!((pct_change(10.0, 8.0) + 20.0).abs() < 1e-9);
        assert_eq!(pct_change(0.0, 8.0), 0.0);
    }
}
