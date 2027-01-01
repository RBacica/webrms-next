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
        (cost / covered, "fifo")
    } else {
        let total = cost + remaining * master_cost;
        (total / soh, "blend")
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
    let layers: Vec<(f64, f64)> = sqlx::query_as(
        "SELECT rl.quantity, COALESCE(rl.unit_cost, 0) FROM receipt_lines rl \
         JOIN receipts r ON r.id = rl.receipt_id \
         WHERE rl.upc = ?1 AND r.trans_type IN ('G','I') AND rl.quantity > 0 \
         ORDER BY r.logged DESC, r.id DESC LIMIT ?2",
    )
    .bind(upc)
    .bind(LAYER_LIMIT)
    .fetch_all(pool)
    .await?;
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
        assert!((naive - 60.0).abs() < 1e-9);
        assert!((correct - 40.0).abs() < 1e-9);
    }
}
