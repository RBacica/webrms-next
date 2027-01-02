//! Our own cost basis.
//!
//! WebRMS-Next cannot correct the POS: the item master in AKPOS is not ours to
//! fix, and it is measurably unreliable — of 2,161 stocked items with receipt
//! history at one branch, 268 carry a master/average cost that disagrees with
//! their own supplier invoices by more than 5% (some by exactly 2x, some with no
//! cost at all), against 39 where our receipt layers are the ones that disagree.
//! So the cost we report comes from receipts we hold and can reconcile
//! (1,943 of 1,944 receipt headers matched their own lines to the cent).
//!
//! Everything here costs the units that are **on hand now**, not a historical
//! sale. Sales keep the cost the till recorded at the time of sale; re-costing
//! past sales from today's layers would move reported GP every time a delivery
//! lands.

use std::collections::HashMap;

use sqlx::SqlitePool;

/// How many receipt layers to walk for one item. Deep enough for the items with
/// the most deliveries (the busiest had 119); the walk stops as soon as it
/// covers the on-hand quantity anyway.
const LAYER_LIMIT: i64 = 200;

/// Average unit cost of `soh` units drawn from `layers`.
///
/// **Ordering contract: `layers` must be newest-first.** Under FIFO the oldest
/// deliveries sell first, so the units still on hand are the most recent
/// deliveries — valuing the remainder therefore starts at the newest layer and
/// works backwards. When the layers cannot cover `soh`, the uncovered remainder
/// is costed at `master_cost` and the provenance is reported as `"blend"`.
///
/// Returns `(cost, source)` where source is `"fifo"` (fully covered by
/// receipts), `"blend"` (partly) or `"master"` (no usable layers).
pub fn fifo_blend_avg_cost(layers: &[(f64, f64)], soh: f64, master_cost: f64) -> (f64, &'static str) {
    if soh <= 0.0 || layers.is_empty() {
        return (master_cost, "master");
    }
    let (cost, _covered, fallback) = fifo_blend_detail(layers, soh, master_cost);
    (cost, if fallback > 0.0 { "blend" } else { "fifo" })
}

/// The same walk, reporting `(unit_cost, qty_covered_from_receipts, qty_fallback)`.
///
/// Split out so the materialised cost can record *how much* of the on-hand
/// quantity rests on receipts versus the master fallback — a distinction the
/// single source label cannot express, and the one that decides whether a report
/// figure is worth trusting.
pub fn fifo_blend_detail(layers: &[(f64, f64)], soh: f64, master_cost: f64) -> (f64, f64, f64) {
    if soh <= 0.0 {
        return (master_cost, 0.0, 0.0);
    }
    let mut remaining = soh;
    let mut cost = 0.0f64;
    let mut covered = 0.0f64;
    for (qty, unit_cost) in layers {
        if *qty <= 0.0 {
            continue;
        }
        let take = remaining.min(*qty);
        if take > 0.0 {
            cost += take * unit_cost;
            covered += take;
            remaining -= take;
        }
        if remaining <= 0.0 {
            break;
        }
    }
    if remaining <= 0.0 {
        (cost / covered, covered, 0.0)
    } else {
        ((cost + remaining * master_cost) / soh, covered, remaining)
    }
}

/// Net returned stock off the layer pool, **newest layer first**.
///
/// Returns arrive as `receipts.trans_type = 'Z'` with positive quantities, so
/// ignoring them leaves returned units sitting in the pool as though they were
/// still available — which overstates cost whenever the return came off a newer
/// delivery. A `Z` line is priced at the item's own cost rather than at a
/// specific layer's, so exact matching is not possible from this data;
/// charging the newest layers is the assumption consistent with the valuation
/// above. (`receipts.originating_trans_no` would allow exact matching if the
/// POS ever populates it.)
pub fn net_layers(layers: &[(f64, f64)], returned: f64) -> Vec<(f64, f64)> {
    let mut left = if returned.is_finite() { returned.max(0.0) } else { 0.0 };
    let mut out = Vec::with_capacity(layers.len());
    for (qty, unit_cost) in layers {
        if left <= 0.0 {
            out.push((*qty, *unit_cost));
            continue;
        }
        let take = left.min(*qty);
        left -= take;
        let remain = *qty - take;
        if remain > 0.0 {
            out.push((remain, *unit_cost));
        }
    }
    out
}

/// A locally-held correction to one receipt line.
///
/// Infinity has no facility to amend a goods-in receipt, so a wrongly-keyed one
/// cannot be fixed at the source and the correction has to live here. It is stored
/// in the existing authority-model table `app_overrides`
/// (`entity_type='receipt_line'`, `entity_key='<upc>|<receipt_id>'`,
/// `field='qty_unit_cost'`, value as JSON) rather than by rewriting
/// `receipt_lines`: pulled data stays faithful to the POS, every correction is
/// enumerable in one place, and deleting the row undoes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Correction {
    pub upc: String,
    pub receipt_id: i64,
    /// What the source line said when the correction was written.
    pub expect_qty: f64,
    pub expect_cost: f64,
    /// What it should read.
    pub qty: f64,
    pub unit_cost: f64,
    pub reason: String,
}

impl Correction {
    pub fn key(&self) -> String {
        format!("{}|{}", self.upc, self.receipt_id)
    }

    pub fn value_json(&self) -> serde_json::Value {
        serde_json::json!({
            "expect_qty": self.expect_qty,
            "expect_cost": self.expect_cost,
            "qty": self.qty,
            "unit_cost": self.unit_cost,
            "reason": self.reason,
        })
    }

    fn from_json(upc: &str, receipt_id: i64, v: &serde_json::Value) -> Option<Correction> {
        Some(Correction {
            upc: upc.to_string(),
            receipt_id,
            expect_qty: v.get("expect_qty")?.as_f64()?,
            expect_cost: v.get("expect_cost")?.as_f64()?,
            qty: v.get("qty")?.as_f64()?,
            unit_cost: v.get("unit_cost")?.as_f64()?,
            reason: v.get("reason").and_then(|r| r.as_str()).unwrap_or("").to_string(),
        })
    }
}

/// Load every held correction, with its stored conflict state.
pub async fn load_corrections(pool: &SqlitePool) -> anyhow::Result<Vec<(Correction, String)>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT entity_key, COALESCE(value, '{}'), conflict_state FROM app_overrides \
         WHERE entity_type = 'receipt_line' AND field = 'qty_unit_cost' ORDER BY entity_key",
    )
    .fetch_all(pool)
    .await?;

    let mut out = Vec::new();
    for (key, value, state) in rows {
        let Some((upc, id)) = key.rsplit_once('|') else {
            tracing::warn!("cost correction '{key}' is not shaped '<upc>|<receipt_id>' — ignored");
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
            tracing::warn!("cost correction '{key}' has unparseable JSON — ignored");
            continue;
        };
        let Ok(receipt_id) = id.parse::<i64>() else {
            tracing::warn!("cost correction '{key}' has a non-numeric receipt id — ignored");
            continue;
        };
        match Correction::from_json(upc, receipt_id, &parsed) {
            Some(c) => out.push((c, state)),
            None => tracing::warn!("cost correction '{key}' is missing fields — ignored"),
        }
    }
    Ok(out)
}

/// Apply held corrections to a layer pool.
///
/// `layers` are `(upc, receipt_id, qty, unit_cost)`, newest first. A correction
/// replaces the matching line's quantity and cost **only if the source still
/// matches what the correction was written against**. Otherwise it is skipped and
/// its key is returned as drifted: if Infinity ever fixes the receipt itself (or a
/// re-seed brings different data), applying our correction on top would double the
/// fault, so it must stop applying and be visible instead.
///
/// Returns the keys of corrections that were expected-but-not-found.
pub fn apply_corrections(
    layers: &mut [(String, i64, f64, f64)],
    corrections: &[Correction],
) -> Vec<String> {
    let mut drifted = Vec::new();
    for c in corrections {
        let mut hit = false;
        for layer in layers.iter_mut() {
            if layer.1 != c.receipt_id || layer.0 != c.upc {
                continue;
            }
            hit = true;
            let matches_source =
                (layer.2 - c.expect_qty).abs() < 1e-6 && (layer.3 - c.expect_cost).abs() < 1e-6;
            if matches_source {
                layer.2 = c.qty;
                layer.3 = c.unit_cost;
            } else {
                drifted.push(c.key());
            }
        }
        if !hit {
            // the receipt line is gone (or is no longer a positive goods layer)
            drifted.push(c.key());
        }
    }
    drifted
}

/// Build the layer pool, newest delivery first, with held corrections applied.
///
/// The single builder for both the on-demand path (`receipt_cost`, one UPC) and
/// the materialised path (`recompute_item_cost`, everything): one ordering
/// contract and one correction rule, so the two figures cannot drift apart.
///
/// Returns the layers keyed by UPC plus the keys of drifted corrections.
async fn build_layers(
    pool: &SqlitePool,
    only_upc: Option<&str>,
) -> anyhow::Result<(HashMap<String, Vec<(f64, f64)>>, Vec<String>)> {
    let rows: Vec<(String, i64, f64, f64)> = sqlx::query_as(
        "SELECT rl.upc, rl.receipt_id, rl.quantity, COALESCE(rl.unit_cost, 0) FROM receipt_lines rl \
         JOIN receipts r ON r.id = rl.receipt_id \
         WHERE r.trans_type IN ('G','I') AND rl.quantity > 0 \
           AND (?1 IS NULL OR rl.upc = ?1) \
         ORDER BY rl.upc, r.logged DESC, r.id DESC",
    )
    .bind(only_upc)
    .fetch_all(pool)
    .await?;

    let mut rows = rows;
    let corrections: Vec<Correction> = load_corrections(pool)
        .await?
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    let drifted = apply_corrections(&mut rows, &corrections);

    let mut layers: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    for (upc, _receipt_id, qty, cost) in rows {
        let v = layers.entry(upc).or_default();
        if v.len() < LAYER_LIMIT as usize {
            v.push((qty, cost));
        }
    }
    Ok((layers, drifted))
}

/// Record drift on the override rows so it surfaces rather than sitting quietly
/// wrong: `external_edit` when the source no longer matches what we corrected,
/// back to `clean` when it matches again.
pub async fn persist_correction_state(
    pool: &SqlitePool,
    drifted: &[String],
) -> anyhow::Result<()> {
    for key in drifted {
        tracing::warn!(
            "cost correction {key} no longer matches the receipt line — not applied (source changed?)"
        );
        sqlx::query(
            "UPDATE app_overrides SET conflict_state = 'external_edit', updated_at = datetime('now') \
             WHERE entity_type = 'receipt_line' AND field = 'qty_unit_cost' AND entity_key = ?1",
        )
        .bind(key)
        .execute(pool)
        .await?;
    }
    // anything not drifted is describing the source correctly again
    let all = load_corrections(pool).await?;
    for (c, state) in all {
        if state != "clean" && !drifted.contains(&c.key()) {
            sqlx::query(
                "UPDATE app_overrides SET conflict_state = 'clean', updated_at = datetime('now') \
                 WHERE entity_type = 'receipt_line' AND field = 'qty_unit_cost' AND entity_key = ?1",
            )
            .bind(c.key())
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Our receipt-derived unit cost for one UPC, with its provenance.
///
/// `branch = Some(id)` costs that branch's on-hand quantity. `None` costs every
/// branch holding stock and weights by quantity, so a group install gets a real
/// cost instead of falling back to the POS master cost for the whole range.
pub async fn receipt_cost(
    pool: &SqlitePool,
    upc: &str,
    branch: Option<i32>,
    master_cost: f64,
) -> anyhow::Result<(f64, &'static str)> {
    // Corrections are applied by the shared builder, so this on-demand path and
    // the materialised table cannot price the same item differently.
    let (layer_map, _drifted) = build_layers(pool, Some(upc)).await?;
    let layers: Vec<(f64, f64)> = layer_map.get(upc).cloned().unwrap_or_default();
    if layers.is_empty() {
        return Ok((master_cost, "master"));
    }

    let returned: f64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(rl.quantity), 0) FROM receipt_lines rl \
         JOIN receipts r ON r.id = rl.receipt_id \
         WHERE rl.upc = ?1 AND r.trans_type = 'Z' AND rl.quantity > 0",
    )
    .bind(upc)
    .fetch_one(pool)
    .await?;
    let layers = net_layers(&layers, returned);
    if layers.is_empty() {
        return Ok((master_cost, "master"));
    }

    let stocks: Vec<(i32, f64)> = match branch {
        Some(b) => {
            sqlx::query_as("SELECT branch_id, qty FROM stock_current WHERE upc = ?1 AND branch_id = ?2 AND qty > 0")
                .bind(upc)
                .bind(b)
                .fetch_all(pool)
                .await?
        }
        None => {
            sqlx::query_as("SELECT branch_id, qty FROM stock_current WHERE upc = ?1 AND qty > 0")
                .bind(upc)
                .fetch_all(pool)
                .await?
        }
    };
    let total_soh: f64 = stocks.iter().map(|(_, q)| *q).sum();
    if total_soh <= 0.0 {
        return Ok((master_cost, "master"));
    }

    let mut weighted = 0.0f64;
    let mut partial = false;
    for (_, soh) in &stocks {
        let (cost, source) = fifo_blend_avg_cost(&layers, *soh, master_cost);
        if source != "fifo" {
            partial = true;
        }
        weighted += cost * soh;
    }
    Ok((weighted / total_soh, if partial { "blend" } else { "fifo" }))
}

/// Recompute the materialised `item_cost` table for every item holding stock.
///
/// One pass of queries for the whole catalogue, rather than the per-item queries
/// `receipt_cost` needs: the stock report alone covers 3,011 items and Dept &
/// Product 7,302, for a figure that only changes when a delivery lands.
///
/// Writes one row per (upc, branch) plus a `branch_id = 0` group row weighted by
/// each branch's quantity — the same arithmetic `receipt_cost` performs on demand,
/// so the two cannot drift.
pub async fn recompute_item_cost(pool: &SqlitePool) -> anyhow::Result<usize> {
    // Layers, newest delivery first. Newest-first is the FIFO *remainder*: under
    // FIFO the oldest units sell first, so what is left on hand is the newest.
    let (layers, drifted) = build_layers(pool, None).await?;
    // surface any correction that no longer matches its receipt line
    persist_correction_state(pool, &drifted).await?;

    let returns: HashMap<String, f64> = sqlx::query_as::<_, (String, f64)>(
        "SELECT rl.upc, SUM(rl.quantity) FROM receipt_lines rl \
         JOIN receipts r ON r.id = rl.receipt_id \
         WHERE r.trans_type = 'Z' AND rl.quantity > 0 GROUP BY rl.upc",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let stock: Vec<(String, i32, f64, f64)> = sqlx::query_as(
        "SELECT sc.upc, sc.branch_id, sc.qty, COALESCE(i.cost, 0) FROM stock_current sc \
         JOIN items i ON i.upc = sc.upc WHERE sc.qty > 0",
    )
    .fetch_all(pool)
    .await?;

    // item -> (master cost, [(branch, on-hand qty)])
    let mut per_item: HashMap<String, (f64, Vec<(i32, f64)>)> = HashMap::new();
    for (upc, branch, qty, master) in stock {
        per_item
            .entry(upc)
            .or_insert((master, Vec::new()))
            .1
            .push((branch, qty));
    }

    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM item_cost").execute(&mut *tx).await?;
    let mut written = 0usize;

    for (upc, (master, branches)) in per_item.iter() {
        let base: Vec<(f64, f64)> = match layers.get(upc) {
            Some(l) => net_layers(l, returns.get(upc).copied().unwrap_or(0.0)),
            None => Vec::new(),
        };
        let mut group_cost = 0.0f64;
        let mut group_soh = 0.0f64;
        let mut group_covered = 0.0f64;
        let mut group_fallback = 0.0f64;
        let mut any_blend = false;

        for (branch, soh) in branches.iter() {
            let (cost, covered, fallback) = if base.is_empty() {
                (*master, 0.0, *soh)
            } else {
                fifo_blend_detail(&base, *soh, *master)
            };
            let source = if base.is_empty() {
                "master"
            } else if fallback > 0.0 {
                any_blend = true;
                "blend"
            } else {
                "fifo"
            };
            sqlx::query(
                "INSERT INTO item_cost (upc, branch_id, unit_cost, source, soh, qty_covered, qty_fallback, computed_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .bind(upc)
            .bind(branch)
            .bind(cost)
            .bind(source)
            .bind(soh)
            .bind(covered)
            .bind(fallback)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            written += 1;
            group_cost += cost * soh;
            group_soh += soh;
            group_covered += covered;
            group_fallback += fallback;
        }

        if group_soh > 0.0 {
            let source = if base.is_empty() {
                "master"
            } else if any_blend || group_fallback > 0.0 {
                "blend"
            } else {
                "fifo"
            };
            sqlx::query(
                "INSERT INTO item_cost (upc, branch_id, unit_cost, source, soh, qty_covered, qty_fallback, computed_at) \
                 VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .bind(upc)
            .bind(group_cost / group_soh)
            .bind(source)
            .bind(group_soh)
            .bind(group_covered)
            .bind(group_fallback)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            written += 1;
        }
    }

    tx.commit().await?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_fully_covered_single_layer() {
        let layers = [(156.0, 40.73)];
        let (avg, src) = fifo_blend_avg_cost(&layers, 94.0, 40.35);
        assert_eq!(src, "fifo");
        assert!((avg - 40.73).abs() < 1e-9);
    }

    #[test]
    fn fifo_fully_covered_multi_layer() {
        let layers = [(60.0, 10.0), (80.0, 20.0)];
        let (avg, src) = fifo_blend_avg_cost(&layers, 100.0, 15.0);
        assert_eq!(src, "fifo");
        assert!((avg - 14.0).abs() < 1e-9);
    }

    #[test]
    fn fifo_partial_blends_with_master() {
        let layers = [(40.0, 10.0)];
        let (avg, src) = fifo_blend_avg_cost(&layers, 100.0, 20.0);
        assert_eq!(src, "blend");
        assert!((avg - 16.0).abs() < 1e-9);
    }

    #[test]
    fn fifo_partial_crosses_layer_boundary() {
        let layers = [(30.0, 10.0), (30.0, 20.0)];
        let (avg, src) = fifo_blend_avg_cost(&layers, 50.0, 99.0);
        assert_eq!(src, "fifo");
        assert!((avg - 14.0).abs() < 1e-9);
    }

    #[test]
    fn fifo_no_receipts_uses_master() {
        let (avg, src) = fifo_blend_avg_cost(&[], 10.0, 42.0);
        assert_eq!(src, "master");
        assert!((avg - 42.0).abs() < 1e-9);
    }

    #[test]
    fn fifo_zero_soh_uses_master() {
        let (avg, src) = fifo_blend_avg_cost(&[(100.0, 5.0)], 0.0, 42.0);
        assert_eq!(src, "master");
        assert!((avg - 42.0).abs() < 1e-9);
    }

    #[test]
    fn fifo_zero_quantity_layers_ignored() {
        let layers = [(0.0, 50.0), (10.0, 5.0)];
        let (avg, src) = fifo_blend_avg_cost(&layers, 10.0, 42.0);
        assert_eq!(src, "fifo");
        assert!((avg - 5.0).abs() < 1e-9);
    }

    #[test]
    fn net_layers_removes_from_the_newest_layer_first() {
        // newest-first: 10 @ 60.00, then 10 @ 40.00
        let layers = [(10.0, 60.0), (10.0, 40.0)];
        let netted = net_layers(&layers, 4.0);
        assert_eq!(netted, vec![(6.0, 60.0), (10.0, 40.0)]);
        // and the cost of 10 on hand after that return is the mixed figure
        let (avg, src) = fifo_blend_avg_cost(&netted, 10.0, 0.0);
        assert_eq!(src, "fifo");
        assert!((avg - 52.0).abs() < 1e-9, "6@60 + 4@40 = 52");
    }

    #[test]
    fn net_layers_spills_into_the_next_layer() {
        let layers = [(10.0, 60.0), (10.0, 40.0)];
        let netted = net_layers(&layers, 14.0);
        assert_eq!(netted, vec![(6.0, 40.0)]);
    }

    #[test]
    fn net_layers_returning_everything_leaves_no_layers() {
        let layers = [(10.0, 60.0), (5.0, 40.0)];
        assert!(net_layers(&layers, 15.0).is_empty());
        // more returned than received is impossible, but must not go negative
        assert!(net_layers(&layers, 40.0).is_empty());
    }

    #[test]
    fn net_layers_with_no_returns_is_a_no_op() {
        let layers = [(10.0, 60.0), (10.0, 40.0)];
        assert_eq!(net_layers(&layers, 0.0), layers.to_vec());
    }

    #[test]
    fn a_fully_returned_newest_layer_stops_overstating_cost() {
        // Bought 10 @ 40, then 10 @ 60, then returned the whole newer delivery.
        // Ignoring the return costs the 10 on hand at 60; netting costs it at 40.
        let layers = [(10.0, 60.0), (10.0, 40.0)];
        let (naive, _) = fifo_blend_avg_cost(&layers, 10.0, 0.0);
        let netted = net_layers(&layers, 10.0);
        let (correct, src) = fifo_blend_avg_cost(&netted, 10.0, 0.0);
        assert_eq!(src, "fifo");
        assert!((naive - 60.0).abs() < 1e-9, "ignoring the return costs the units at the newer delivery");
        assert!((correct - 40.0).abs() < 1e-9);
    }

    #[test]
    fn a_correction_rewrites_the_layer_it_names() {
        // Disaronno @ SH2: receipt 3430 keyed 6 @ 96.50 for a 12 @ 48.25 delivery.
        let mut layers = vec![
            ("8001110016303".to_string(), 3430i64, 6.0, 96.50),
            ("8001110016303".to_string(), 3416, 3.0, 48.25),
        ];
        let corr = Correction {
            upc: "8001110016303".into(),
            receipt_id: 3430,
            expect_qty: 6.0,
            expect_cost: 96.50,
            qty: 12.0,
            unit_cost: 48.25,
            reason: "keyed 6 @ 96.50 for a 12 @ 48.25 delivery".into(),
        };
        let drifted = apply_corrections(&mut layers, &[corr]);
        assert!(drifted.is_empty(), "the source matched, so nothing drifted");
        assert_eq!(layers[0].2, 12.0);
        assert_eq!(layers[0].3, 48.25);
        // the untouched line is untouched
        assert_eq!(layers[1].2, 3.0);
        assert_eq!(layers[1].3, 48.25);

        // 6 units on hand at SH2 now cost 48.25, not 96.50
        let pool: Vec<(f64, f64)> = layers.iter().map(|(_, _, q, c)| (*q, *c)).collect();
        let (cost, src) = fifo_blend_avg_cost(&pool, 6.0, 60.25);
        assert_eq!(src, "fifo");
        assert!((cost - 48.25).abs() < 1e-9, "got {cost}");
    }

    #[test]
    fn a_correction_whose_source_changed_is_not_applied() {
        // The receipt was fixed at the source (now 12 @ 48.25). Our correction was
        // written against 6 @ 96.50, so it must stand down: applying it on top of an
        // already-correct receipt would invent a new fault.
        let mut layers = vec![("8001110016303".to_string(), 3430i64, 12.0, 48.25)];
        let corr = Correction {
            upc: "8001110016303".into(),
            receipt_id: 3430,
            expect_qty: 6.0,
            expect_cost: 96.50,
            qty: 12.0,
            unit_cost: 48.25,
            reason: "stale".into(),
        };
        let drifted = apply_corrections(&mut layers, &[corr]);
        assert_eq!(drifted, vec!["8001110016303|3430".to_string()]);
        assert_eq!(layers[0].2, 12.0, "the layer is left as the source has it");
        assert_eq!(layers[0].3, 48.25);
    }

    #[test]
    fn a_correction_for_a_missing_line_is_reported_not_invented() {
        let mut layers = vec![("9419257200933".to_string(), 1i64, 5.0, 6.95)];
        let corr = Correction {
            upc: "8001110016303".into(),
            receipt_id: 3430,
            expect_qty: 6.0,
            expect_cost: 96.50,
            qty: 12.0,
            unit_cost: 48.25,
            reason: "line vanished".into(),
        };
        let drifted = apply_corrections(&mut layers, &[corr]);
        assert_eq!(drifted, vec!["8001110016303|3430".to_string()]);
        assert_eq!(layers.len(), 1, "nothing added for a line that is not there");
        assert_eq!(layers[0].3, 6.95);
    }
}
