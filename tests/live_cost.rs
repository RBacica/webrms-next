// Manual verification against a *copy* of a real install's database.
//
// `src/cost.rs` is exercised by unit and smoke tests on small fixtures; this runs
// the same code against production data, where the numbers matter. It is
// `#[ignore]`d because it needs a database path, and it must never point at a
// live file (it deletes and rebuilds `item_cost`).
//
//   mkdir -p ~/.hermes/cache/scratch/livecost
//   cp ~/.hermes/sandbox/wrms-live/hos/data/data.db ~/.hermes/cache/scratch/livecost/data.db
//   WEBRMS_LIVE_DB=~/.hermes/cache/scratch/livecost \
//     cargo test --test live_cost -- --ignored --nocapture

use sqlx::Row;

#[tokio::test]
#[ignore]
async fn recompute_against_a_real_database() {
    let dir = std::env::var("WEBRMS_LIVE_DB").expect("set WEBRMS_LIVE_DB to a COPY directory");
    let pool = webrms_next::db::init_pool(std::path::Path::new(&dir))
        .await
        .expect("pool");

    let written = webrms_next::cost::recompute_item_cost(&pool)
        .await
        .expect("recompute");
    println!("\nitem_cost rows written: {written}");

    for branch in [14i64, 0i64] {
        println!("\n── branch {branch} (0 = group) ──");
        let rows = sqlx::query(
            "SELECT source, COUNT(*) AS items, ROUND(SUM(unit_cost * soh), 2) AS value, \
                    ROUND(SUM(qty_covered), 0) AS covered, ROUND(SUM(qty_fallback), 0) AS fallback \
             FROM item_cost WHERE branch_id = ?1 GROUP BY source ORDER BY source",
        )
        .bind(branch)
        .fetch_all(&pool)
        .await
        .unwrap();
        let total: f64 = rows
            .iter()
            .map(|r| r.get::<f64, _>("value"))
            .sum();
        for r in &rows {
            let value: f64 = r.get("value");
            println!(
                "  {:7} items {:6}  value {:>14.2}  ({:5.1}% of value)  units: {:>8} receipted / {:>6} master",
                r.get::<String, _>("source"),
                r.get::<i64, _>("items"),
                value,
                if total > 0.0 { value / total * 100.0 } else { 0.0 },
                r.get::<f64, _>("covered"),
                r.get::<f64, _>("fallback"),
            );
        }
        println!("  total on-hand value: {total:.2}");

        let worst = sqlx::query(
            "SELECT ic.upc, substr(COALESCE(i.description, ''), 1, 34) AS d, ic.soh, \
                    ROUND(ic.unit_cost, 2) AS ours, ROUND(COALESCE(i.cost, 0), 2) AS master, \
                    ROUND((ic.unit_cost - COALESCE(i.cost, 0)) * ic.soh, 2) AS delta \
             FROM item_cost ic JOIN items i ON i.upc = ic.upc \
             WHERE ic.branch_id = ?1 AND COALESCE(i.cost, 0) > 0 \
               AND ABS(ic.unit_cost - COALESCE(i.cost, 0)) > 0.01 \
             ORDER BY ABS((ic.unit_cost - COALESCE(i.cost, 0)) * ic.soh) DESC LIMIT 5",
        )
        .bind(branch)
        .fetch_all(&pool)
        .await
        .unwrap();
        println!("  worst disagreements with the POS master cost:");
        for r in &worst {
            println!(
                "    ${:>10.2}  {} {}  soh {:>7}  ours {:>8}  master {:>8}",
                r.get::<f64, _>("delta"),
                r.get::<String, _>("upc"),
                r.get::<String, _>("d"),
                r.get::<f64, _>("soh"),
                r.get::<f64, _>("ours"),
                r.get::<f64, _>("master"),
            );
        }
    }
}
