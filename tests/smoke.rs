use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use webrms_next::config::AppConfig;
use webrms_next::state::AppState;

/// Boot a scratch install in a temp dir and return the router.
async fn test_app() -> (axum::Router, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    (webrms_next::build_app(state), tmp)
}

async fn post(router: &axum::Router, uri: &str, body: &str) -> (StatusCode, String) {
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let resp_body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&resp_body).to_string())
}

async fn get(router: &axum::Router, uri: &str) -> (StatusCode, String) {
    let resp = router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).to_string())
}

#[tokio::test]
async fn mode_endpoint_returns_hos() {
    let (app, _tmp) = test_app().await;
    let (status, body) = get(&app, "/api/mode").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"mode\":\"hos\""), "body: {body}");
    assert!(body.contains("\"db_ok\":true"), "body: {body}");
}

#[tokio::test]
async fn branches_endpoint_returns_json() {
    let (app, _tmp) = test_app().await;
    let (status, body) = get(&app, "/api/branches").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"branches\":[]"), "body: {body}");
}

#[tokio::test]
async fn health_endpoint_ok() {
    let (app, _tmp) = test_app().await;
    let (status, body) = get(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"status\":\"ok\""), "body: {body}");
    assert!(body.contains("\"db\":true"), "body: {body}");
}

#[tokio::test]
async fn version_endpoint_reports_schema() {
    let (app, _tmp) = test_app().await;
    let (status, body) = get(&app, "/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"name\":\"webrms-next\""), "body: {body}");
    // schema count must match the embedded migrations (0001_init, 0002_promo_unique)
    let n = webrms_next::db::MIGRATOR.iter().count();
    assert!(body.contains(&format!("\"schema\":{n}")), "body: {body} (expected {n})");
}

#[tokio::test]
async fn unknown_route_404() {
    let (app, _tmp) = test_app().await;
    let (status, _) = get(&app, "/api/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ── P2: stocktake module over seeded local data ─────────────────────────────

async fn seed_stocktake_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'Test HoS', 1), (2, 'Test BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO departments (id, ext_key, name, target_margin) VALUES (60, 60, 'Spirits', 25.0), (70, 70, 'Wine', 25.0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor'), (2, '013', '013', 'Hancocks')")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, department_id, supplier_id, cost, price1, pack_units, is_active) VALUES \
         (1, '5010677014205', 'SKU1', 'Jameson 1L', 60, 1, 40.0, 59.99, 1, 1), \
         (2, '5010677025812', 'SKU2', 'Bacardi 1L', 60, 2, 36.0, 52.99, 1, 1), \
         (3, '9300675090216', 'SKU3', 'Esk Valley 750ml', 70, 2, 12.0, 19.99, 1, 1)"
    ).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES \
         (2, '5010677014205', 12.0, '2026-09-02'), \
         (2, '5010677025812', 4.0, '2026-09-02'), \
         (2, '9300675090216', 30.0, '2026-09-02')"
    ).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO item_barcodes (upc, barcode) VALUES ('5010677014205', '999-OLD-UPCA')")
        .execute(pool).await.unwrap();
}

async fn seed_app() -> (axum::Router, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed_stocktake_data(&pool).await;
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    (webrms_next::build_app(state), tmp)
}

#[tokio::test]
async fn stocktake_departments_returns_seeded() {
    let (app, _tmp) = seed_app().await;
    let (status, body) = get(&app, "/api/stocktake/departments").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Spirits (60)"), "body: {body}");
    assert!(body.contains("Wine (70)"), "body: {body}");
}

#[tokio::test]
async fn stocktake_search_returns_sorted_items_with_stock() {
    let (app, _tmp) = seed_app().await;
    let (status, body) = get(&app, "/api/stocktake/search?branch=2").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Bacardi 1L"), "body: {body}");
    assert!(body.contains("Jameson 1L"), "body: {body}");
    // stock_on_hand for branch 2
    assert!(body.contains("\"stock_on_hand\":12.0"), "body: {body}");
    // dept filter
    let (status, body) = get(&app, "/api/stocktake/search?branch=2&department=70").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Esk Valley 750ml"), "body: {body}");
    assert!(!body.contains("Bacardi 1L"), "dept filter leaked: {body}");
}

#[tokio::test]
async fn stocktake_barcode_lookup_alt_then_primary_fallback() {
    let (app, _tmp) = seed_app().await;
    // alt barcode resolves
    let (status, body) = get(&app, "/api/stocktake/barcode-lookup?barcode=999-OLD-UPCA").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("5010677014205"), "body: {body}");
    // primary UPC fallback
    let (status, body) = get(&app, "/api/stocktake/barcode-lookup?barcode=5010677025812").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("5010677025812"), "primary fallback failed: {body}");
}

#[tokio::test]
async fn stocktake_export_server_writes_count_and_ticket() {
    let (app, _tmp) = seed_app().await;
    let req = serde_json::json!({
        "rows": [
            {"upc": "5010677014205", "description": "Jameson 1L", "stock_on_hand": 12.0, "count": 11.0, "variance": -1.0, "has_ticket": true, "ticket_qty": 2},
            {"upc": "5010677025812", "description": "Bacardi 1L", "stock_on_hand": 4.0, "count": 4.0, "variance": 0.0, "has_ticket": false}
        ],
        "destination": "server"
    });
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/stocktake/export")
            .header("content-type", "application/json")
            .body(Body::from(req.to_string())).unwrap()
    ).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body).to_string();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(body.contains("\"status\":\"ok\""), "body: {body}");
    assert!(body.contains("\"count_rows\":2"), "body: {body}");
    assert!(body.contains("\"ticket_rows\":1"), "body: {body}");
    // files written under the temp data dir
    let files: serde_json::Value = serde_json::from_str(&body).unwrap();
    let count_path = files["count_file"].as_str().unwrap();
    let count_txt = std::fs::read_to_string(count_path).unwrap();
    assert!(count_txt.contains("0,5010677014205,11.0000,"), "count file: {count_txt}");
    let ticket_path = files["ticket_file"].as_str().unwrap();
    let qry = std::fs::read_to_string(ticket_path).unwrap();
    assert!(qry.contains("CriteriaCount=1"), "qry: {qry}");
    assert!(qry.contains("CopiesException=2"), "qry: {qry}");
}

// ── P2-2: ordering module — sheet + post + ETL + incoming-PO (W5) ─────────────

async fn seed_ordering_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO departments (id, ext_key, name) VALUES (60, 60, 'Spirits')")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, department_id, supplier_id, cost, price1, pack_units, min_qty, max_qty, no_order, is_active) VALUES \
         (1, '5010677014205', 'S1', 'Jameson 1L', 60, 1, 40.0, 59.99, 6, 0, 0, 0, 1), \
         (2, '5010677025812', 'S2', 'Bacardi 1L', 60, 1, 36.0, 52.99, 12, 0, 0, 0, 1)"
    ).execute(pool).await.unwrap();
    // 30 days of sales @ 4/day for item 1, none for item 2 (no_history)
    let today = chrono::Local::now().date_naive();
    let mut tx = pool.begin().await.unwrap();
    for d in 0..30 {
        let date = (today - chrono::Duration::days(d)).format("%Y-%m-%d").to_string();
        sqlx::query(
            "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, normal_units, cost_amount, line_margin) \
             VALUES (2, '5010677014205', ?1, 4.0, 239.96, 0, 4, 160.0, 79.96)",
        ).bind(&date).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES (2, '5010677014205', 12.0, '2026-09-02'), (2, '5010677025812', 4.0, '2026-09-02')")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO supplier_modes (supplier_code, mode, lead_days, cycle_days, source) VALUES ('010', 'weekly', 3, 7, 'connector')")
        .execute(pool).await.unwrap();
}

async fn seed_order_app() -> (axum::Router, tempfile::TempDir) {
    seed_app_with(|pool| Box::pin(async move { seed_ordering_data(&pool).await })).await
}

/// Generic app seeder: fresh temp DB + HoS-mode config, then run `seed`.
async fn seed_app_with(
    seed: impl FnOnce(sqlx::SqlitePool) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
) -> (axum::Router, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pool = webrms_next::db::init_pool(tmp.path()).await.expect("pool");
    seed(pool.clone()).await;
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    (webrms_next::build_app(state), tmp)
}

#[tokio::test]
async fn ordering_sheet_forecasts_suggested_qty() {
    let (app, _tmp) = seed_order_app().await;
    let (status, body) = get(&app, "/api/ordering/sheet?supplier=010&branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let lines = v["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "body: {body}");
    // Jameson: 30d @4/day → has history → suggested > 0
    let jameson = lines.iter().find(|l| l["upc"] == "5010677014205").unwrap();
    assert_eq!(jameson["result"]["no_history"], false);
    assert!(jameson["result"]["suggested"].as_f64().unwrap() > 0.0, "suggested should be >0");
    // Bacardi: no history → never auto-suggest
    let bacardi = lines.iter().find(|l| l["upc"] == "5010677025812").unwrap();
    assert_eq!(bacardi["result"]["no_history"], true, "body: {body}");
    assert_eq!(bacardi["result"]["suggested"].as_f64().unwrap(), 0.0);
}

#[tokio::test]
async fn ordering_post_writes_etl_and_incoming_po() {
    let (app, _tmp) = seed_order_app().await;
    let body = serde_json::json!({
        "supplier": "010",
        "branch": 2,
        "by": "tester",
        "lines": [
            {"upc": "5010677014205", "qty": 12.0, "unit_cost": 40.0, "suggested_qty": 18.0}
        ]
    });
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/ordering/orders")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())).unwrap()
    ).await.unwrap();
    let status = resp.status();
    let resp_body = resp.into_body().collect().await.unwrap().to_bytes();
    let resp_body = String::from_utf8_lossy(&resp_body).to_string();
    assert_eq!(status, StatusCode::OK, "body: {resp_body}");
    let v: serde_json::Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(v["status"], "waiting_import");
    assert!(v["po_file"].as_str().unwrap().ends_with(".xlsx"));
    let bol = v["bill_of_lading"].as_str().unwrap();
    assert_eq!(bol.len(), 10, "bol: {bol}");
    // order recorded
    let (status, list) = get(&app, "/api/ordering/orders?branch=2").await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains("\"status\":\"open\""), "orders: {list}");
    // incoming-PO tracked
    let (status, inc) = get(&app, "/api/sync/incoming-po").await;
    assert_eq!(status, StatusCode::OK);
    assert!(inc.contains("PurchaseOrder-010-2-"), "incoming: {inc}");
    // ETL file exists on disk under output/incoming-po/2/
    let files = std::fs::read_dir(_tmp.path().join("output/incoming-po/2")).unwrap();
    let names: Vec<String> = files.map(|f| f.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names.len(), 1, "files: {names:?}");
    assert!(names[0].ends_with(".xlsx"));
}

#[tokio::test]
async fn ordering_confirmation_csv_shape() {
    let (app, _tmp) = seed_order_app().await;
    // post first to get an order id
    let body = serde_json::json!({
        "supplier": "010", "branch": 2,
        "lines": [{"upc": "5010677014205", "qty": 6.0, "unit_cost": 40.0}]
    });
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/ordering/orders")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())).unwrap()
    ).await.unwrap();
    let resp_body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    let order_id = v["order_id"].as_str().unwrap();
    // confirmation CSV
    let (status, csv_resp) = get(&app, &format!("/api/ordering/confirmation-csv?order_id={order_id}")).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&csv_resp).unwrap();
    let content = v["content"].as_str().unwrap();
    assert!(content.starts_with("Supplier,UPC,Description,Pack,OrderQty\n"), "csv: {content}");
    assert!(content.contains("010,5010677014205,Jameson 1L,6,6"), "csv: {content}");
}

// ── P2-3: payables — bills net of paid_ledger, returns, config, mark-paid ─────

async fn seed_payables_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor'), (2, '013', '013', 'Hancocks')")
        .execute(pool).await.unwrap();
    // two unpaid invoices + one fully-paid (excluded)
    sqlx::query(
        "INSERT INTO ap_invoices (branch_id, supplier_id, invoice_number, description, invoice_date, invoice_amount, paid_amount, tax_amount1, logged) VALUES \
         (2, 1, 'INV-100', 'goods-in', '2026-07-15', 1234.50, 0, 154.31, '2026-07-15T10:00:00'), \
         (2, 2, 'INV-101', 'goods-in', '2026-07-16', 500.00, 0, 60.00, '2026-07-16T10:00:00'), \
         (2, 1, 'INV-102', 'goods-in', '2026-07-17', 900.00, 900.00, 108.00, '2026-07-17T10:00:00')"
    ).execute(pool).await.unwrap();
    // one return 'Z' credit
    sqlx::query(
        "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, invoice_no, total_cost, logged) \
         VALUES (2, 99, 1, 'Z', 1, 'CR-5', 200.00, '2026-07-18T09:00:00')"
    ).execute(pool).await.unwrap();
    // terms for 013: EOM+10 configured
    sqlx::query("INSERT INTO supplier_terms (supplier_code, term_type, term_days, configured, source) VALUES ('013', 'EOM', 10, 1, 'app')")
        .execute(pool).await.unwrap();
}

#[tokio::test]
async fn payables_bills_net_of_paid_and_returns() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_payables_data(&pool).await })).await;
    let (status, body) = get(&app, "/api/payables/invoices?from=2026-07-01&to=2026-08-01&branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let arr = v.as_array().unwrap();
    // INV-102 fully paid → excluded; INV-100/101 present
    assert_eq!(arr.len(), 2, "body: {body}");
    let inv100 = arr.iter().find(|i| i["invoice_number"] == "INV-100").unwrap();
    assert_eq!(inv100["invoice_amount"].as_f64().unwrap(), 1234.50);
    // 013 has EOM+10 configured → 2026-07-31 + 10 = 2026-08-10
    let inv101 = arr.iter().find(|i| i["invoice_number"] == "INV-101").unwrap();
    assert_eq!(inv101["due_date"], "2026-08-10");
    assert_eq!(inv101["terms_unset"], false);
    // 010 unconfigured → EOM+20 = 2026-08-20
    assert_eq!(inv100["due_date"], "2026-08-20");
    assert_eq!(inv100["terms_unset"], true);
}

#[tokio::test]
async fn payables_returns_lists_credits() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_payables_data(&pool).await })).await;
    let (status, body) = get(&app, "/api/payables/returns?from=2026-07-01&to=2026-08-01").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["invoice_number"], "CR-5");
    assert_eq!(arr[0]["invoice_amount"].as_f64().unwrap(), 200.00);
}

#[tokio::test]
async fn payables_mark_paid_and_config() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_payables_data(&pool).await })).await;
    // mark INV-100 paid
    let body = serde_json::json!({
        "rows": [{"branch_id": 2, "supplier_code": "010", "invoice_number": "INV-100", "amount": 1234.50}]
    });
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/payables/pay")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // bills now exclude INV-100 → only INV-101
    let (_, body) = get(&app, "/api/payables/invoices?from=2026-07-01&to=2026-08-01&branch=2").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1, "body: {body}");
    assert_eq!(v.as_array().unwrap()[0]["invoice_number"], "INV-101");
    // paid ledger lists it
    let (_, body) = get(&app, "/api/payables/paid").await;
    assert!(body.contains("INV-100"), "paid: {body}");
    // config save (HoS mode) then read-back
    let cfg_body = serde_json::json!({"supplier_code": "010", "term_type": "EOM", "term_days": 30, "order_type": "", "payment_type": ""});
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/payables/config")
            .header("content-type", "application/json")
            .body(Body::from(cfg_body.to_string())).unwrap()
    ).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, body) = get(&app, "/api/payables/config").await;
    assert!(body.contains("\"term_days\":30"), "config: {body}");
}

// ── P2-4: promotions — list / items / effectiveness over local promo_rules ───

async fn seed_promo_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, cost, price1, pack_units, is_active) VALUES \
         (1, '5010677014205', 'S1', 'Jameson 1L', 40.0, 59.99, 6, 1), \
         (2, '5010677025812', 'S2', 'Bacardi 1L', 36.0, 52.99, 12, 1)"
    ).execute(pool).await.unwrap();
    // RBP condition: bare UPC promo $49.99 — window RELATIVE to today so the
    // seeded sales (last 28 days) overlap it: promo = last 8 days, base = 8 days before
    let today = chrono::Local::now().date_naive();
    let promo_start = (today - chrono::Duration::days(7)).format("%Y-%m-%d").to_string();
    let promo_end = today.format("%Y-%m-%d").to_string();
    sqlx::query(
        "INSERT INTO promo_rules (id, kind, source, source_key, description, payload, sequence_match, condition_type, \
                adjustment_type, adjustment_value, effective_start, effective_end, branch_scope, is_active) VALUES \
         (1, 'rbp_condition', 'connector', '2808', 'ABS 2x', '{}', '5010677014205', 'RETAIL', 'ABS', 49.99, \
          ?1, ?2, NULL, 1)"
    ).bind(&promo_start).bind(&promo_end)
    .execute(pool).await.unwrap();
    // sales: promo window 10 units @ 49.99, base window 5 units @ 59.99
    let mut tx = pool.begin().await.unwrap();
    for d in 0..28 {
        let date = (today - chrono::Duration::days(d)).format("%Y-%m-%d").to_string();
        let (units, promo_units, revenue, price) = if d < 8 {
            (4.0, 4.0, 4.0 * 49.99, 49.99) // promo window: 32 units total
        } else if d < 16 {
            (2.0, 0.0, 2.0 * 59.99, 59.99) // base window: 16 units total
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        if units > 0.0 {
            sqlx::query(
                "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, normal_units, cost_amount, line_margin) \
                 VALUES (2, '5010677014205', ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ).bind(&date).bind(units).bind(revenue).bind(promo_units).bind(units - promo_units)
             .bind(units * 40.0).bind(revenue - units * 40.0).execute(&mut *tx).await.unwrap();
        }
        let _ = price;
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn promotions_list_and_effectiveness() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_promo_data(&pool).await })).await;
    // engine + list
    let (status, body) = get(&app, "/api/promotions/list").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["active"], 1);
    assert_eq!(v["promotions"][0]["scope"], "UPC");
    assert_eq!(v["promotions"][0]["price"].as_f64().unwrap(), 49.99);
    // items resolve
    let (status, body) = get(&app, "/api/promotions/items?id=pc-1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["resolvable"], true);
    let item = &v["items"][0];
    assert_eq!(item["upc"], "5010677014205");
    assert!(item["discount_pct"].as_f64().unwrap() < 0.0, "promo below Price1 → negative");
    // effectiveness: promo 32 units vs base 16 → uplift 2.0
    let today = chrono::Local::now().date_naive();
    let from = (today - chrono::Duration::days(40)).format("%Y-%m-%d").to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let (status, body) = get(&app, &format!("/api/promotions/effectiveness?from={from}&to={to}&branch=2")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let s = &v["specials"][0];
    assert_eq!(s["promo_units"].as_f64().unwrap(), 32.0, "body: {body}");
    assert_eq!(s["base_units"].as_f64().unwrap(), 16.0, "body: {body}");
    assert!((s["uplift_units"].as_f64().unwrap() - 2.0).abs() < 1e-9);
}

#[tokio::test]
async fn promotions_list_pages_and_searches() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move {
        seed_promo_data(&pool).await;
        // three more rules: one active (Bacardi UPC), two inactive
        sqlx::query(
            "INSERT INTO promo_rules (id, kind, source, source_key, description, payload, sequence_match, \
                    condition_type, adjustment_type, adjustment_value, effective_start, effective_end, branch_scope, is_active) VALUES \
             (2, 'promo', 'connector', 'k2', 'Corona 12pk Special', '{}', '5010677025812', 'RETAIL', 'ABS', 39.99, NULL, NULL, NULL, 1), \
             (3, 'promo', 'connector', 'k3', 'Old Xmas Mixer Deal', '{}', '5010677014205', 'RETAIL', 'ABS', 25.00, NULL, NULL, NULL, 0), \
             (4, 'promo', 'connector', 'k4', 'Discontinued Gin Deal', '{}', '5010677014205', 'RETAIL', 'ABS', 30.00, NULL, NULL, NULL, 0)",
        ).execute(&pool).await.unwrap();
    })).await;

    // page 1: the counts must describe the whole set, not the 2 rows returned
    let (status, body) = get(&app, "/api/promotions/list?limit=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 4, "body: {body}");
    assert_eq!(v["active"], 2, "active must count the filtered set, not the page");
    assert_eq!(v["inactive"], 2);
    assert_eq!(v["returned"], 2);
    assert_eq!(v["has_more"], true);
    assert_eq!(v["promotions"].as_array().unwrap().len(), 2);

    // last page
    let (_, body) = get(&app, "/api/promotions/list?limit=2&offset=2").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["returned"], 2, "body: {body}");
    assert_eq!(v["has_more"], false);

    // search by description, case-insensitive
    let (_, body) = get(&app, "/api/promotions/list?q=corona").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 1, "body: {body}");
    assert_eq!(v["active"], 1);
    assert_eq!(v["promotions"][0]["description"], "Corona 12pk Special");

    // search by UPC text narrows to the rules carrying that product
    let (_, body) = get(&app, "/api/promotions/list?q=5010677014205").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 3, "ABS 2x + the two inactive Jameson deals: {body}");

    // a search with no hits reports zero rather than falling back to everything
    let (_, body) = get(&app, "/api/promotions/list?q=zzzznope").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 0, "body: {body}");
    assert_eq!(v["returned"], 0);
    assert_eq!(v["has_more"], false);
}

#[tokio::test]
async fn promotion_item_cost_comes_from_our_receipt_layers() {
    // Guard for two defects fixed together on 2027-01-01:
    //  1. At group level (no branch) the cost silently fell back to the POS
    //     master cost, so the method never engaged on a HoS view.
    //  2. Supplier returns (receipts.trans_type 'Z') were ignored, leaving
    //     returned units in the layer pool.
    // Fixture: older delivery 10 @ 20.00 (1 Nov), newer 10 @ 30.00 (1 Dec),
    // then 4 returned. Ordering is by the receipt timestamp, so the ids here are
    // deliberately NOT in id order — that is what the first version of this test
    // got wrong (it assumed id order tracked time).
    //   netted layers = [(6, 30), (10, 20)]; 10 on hand = 6@30 + 4@20 = 26.00
    // Ignoring the return would read 30.00; ignoring the layers would read the
    // master cost 40.00.
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move {
        seed_promo_data(&pool).await;
        sqlx::query(
            "INSERT INTO stock_current (branch_id, upc, qty, as_of, source) \
             VALUES (2, '5010677014205', 10.0, '2027-01-01', 'seed')",
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) VALUES \
             (901, 2, 901, 1, 'G', 200.00, '2026-11-01 10:00:00'), \
             (900, 2, 900, 1, 'G', 500.00, '2026-12-01 10:00:00'), \
             (902, 2, 902, 1, 'Z', 120.00, '2026-12-15 10:00:00')",
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) VALUES \
             (900, '5010677014205', 10.0, 30.0, 300.0), \
             (901, '5010677014205', 10.0, 20.0, 200.0), \
             (902, '5010677014205',  4.0, 30.0, 120.0)",
        ).execute(&pool).await.unwrap();
    })).await;

    // group level (no branch): must use our layers, not the master cost
    let (status, body) = get(&app, "/api/promotions/items?id=pc-1").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let item = &v["items"][0];
    assert_eq!(item["upc"], "5010677014205");
    assert_eq!(item["cost_source"], "fifo", "group level must use receipt layers: {body}");
    let cost = item["avg_cost"].as_f64().unwrap();
    assert!((cost - 26.0).abs() < 1e-6, "6@30 + 4@20 = 26.00, got {cost}: {body}");

    // and the same figure when scoped to the branch that holds the stock
    let (status, body) = get(&app, "/api/promotions/items?id=pc-1&branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let cost = v["items"][0]["avg_cost"].as_f64().unwrap();
    assert!((cost - 26.0).abs() < 1e-6, "branch scope must match, got {cost}: {body}");
}

#[tokio::test]
async fn item_cost_is_materialised_per_branch_and_group() {
    // Phase 1 of the cost-engine plan: cost is derived once per poll into
    // `item_cost` instead of per item per request, and it must agree with what
    // `receipt_cost` computes on demand. Same fixture as the test above:
    // older 10 @ 20 (1 Nov), newer 10 @ 30 (1 Dec), 4 returned -> 26.00.
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move {
        seed_promo_data(&pool).await;
        sqlx::query(
            "INSERT INTO stock_current (branch_id, upc, qty, as_of, source) \
             VALUES (2, '5010677014205', 10.0, '2027-01-01', 'seed')",
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) VALUES \
             (901, 2, 901, 1, 'G', 200.00, '2026-11-01 10:00:00'), \
             (900, 2, 900, 1, 'G', 500.00, '2026-12-01 10:00:00'), \
             (902, 2, 902, 1, 'Z', 120.00, '2026-12-15 10:00:00')",
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) VALUES \
             (901, '5010677014205', 10.0, 20.0, 200.0), \
             (900, '5010677014205', 10.0, 30.0, 300.0), \
             (902, '5010677014205',  4.0, 30.0, 120.0)",
        ).execute(&pool).await.unwrap();

        let written = webrms_next::cost::recompute_item_cost(&pool).await.unwrap();
        assert_eq!(written, 2, "one branch row + one group row");

        let (cost, source, covered, fallback): (f64, String, f64, f64) = sqlx::query_as(
            "SELECT unit_cost, source, qty_covered, qty_fallback FROM item_cost \
             WHERE upc = '5010677014205' AND branch_id = 2").fetch_one(&pool).await.unwrap();
        assert!((cost - 26.0).abs() < 1e-6, "branch row: got {cost}, want 26.00");
        assert_eq!(source, "fifo", "fully covered by receipts");
        assert!((covered - 10.0).abs() < 1e-6, "all 10 units from layers, got {covered}");
        assert!(fallback.abs() < 1e-6, "nothing on the master fallback, got {fallback}");

        let (group, gsource): (f64, String) = sqlx::query_as(
            "SELECT unit_cost, source FROM item_cost \
             WHERE upc = '5010677014205' AND branch_id = 0").fetch_one(&pool).await.unwrap();
        assert!((group - 26.0).abs() < 1e-6, "group row: got {group}, want 26.00");
        assert_eq!(gsource, "fifo");
    })).await;

    // The coverage endpoint reads that table and must report the basis split.
    let (status, body) = get(&app, "/api/cost/coverage").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["total_value"].as_f64().unwrap() > 0.0, "coverage must total the on-hand value: {body}");
    let sources = v["by_source"].as_array().unwrap();
    assert!(
        sources.iter().any(|s| s["source"] == "fifo"),
        "coverage must report the receipted share: {body}"
    );
    assert_eq!(v["branch"], 0, "a non-branch-locked install reads the group row");
}

/// Shared fixture for the Phase 2 cost-surface tests.
///
/// One item with two costs that cannot be confused:
///   master 40.00   — what the POS says, and what every surface used before
///   receipts 25.00 — older 10 @ 20.00, newer 10 @ 30.00, then 4 returned, so
///                    the 12 on hand cost 6 @ 30.00 + 6 @ 20.00 = 300.00
/// `seed_ordering_data` puts 12 on hand at branch 2 and 30 days of sales booked
/// at the TILL's cost (40.00/unit), which must keep being used for cost of sales
/// (decision D5). Note the 12, not 10 — the arithmetic below depends on it.
async fn seed_cost_surface_data(pool: &sqlx::SqlitePool) {
    seed_ordering_data(pool).await;
    sqlx::query(
        "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) VALUES \
         (901, 2, 901, 1, 'G', 200.00, '2026-11-01 10:00:00'), \
         (900, 2, 900, 1, 'G', 500.00, '2026-12-01 10:00:00'), \
         (902, 2, 902, 1, 'Z', 120.00, '2026-12-15 10:00:00')",
    ).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) VALUES \
         (901, '5010677014205', 10.0, 20.0, 200.0), \
         (900, '5010677014205', 10.0, 30.0, 300.0), \
         (902, '5010677014205',  4.0, 30.0, 120.0)",
    ).execute(pool).await.unwrap();
    webrms_next::cost::recompute_item_cost(pool).await.unwrap();
}

#[tokio::test]
async fn stock_valuation_uses_our_receipt_cost() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_cost_surface_data(&pool).await })).await;
    let (status, body) = get(&app, "/api/reports/stock?branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let depts = v.as_array().unwrap();
    let prod = depts
        .iter()
        .flat_map(|d| d["products"].as_array().unwrap().iter())
        .find(|p| p["upc"] == "5010677014205")
        .expect("item should appear in the stock valuation");
    let cv = prod["cost_value"].as_f64().unwrap();
    assert!(
        (cv - 300.0).abs() < 0.01,
        "12 on hand costed 6 @ 30.00 + 6 @ 20.00 = 300.00, got {cv} (the master basis would give 480.00)"
    );
    // The dept total mixes one receipted item and one with no layers (Bacardi,
    // master 36.00, 4 on hand): 300.00 + 144.00.
    let dept = depts.iter().find(|d| d["dept_name"] == "Spirits").expect("Spirits dept");
    let total = dept["cost_value"].as_f64().unwrap();
    assert!((total - 444.0).abs() < 0.01, "dept cost_value: got {total}");
}

#[tokio::test]
async fn overview_stock_value_uses_our_receipt_cost() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_cost_surface_data(&pool).await })).await;
    let (status, body) = get(&app, "/api/reports/overview?branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let cv = v["stock"]["cost_value"].as_f64().unwrap();
    assert!(
        (cv - 444.0).abs() < 0.01,
        "300.00 (receipted) + 144.00 (Bacardi at master 36.00) = 444.00, got {cv} \
         (the master basis would give 624.00)"
    );
}

#[tokio::test]
async fn order_sheet_unit_cost_uses_our_receipt_cost() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_cost_surface_data(&pool).await })).await;
    let (status, body) = get(&app, "/api/ordering/sheet?supplier=010").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let line = v["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["upc"] == "5010677014205")
        .expect("line for the seeded item");
    let uc = line["unit_cost"].as_f64().unwrap();
    assert!(
        (uc - 25.0).abs() < 0.01,
        "the order sheet must use our 25.00, got {uc} (the master is 40.00)"
    );
}

#[tokio::test]
async fn sales_reports_keep_the_till_recorded_cost() {
    // Decision D5, and the boundary of Phase 2: cost of *sales* stays as the till
    // recorded it. Our 26.00 must NOT leak in here — re-costing history would move
    // reported GP every time a delivery lands.
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_cost_surface_data(&pool).await })).await;
    let today = chrono::Local::now().date_naive();
    let from = (today - chrono::Duration::days(40)).format("%Y-%m-%d").to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let (status, body) = get(&app, &format!("/api/reports/depts?from={from}&to={to}&branch=2")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let total: f64 = v
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["cost"].as_f64().unwrap_or(0.0))
        .sum();
    assert!(
        (total - 4800.0).abs() < 0.01,
        "30 days x 4 units at the till's 40.00 = 4800.00, got {total} \
         (our receipt cost would give 3000.00)"
    );
}

#[tokio::test]
async fn overview_stock_value_counts_every_branch() {
    // Regression for a pre-existing defect found while switching this surface to
    // our cost: the group stock value grouped by (upc, qty), so two branches
    // holding the SAME quantity of a UPC collapsed into one row and the second
    // branch's value disappeared. On the real data that hid $417,560 (12%) of
    // stock value, and made this dashboard disagree with the Stock report.
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move {
        seed_cost_surface_data(&pool).await;
        // same UPC, same quantity, different branch — the exact collision case
        sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (3, 'Pyes Pa', 0)")
            .execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO stock_current (branch_id, upc, qty, as_of) \
             VALUES (3, '5010677014205', 12.0, '2026-09-02')",
        ).execute(&pool).await.unwrap();
    })).await;

    let (status, body) = get(&app, "/api/reports/overview").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let cv = v["stock"]["cost_value"].as_f64().unwrap();
    assert!(
        (cv - 744.0).abs() < 0.01,
        "two branches at 12 @ 25.00 plus Bacardi 144.00 = 744.00, got {cv} \
         (the collapsed grouping gave 444.00, dropping a whole branch)"
    );
    assert_eq!(v["stock"]["items"], 2, "two distinct items, not (item, qty) pairs");
}

// ── P2-5: reports — daily/depts/overview/movers/dept-weekly over sales_daily ──

async fn seed_report_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO departments (id, ext_key, name, target_margin) VALUES (60, 60, 'Spirits', 25), (70, 70, 'Wine', 30)")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, department_id, cost, price1, is_active) VALUES \
         (1, '5010677014205', 'S1', 'Jameson 1L', 60, 40.0, 59.99, 1), \
         (2, '5010677025812', 'S2', 'Bacardi 1L', 60, 36.0, 52.99, 1), \
         (3, '9311043093661', 'W1', 'Banrock Moscato', 70, 8.0, 15.99, 1)"
    ).execute(pool).await.unwrap();
    // 10 days: Jameson 10/day, Bacardi 5/day, Banrock 3/day
    let today = chrono::Local::now().date_naive();
    let mut tx = pool.begin().await.unwrap();
    for d in 0..10 {
        let date = (today - chrono::Duration::days(d)).format("%Y-%m-%d").to_string();
        for (upc, units, cost) in [("5010677014205", 10.0, 40.0), ("5010677025812", 5.0, 36.0), ("9311043093661", 3.0, 8.0)] {
            let price = if upc == "5010677014205" { 59.99 } else if upc == "5010677025812" { 52.99 } else { 15.99 };
            let revenue = units * price;
            sqlx::query(
                "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, normal_units, cost_amount, line_margin) \
                 VALUES (2, ?1, ?2, ?3, ?4, 0, ?3, ?5, ?6)",
            ).bind(upc).bind(&date).bind(units).bind(revenue).bind(units * cost).bind(revenue - units * cost)
             .execute(&mut *tx).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
    sqlx::query("INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES (2, '5010677014205', 50.0, '2026-09-02'), (2, '5010677025812', 20.0, '2026-09-02'), (2, '9311043093661', 0.0, '2026-09-02')")
        .execute(pool).await.unwrap();
}

#[tokio::test]
async fn depts_tolerates_sale_line_without_department() {
    // Live condition reproduced 2027-01-01: an item that exists but has NO department
    // assignment (items.department_id IS NULL) makes the departments LEFT JOIN miss, so
    // COALESCE(d.target_margin, 0) yields the *integer* literal 0 while the Rust tuple
    // binds f64. sqlx decodes strictly, so on real data (Rita's Margarita 4pk, UPC
    // 9421908704073, department_id NULL) the whole Dept & Product report returned 500.
    // The fixture can never hit this: every seeded item has a department, so the
    // COALESCE always returns the REAL column.
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move {
        seed_report_data(&pool).await;
        let today = chrono::Local::now().date_naive().format("%Y-%m-%d").to_string();
        sqlx::query(
            "INSERT INTO items (id, upc, sku, description, department_id, cost, price1, is_active) \
             VALUES (4, '9421908704073', 'S3', 'Ritas Margarita 4pk', NULL, 10.0, 15.99, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, promo_units, \
                    normal_units, cost_amount, line_margin) \
             VALUES (2, '9421908704073', ?1, 3.0, 47.97, 0, 3.0, 30.0, 17.97)",
        )
        .bind(&today)
        .execute(&pool)
        .await
        .unwrap();
    }))
    .await;

    let today = chrono::Local::now().date_naive();
    let from = (today - chrono::Duration::days(15)).format("%Y-%m-%d").to_string();
    let to = (today + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();

    let (status, body) = get(&app, &format!("/api/reports/depts?from={from}&to={to}&branch=2")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let unknown = v
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["dept_id"].as_i64() == Some(0))
        .expect("the department-less line must surface under dept 0");
    assert!(
        unknown["products"].as_array().unwrap().iter().any(|p| p["upc"] == "9421908704073"),
        "body: {body}"
    );
}

#[tokio::test]
async fn reports_overview_and_depts() {
    let (app, _tmp) = seed_app_with(|pool| Box::pin(async move { seed_report_data(&pool).await })).await;
    let today = chrono::Local::now().date_naive();
    let from = (today - chrono::Duration::days(15)).format("%Y-%m-%d").to_string();
    let to = (today + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();

    // overview
    let (status, body) = get(&app, "/api/reports/overview?branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["sales"]["today"].as_f64().unwrap() > 0.0, "body: {body}");
    assert!(v["stock"]["items"].as_i64().unwrap() >= 3, "body: {body}");
    // stockout: Banrock qty 0
    assert!(v["stock"]["stockout"].as_i64().unwrap() >= 1, "body: {body}");

    // GP% basis. Revenue is stored GST-inclusive, cost is not, so GP has to be
    // computed on the ex-GST figure — the same basis branch_ranking uses. The
    // overview window is [today-6, today+1), i.e. 7 of the 10 seeded days:
    // revenue 912.82/day, cost 604.00/day. Ex-GST that is 23.91%; on the
    // inclusive basis the identical data reads 33.83%, which is the ~10-point
    // defect this assertion locks out (it was live until 2027-01-01).
    let rev = 7.0 * (10.0 * 59.99 + 5.0 * 52.99 + 3.0 * 15.99);
    let cost = 7.0 * (10.0 * 40.0 + 5.0 * 36.0 + 3.0 * 8.0);
    let expected_gp = (rev / 1.15 - cost) / (rev / 1.15) * 100.0;
    let inclusive_gp = (rev - cost) / rev * 100.0;
    let gp = v["gp_incl_scanback"].as_f64().unwrap();
    assert!(
        (gp - expected_gp).abs() < 0.02,
        "GP% must be on the GST-exclusive basis: got {gp}, expected {expected_gp}"
    );
    assert!(
        (gp - inclusive_gp).abs() > 5.0,
        "the GST-inclusive basis must not creep back: {gp} vs {inclusive_gp}"
    );

    // depts: 2 depts, Spirits has 2 products
    let (status, body) = get(&app, &format!("/api/reports/depts?from={from}&to={to}&branch=2")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2, "body: {body}");
    let spirits = v.as_array().unwrap().iter().find(|d| d["dept_name"] == "Spirits").unwrap();
    assert_eq!(spirits["products"].as_array().unwrap().len(), 2, "body: {body}");

    // movers: Jameson top by net
    let (status, body) = get(&app, &format!("/api/reports/overview/movers?from={from}&to={to}&branch=2&limit=5")).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v.as_array().unwrap()[0]["upc"], "5010677014205", "body: {body}");

    // dept-weekly: includes Total row
    let (status, body) = get(&app, "/api/reports/overview/dept-weekly?branch=2").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v.as_array().unwrap().iter().any(|d| d["dept_name"] == "Total"), "body: {body}");
    assert!(v.as_array().unwrap()[0]["this_week_gross"].as_f64().unwrap() > 0.0, "body: {body}");
}

// ── P2-6: incoming-PO lifecycle — waiting_import → pending_receipt → receipted ─

async fn seed_incoming_po_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(pool).await.unwrap();
    // a PO we generated, still waiting for import
    sqlx::query(
        "INSERT INTO incoming_pos (id, origin_install, branch_id, supplier_id, filename, bill_of_lading, poid, status, imported, placed_at) \
         VALUES ('po-1', 'local', 2, 1, 'PurchaseOrder-010-2-20260902-120000-ABC123.xlsx', 'ABC123', 123456, 'waiting_import', 0, '2026-09-02 12:00:00')"
    ).execute(pool).await.unwrap();
    // a PO NOT ours (no poid match) — must stay waiting_import
    sqlx::query(
        "INSERT INTO incoming_pos (id, origin_install, branch_id, supplier_id, filename, bill_of_lading, poid, status, imported, placed_at) \
         VALUES ('po-2', 'local', 2, 1, 'PurchaseOrder-010-2-20260902-130000-DEF456.xlsx', 'DEF456', 999999, 'waiting_import', 0, '2026-09-02 13:00:00')"
    ).execute(pool).await.unwrap();
}

#[tokio::test]
async fn incoming_po_auto_flip_lifecycle() {
    let (_app, tmp) = seed_app_with(|pool| Box::pin(async move { seed_incoming_po_data(&pool).await })).await;
    // seed_app_with calls init_pool(tmp.path()) → the DB is <tmp>/data.db
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();

    // stage 1: Infinity imports the PO → a 'P' receipt with our BillOfLading appears
    sqlx::query(
        "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, invoice_no, total_cost, logged, bill_of_lading) \
         VALUES (2, 5000, 1, 'P', 1, 'P-5000', 1000.0, '2026-09-02 14:00:00', 'ABC123')"
    ).execute(&pool).await.unwrap();
    let flipped = webrms_next::modules::incoming_po::auto_flip(&pool, "local").await.unwrap();
    assert_eq!(flipped, 1, "only our PO flips");
    let status: String = sqlx::query_scalar("SELECT status FROM incoming_pos WHERE id = 'po-1'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(status, "pending_receipt");
    let status2: String = sqlx::query_scalar("SELECT status FROM incoming_pos WHERE id = 'po-2'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(status2, "waiting_import", "foreign PO untouched");

    // stage 2: goods-in arrives, linked to the P via OriginatingTransNo
    sqlx::query(
        "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, invoice_no, total_cost, logged, bill_of_lading, originating_trans_no) \
         VALUES (2, 6000, 1, 'G', 1, 'G-6000', 1000.0, '2026-09-02 16:00:00', 'ABC123', 5000)"
    ).execute(&pool).await.unwrap();
    let flipped = webrms_next::modules::incoming_po::auto_flip(&pool, "local").await.unwrap();
    assert_eq!(flipped, 1);
    let status: String = sqlx::query_scalar("SELECT status FROM incoming_pos WHERE id = 'po-1'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(status, "receipted");

    // list shows both with supplier codes (ordered placed_at DESC → po-2 first)
    let list = webrms_next::modules::incoming_po::list(&pool).await.unwrap();
    assert_eq!(list.len(), 2);
    let ours = list.iter().find(|p| p["poid"] == 123456).unwrap();
    assert_eq!(ours["status"], "receipted");
    assert_eq!(ours["supplier_code"], "010");
    let foreign = list.iter().find(|p| p["poid"] == 999999).unwrap();
    assert_eq!(foreign["status"], "waiting_import");
}

// ── P2-8: full round-trip (W5) — order → ETL PO → waiting_import → 'P' import
//         → pending_receipt → 'G' goods-in → receipted, all on the local DB ──

async fn seed_roundtrip_data(pool: &sqlx::SqlitePool) {
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, department_id, supplier_id, cost, price1, pack_units, is_active) VALUES \
         (1, '5010677014205', 'S1', 'Jameson 1L', NULL, 1, 40.0, 59.99, 6, 1)"
    ).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES (2, '5010677014205', 12.0, '2026-09-02')")
        .execute(pool).await.unwrap();
}

#[tokio::test]
async fn w5_full_round_trip() {
    let (app, tmp) = seed_app_with(|pool| Box::pin(async move { seed_roundtrip_data(&pool).await })).await;
    // 1. post order via the API (creates order + ETL xlsx + incoming_pos row)
    let body = serde_json::json!({
        "supplier": "010", "branch": 2,
        "by": "e2e",
        "lines": [{"upc": "5010677014205", "qty": 12.0, "unit_cost": 40.0, "suggested_qty": 18.0}]
    });
    let resp = app.clone().oneshot(
        Request::builder().method("POST").uri("/api/ordering/orders")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())).unwrap()
    ).await.unwrap();
    let rb = resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&rb).unwrap();
    assert_eq!(v["status"], "waiting_import");
    let bol = v["bill_of_lading"].as_str().unwrap().to_string();
    let order_id = v["order_id"].as_str().unwrap().to_string();

    // order exists with status open
    let (_, obody) = get(&app, "/api/ordering/orders?branch=2").await;
    assert!(obody.contains("\"status\":\"open\""), "orders: {obody}");

    // 2. ETL file exists in output/incoming-po/2/
    let files: Vec<String> = std::fs::read_dir(tmp.path().join("output/incoming-po/2"))
        .unwrap().map(|f| f.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(files.len(), 1, "files: {files:?}");
    assert!(files[0].ends_with(".xlsx"));

    // 3. Infinity imports the PO → 'P' receipt with our BillOfLading appears
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query(
        "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, invoice_no, total_cost, logged, bill_of_lading) \
         VALUES (2, 7000, 1, 'P', 1, 'P-7000', 480.0, '2026-09-02 15:00:00', ?1)"
    ).bind(&bol).execute(&pool).await.unwrap();
    let flipped = webrms_next::modules::incoming_po::auto_flip(&pool, "local").await.unwrap();
    assert_eq!(flipped, 1);

    // 4. goods-in → 'G' linked via OriginatingTransNo → receipted
    sqlx::query(
        "INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, invoice_no, total_cost, logged, bill_of_lading, originating_trans_no) \
         VALUES (2, 7001, 1, 'G', 1, 'G-7001', 480.0, '2026-09-02 17:00:00', ?1, 7000)"
    ).bind(&bol).execute(&pool).await.unwrap();
    let flipped = webrms_next::modules::incoming_po::auto_flip(&pool, "local").await.unwrap();
    assert_eq!(flipped, 1);
    let status: String = sqlx::query_scalar("SELECT status FROM incoming_pos WHERE bill_of_lading = ?1")
        .bind(&bol).fetch_one(&pool).await.unwrap();
    assert_eq!(status, "receipted");

    // 5. the linked order line qty now counts as on-order history but the
    //    order itself stays open (cleared only via explicit clearing) — the
    //    G-10 lifecycle: active_on_order includes the open order
    let on_order = webrms_next::modules::ordering::orders::active_on_order(&pool, 2, "5010677014205").await.unwrap();
    assert_eq!(on_order, 12.0, "open order line still on order");

    // confirmation CSV works for the order
    let (status, csv_body) = get(&app, &format!("/api/ordering/confirmation-csv?order_id={order_id}")).await;
    assert_eq!(status, StatusCode::OK);
    let cv: serde_json::Value = serde_json::from_str(&csv_body).unwrap();
    assert!(cv["content"].as_str().unwrap().contains("010,5010677014205,Jameson 1L,6,12"), "csv: {}", cv);
}

// ── P3: replication — outbox push up (order/PO) + pull down (config) ─────────

/// Spin up a real HTTP server on an ephemeral port, return (base_url, app).
async fn serve_app(state: webrms_next::state::SharedState) -> (String, axum::Router) {
    let app = webrms_next::build_app(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app2 = app.clone();
    tokio::spawn(async move {
        axum::serve(listener, app2).await.unwrap();
    });
    (format!("http://{addr}"), app)
}

#[tokio::test]
async fn replication_order_up_config_down() {
    // ── HoS (source) ──
    let hos_tmp = tempfile::tempdir().unwrap();
    let hos_pool = webrms_next::db::init_pool(hos_tmp.path()).await.unwrap();
    let mut hos_cfg = AppConfig::default();
    hos_cfg.role.mode = "hos".into();
    hos_cfg.sync.install_name = "hos-1".into();
    hos_cfg.sync.enabled = true;
    let hos_state = AppState::new(hos_pool.clone(), hos_cfg, hos_tmp.path().to_path_buf());
    let (hos_url, _hos_app) = serve_app(hos_state).await;
    // seed both with the same reference rows (branches/suppliers)
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(&hos_pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(&hos_pool).await.unwrap();

    // ── BoS (client) ──
    let bos_tmp = tempfile::tempdir().unwrap();
    let bos_pool = webrms_next::db::init_pool(bos_tmp.path()).await.unwrap();
    let mut bos_cfg = AppConfig::default();
    bos_cfg.role.mode = "bos".into();
    bos_cfg.sync.install_name = "bos-2".into();
    bos_cfg.sync.enabled = true;
    bos_cfg.sync.source = hos_url.clone();
    let bos_state = AppState::new(bos_pool.clone(), bos_cfg.clone(), bos_tmp.path().to_path_buf());
    let bos_sync = bos_cfg.sync.clone();
    let (_bos_url, _bos_app) = serve_app(bos_state).await;
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(&bos_pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(&bos_pool).await.unwrap();

    // ── 1. BoS creates an order (branch 2) → outbox row on the BoS ──
    let order_id = webrms_next::modules::ordering::orders::create_order(
        &bos_pool, "bos-2", 2, Some(1), Some("tester"),
        &[("5010677014205".into(), 12.0, 40.0, 18.0)],
    ).await.unwrap();
    let bo_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE origin_install = 'bos-2'")
        .fetch_one(&bos_pool).await.unwrap();
    assert_eq!(bo_count, 1, "order emitted one outbox row");

    // ── 2. BoS pushes up → HoS applies it ──
    let pushed = webrms_next::replication::push_once(&bos_pool, &bos_sync).await.unwrap();
    assert_eq!(pushed, 1, "one row pushed up");
    let hos_orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders").fetch_one(&hos_pool).await.unwrap();
    assert_eq!(hos_orders, 1, "HoS has the BoS order");
    let status: String = sqlx::query_scalar("SELECT status FROM orders WHERE id = ?1")
        .bind(&order_id).fetch_one(&hos_pool).await.unwrap();
    assert_eq!(status, "open");
    // pushed row marked applied on the BoS (no retry loop)
    let unapplied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE origin_install = 'bos-2' AND applied = 0")
        .fetch_one(&bos_pool).await.unwrap();
    assert_eq!(unapplied, 0);

    // ── 3. HoS sets supplier terms (config) → BoS pulls down ──
    sqlx::query(
        "INSERT INTO supplier_terms (supplier_code, term_type, term_days, configured, source, updated_at) \
         VALUES ('010', 'EOM', 30, 1, 'app', '2026-09-02')",
    ).execute(&hos_pool).await.unwrap();
    let payload = serde_json::json!({
        "supplier_code": "010", "term_type": "EOM", "term_days": 30,
        "order_type": "", "payment_type": "", "configured": 1, "source": "app",
        "updated_at": "2026-09-02",
    });
    let mut tx = hos_pool.begin().await.unwrap();
    webrms_next::replication::emit(&mut tx, "hos-1", "supplier_terms", "010", "insert", &payload).await.unwrap();
    tx.commit().await.unwrap();

    let pulled = webrms_next::replication::pull_once(&bos_pool, &hos_sync(&hos_url), Some(2)).await.unwrap();
    assert_eq!(pulled, 1, "BoS pulled the config row");
    let terms: Option<i64> = sqlx::query_scalar("SELECT term_days FROM supplier_terms WHERE supplier_code = '010'")
        .fetch_one(&bos_pool).await.unwrap();
    assert_eq!(terms, Some(30), "terms propagated down");

    // ── 4. echo prevention: BoS must NOT pull back its own order ──
    let pulled2 = webrms_next::replication::pull_once(&bos_pool, &hos_sync(&hos_url), Some(2)).await.unwrap();
    assert_eq!(pulled2, 0, "no echo of own rows; watermark advanced");
}

fn hos_sync(url: &str) -> webrms_next::config::SyncConfig {
    webrms_next::config::SyncConfig {
        enabled: true,
        source: url.to_string(),
        poll_interval_minutes: 1,
        install_name: "bos-2".into(),
        snapshot_key: String::new(),
        fallback_enabled: true,
        fallback_cooldown_minutes: 0,
        full_catchup_minutes: 15,
    }
}

// ── P3: snapshot fallback (O-5) — signed gzip restore round-trip ────────────

#[tokio::test]
async fn snapshot_signed_restore_round_trip() {
    // HoS with a signing key
    let hos_tmp = tempfile::tempdir().unwrap();
    let hos_pool = webrms_next::db::init_pool(hos_tmp.path()).await.unwrap();
    let mut hos_cfg = AppConfig::default();
    hos_cfg.role.mode = "hos".into();
    hos_cfg.sync.snapshot_key = "test-key-123".into();
    let hos_state = AppState::new(hos_pool.clone(), hos_cfg, hos_tmp.path().to_path_buf());
    let (hos_url, _app) = serve_app(hos_state).await;
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1)")
        .execute(&hos_pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(&hos_pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, cost, price1, is_active) VALUES (1, '5010677014205', 'S1', 'Jameson', 40.0, 59.99, 1)")
        .execute(&hos_pool).await.unwrap();

    // client restores the signed snapshot into a fresh data dir
    let client_dir = tempfile::tempdir().unwrap();
    let db_path = client_dir.path().join("data.db");
    let restored = webrms_next::snapshot::restore_snapshot(&hos_url, "test-key-123", &db_path).await.unwrap();
    assert!(restored > 0, "downloaded gz bytes");

    // wrong key must refuse
    let wrong = webrms_next::snapshot::restore_snapshot(&hos_url, "wrong-key", &db_path).await;
    assert!(wrong.is_err(), "HMAC mismatch must refuse restore");

    // open the restored DB and verify content
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new().connect_with(opts).await.unwrap();
    let items: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items").fetch_one(&pool).await.unwrap();
    assert_eq!(items, 1);
    let suppliers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM suppliers").fetch_one(&pool).await.unwrap();
    assert_eq!(suppliers, 1);
}

// ── P3-finish: automatic snapshot fallback (5b) — dead connector → engage ─────

#[tokio::test]
async fn fallback_engages_on_dead_connector_and_preserves_local_rows() {
    use std::time::Duration;
    use webrms_next::connector::hos::HosConnector;
    use webrms_next::poller::Poller;
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_test_writer()
        .try_init();

    // HoS serving a signed snapshot
    let hos_tmp = tempfile::tempdir().unwrap();
    let hos_pool = webrms_next::db::init_pool(hos_tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'Branch 17', 0)")
        .execute(&hos_pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(&hos_pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, cost, price1, is_active) \
                 VALUES (1, '5010677014205', 'S1', 'Jameson 1L', 40.0, 59.99, 1)")
        .execute(&hos_pool).await.unwrap();
    let mut hos_cfg = AppConfig::default();
    hos_cfg.role.mode = "hos".into();
    hos_cfg.sync.snapshot_key = "test-key-123".into();
    let hos_state = AppState::new(hos_pool, hos_cfg, hos_tmp.path().to_path_buf());
    let (hos_url, _app) = serve_app(hos_state).await;

    // BoS client: its own local rows + a connector pointed at a dead host
    let client_dir = tempfile::tempdir().unwrap();
    let client_pool = webrms_next::db::init_pool(client_dir.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'Branch 17', 0)")
        .execute(&client_pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman Liquor')")
        .execute(&client_pool).await.unwrap();
    // local app-authored rows + watermarks that MUST survive the restore
    sqlx::query("INSERT INTO orders (id, origin_install, branch_id, supplier_id, placed_at, status, total_qty, total_cost) \
                 VALUES ('ord-1', 'bos-2', 2, 1, '2026-09-05 10:00:00', 'open', 6, 240.0)")
        .execute(&client_pool).await.unwrap();
    sqlx::query("INSERT INTO order_lines (id, order_id, upc, qty, unit_cost, line_total) \
                 VALUES ('ol-1', 'ord-1', '5010677014205', 6, 40.0, 240.0)")
        .execute(&client_pool).await.unwrap();
    sqlx::query("INSERT INTO outbox (id, origin_install, table_name, row_id, op, payload, applied) \
                 VALUES ('ob-1', 'bos-2', 'orders', 'ord-1', 'insert', '{}', 0)")
        .execute(&client_pool).await.unwrap();
    sqlx::query("INSERT INTO high_watermarks (source, table_name, last_key) VALUES ('new-hos', 'items', 'KEEP-ME')")
        .execute(&client_pool).await.unwrap();

    let mut cfg = AppConfig::default();
    cfg.role.mode = "bos".into();
    cfg.sync.enabled = true;
    cfg.sync.source = hos_url.clone();
    cfg.sync.install_name = "bos-2".into();
    cfg.sync.snapshot_key = "test-key-123".into();
    cfg.sync.fallback_cooldown_minutes = 0;
    let state = AppState::new(client_pool, cfg, client_dir.path().to_path_buf());

    let conn = HosConnector::new(
        "server=tcp:127.0.0.1,1;database=AKPOS;uid=x;pwd=y;encrypt=false;".into(),
    );
    let handle = Poller::new(
        state.clone(),
        Box::new(conn),
        Duration::from_secs(3600),
        Duration::from_secs(3600),
        "new-hos".into(),
    );

    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items").fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(before, 0, "client has no catalog yet (connector dead since boot)");

    // 3 ticks of a dead reference pull reach the FAIL_THRESHOLD on the last
    for _ in 0..3 {
        handle.tick_now().await.unwrap();
    }
    // engage runs in a spawned task — wait for the sidecar to flip
    let mut engaged = false;
    for _ in 0..100 {
        if webrms_next::fallback::read_state(client_dir.path()).engaged {
            engaged = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(engaged, "fallback must engage after 3 dead ticks");

    // reads now serve the HoS snapshot catalog...
    let items: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items").fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(items, 1, "catalog came from the snapshot");
    let desc: String = sqlx::query_scalar("SELECT description FROM items WHERE upc='5010677014205'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(desc, "Jameson 1L");
    // ...and local app rows + watermarks survived the swap
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE id='ord-1'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(orders, 1, "pending order preserved across restore");
    let ob: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE id='ob-1'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(ob, 1, "pending outbox row preserved");
    let hw: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM high_watermarks WHERE last_key='KEEP-ME'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(hw, 1, "connector watermark preserved (no re-pull from HoS positions)");

    let meta = webrms_next::fallback::read_state(client_dir.path());
    assert_eq!(meta.via, hos_url, "sidecar records the snapshot source");
    assert!(meta.size_bytes > 0, "sidecar records snapshot size");
}

// ── P4: backup + doctor ──────────────────────────────────────────────────────

#[tokio::test]
async fn backup_create_vacuum_into_holds_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1)")
        .execute(&pool).await.unwrap();
    let path = webrms_next::backup::create_backup(tmp.path(), 5).await.unwrap();
    assert!(path.exists(), "backup file exists");
    // the backup opens as an independent DB containing the row
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&path);
    let bpool = sqlx::sqlite::SqlitePoolOptions::new().connect_with(opts).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM branches").fetch_one(&bpool).await.unwrap();
    assert_eq!(n, 1, "backup carries the data");
}

#[tokio::test]
async fn backup_prune_keeps_n_newest() {
    use std::time::{Duration, SystemTime};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("backup");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..5u64 {
        let p = dir.join(format!("webrms-next-backup-20260905-00000{i}.db"));
        std::fs::write(&p, vec![0u8; 10]).unwrap();
        let ft = std::fs::FileTimes::new()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(i));
        std::fs::File::open(&p).unwrap().set_times(ft).unwrap();
    }
    // an unrelated file in the dir must never be pruned
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    webrms_next::backup::prune(&dir, 2);
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left.len(), 3, "2 backups + notes.txt remain: {left:?}");
    assert!(!left.contains(&"webrms-next-backup-20260905-000000.db".to_string()), "oldest pruned");
    assert!(left.contains(&"webrms-next-backup-20260905-000003.db".to_string()), "newest kept");
}

#[tokio::test]
async fn doctor_scratch_install_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into(); // no connector, no sync
    let ok = webrms_next::doctor::run(&cfg, tmp.path()).await.unwrap();
    assert!(ok, "scratch install: db ok, connector disabled, replication disabled");
}

#[tokio::test]
async fn parity_requires_live_connector() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    let cfg = AppConfig::default(); // empty connection_string
    let r = webrms_next::parity::run(&pool, &cfg, tmp.path()).await;
    assert!(r.is_err(), "parity without a live connector must refuse");
}

// ── D3: health reports replication lag for sync clients ──────────────────────

#[tokio::test]
async fn health_reports_replication_lag_for_client() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "bos".into();
    cfg.sync.enabled = true;
    cfg.sync.source = "http://127.0.0.1:1".into();
    cfg.sync.install_name = "bos-2".into();
    sqlx::query("INSERT INTO sync_watermarks (source, last_ts, last_id, updated_at) \
                 VALUES ('http://127.0.0.1:1', '2026-09-05 10:00:00', 'x', datetime('now'))")
        .execute(&pool).await.unwrap();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);
    let (status, body) = get(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"role\":\"client\""), "client role reported: {body}");
    assert!(body.contains("lag_minutes"), "lag field present: {body}");
    // HoS (source) must report role=source, not client
    let (app2, _tmp2) = test_app().await;
    let (_, body2) = get(&app2, "/api/health").await;
    assert!(body2.contains("\"role\":\"source\""), "source role reported: {body2}");
}


// ── P4-parity: ordering settings/modes/export + reports stock/receipts/stocktakes ─

#[tokio::test]
async fn ordering_settings_and_modes_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman')")
        .execute(&pool).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    cfg.sync.install_name = "hos-1".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);

    let (st, body) = post(&app, "/api/ordering/settings", r#"{"ignore_min_qty":true}"#).await;
    assert_eq!(st, StatusCode::OK, "global settings save: {body}");
    let (st, body) = get(&app, "/api/ordering/settings").await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.contains("\"ignore_min_qty\":true"), "settings reflect: {body}");

    let (st, body) = post(&app, "/api/ordering/modes",
        r#"{"supplier_code":"010","mode":"monthly","lead_days":5,"cycle_days":30,"cover_days":35}"#).await;
    assert_eq!(st, StatusCode::OK, "mode save: {body}");
    let (_, body) = get(&app, "/api/ordering/settings").await;
    assert!(body.contains("\"supplier_code\":\"010\""), "modes listed: {body}");
    assert!(body.contains("\"mode\":\"monthly\""), "monthly persisted: {body}");
}

#[tokio::test]
async fn ordering_settings_writes_forbidden_on_bos() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "bos".into();
    cfg.sync.install_name = "bos-1".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);
    let (st, body) = post(&app, "/api/ordering/settings", r#"{"ignore_min_qty":true}"#).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "BoS must not author settings: {body}");
    let (st, _) = post(&app, "/api/ordering/modes", r#"{"supplier_code":"010"}"#).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn ordering_export_csv_writes_server_file() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, cost, price1, pack_units, is_active) \
                 VALUES (1, '5010677014205', 'S1', 'Jameson 1L', 40.0, 59.99, 1, 1)")
        .execute(&pool).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);
    let (st, body) = post(&app, "/api/ordering/export",
        r#"{"supplier":"010","lines":[{"upc":"5010677014205","qty":12}]}"#).await;
    assert_eq!(st, StatusCode::OK, "export: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["content"].as_str().unwrap().contains("Supplier,Branch,UPC,Description,Pack,OrderQty"), "{body}");
    assert!(v["content"].as_str().unwrap().contains("010,0,5010677014205,Jameson 1L,1,12"), "{body}");
    assert!(v["path"].as_str().unwrap().contains("orders-010-"), "server copy path: {body}");
}

#[tokio::test]
async fn reports_stock_receipts_stocktakes_over_local_db() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO departments (id, name, target_margin) VALUES (60, 'Spirits', 25.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, department_id, supplier_id, cost, price1, non_stock, is_active) \
                 VALUES (1, '5010677014205', 'S1', 'Jameson 1L', 60, 1, 40.0, 59.99, 0, 1)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES (2, '5010677014205', 10.0, '2026-09-05')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, cost_amount) \
                 VALUES (2, '5010677014205', strftime('%Y-%m-%d','now','-5 days'), 4.0, 200.0, 120.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, total_cost, logged) \
                 VALUES (2, 100, 1, 'G', 1, 400.0, '2026-08-15 10:00:00')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, total_cost, logged) \
                 VALUES (2, 101, 1, 'Z', 1, 50.0, '2026-08-16 10:00:00')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO ap_invoices (branch_id, supplier_id, invoice_number, invoice_date, invoice_amount) \
                 VALUES (2, 1, 'INV-1', '2026-08-15', 350.0)")
        .execute(&pool).await.unwrap();

    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);

    // stock valuation: 10 × $40 cost = $400; retail 10 × 59.99/1.15
    let (st, body) = get(&app, "/api/reports/stock?branch=2").await;
    assert_eq!(st, StatusCode::OK, "stock: {body}");
    assert!(body.contains("\"cost_value\":400.0"), "cost value: {body}");
    assert!(body.contains("\"units_30\":4.0"), "30d units: {body}");

    // GRN↔AP: goods 400 − returns 50 = net 350 vs AP 350 → variance 0
    let (st, body) = get(&app, "/api/reports/receipts?from=2026-08-01&to=2026-08-31&branch=2").await;
    assert_eq!(st, StatusCode::OK, "receipts: {body}");
    assert!(body.contains("\"goods_in\":400.0") && body.contains("\"returns\":50.0")
        && body.contains("\"variance\":0.0"), "GRN↔AP: {body}");

    // stocktakes: no runs yet
    let (st, body) = get(&app, "/api/reports/stocktakes").await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.contains("[]"), "no runs yet: {body}");
}

#[tokio::test]
async fn stocktake_export_records_run() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (2, 'BoS', 0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, cost, price1, is_active) \
                 VALUES (1, '5010677014205', 'S1', 'Jameson 1L', 40.0, 59.99, 1)")
        .execute(&pool).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "bos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);
    let (st, body) = post(&app, "/api/stocktake/export",
        r#"{"destination":"server","branch":2,"rows":[{"upc":"5010677014205","description":"Jameson 1L","stock_on_hand":8,"count":7,"variance":1}]}"#).await;
    assert_eq!(st, StatusCode::OK, "export: {body}");
    let (_, body2) = get(&app, "/api/reports/stocktakes").await;
    assert!(body2.contains("\"status\":\"exported\""), "run recorded: {body2}");
    // G-3 costed variance: item cost $40 → counted 7 vs SOH 8 = −1 unit = −$40 shrink
    assert!(body2.contains("\"shrink_total\":-40.0"), "costed shrink total: {body2}");
    assert!(body2.contains("\"overage_total\":0.0"), "no overage: {body2}");
    assert!(body2.contains("\"variance_units\":-1.0"), "variance units: {body2}");
    assert!(body2.contains("\"variance_cost\":-40.0"), "variance cost: {body2}");
    assert!(body2.contains("5010677014205"), "line upc present: {body2}");
}

// ── Ordering sheet batching: branch-scoped vs all-branch semantics ──────────

#[tokio::test]
async fn order_sheet_batched_semantics_branch_and_all() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1,'HoS',1),(2,'BoS A',0),(3,'BoS B',0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1,'010','010','Tasman')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, supplier_id, cost, price1, is_active) \
                 VALUES (1,'5010677014205','S1','Jameson 1L',1,40.0,59.99,1), \
                        (2,'5010677025812','S2','Bacardi 1L',1,36.0,52.99,1)")
        .execute(&pool).await.unwrap();
    // stock: branch 2 and branch 3 both hold item 1; item 2 only branch 3
    sqlx::query("INSERT INTO stock_current (branch_id, upc, qty, as_of) VALUES \
                 (2,'5010677014205',4.0,'2026-09-05'),(3,'5010677014205',6.0,'2026-09-05'),\
                 (3,'5010677025812',2.0,'2026-09-05')")
        .execute(&pool).await.unwrap();
    // sales: item 1 on branch 2 (3 units) + branch 3 (5 units) on the same day
    sqlx::query("INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, cost_amount, promo_units) VALUES \
                 (2,'5010677014205',strftime('%Y-%m-%d','now','-5 days'),3.0,150.0,90.0,0),(3,'5010677014205',strftime('%Y-%m-%d','now','-5 days'),5.0,250.0,150.0,0)")
        .execute(&pool).await.unwrap();
    // an open order on branch 2 for item 1 → on-order 12
    sqlx::query("INSERT INTO orders (id, origin_install, branch_id, supplier_id, placed_at, status, total_qty, total_cost) \
                 VALUES ('ord-1','hos-1',2,1,'2026-09-05 10:00:00','open',12,480.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO order_lines (id, order_id, upc, qty, unit_cost, line_total) \
                 VALUES ('ol-1','ord-1','5010677014205',12,40.0,480.0)")
        .execute(&pool).await.unwrap();

    let lines = webrms_next::modules::ordering::db::order_sheet(&pool, "010", Some(2), true).await.unwrap();
    assert_eq!(lines.len(), 2);
    let j = lines.iter().find(|l| l.upc == "5010677014205").unwrap();
    assert_eq!(j.on_hand, 4.0, "branch-scoped stock");
    assert_eq!(j.on_order, 12.0, "branch-scoped on-order");
    assert!(j.result.rate30 > 0.0, "branch-scoped history present (rate30 {})", j.result.rate30);

    // all-branches: stock = latest row per upc (item 1 → one row, 4 or 6), on-order 0,
    // history = SUM across branches (8 units on 2026-08-20)
    let lines_all = webrms_next::modules::ordering::db::order_sheet(&pool, "010", None, true).await.unwrap();
    let ja = lines_all.iter().find(|l| l.upc == "5010677014205").unwrap();
    assert!(ja.on_hand == 4.0 || ja.on_hand == 6.0, "all-branch stock latest: {}", ja.on_hand);
    assert_eq!(ja.on_order, 0.0, "no branch scope → on-order 0 (old behavior)");
    assert!(
        ja.result.rate30 > j.result.rate30,
        "all-branch history sums across branches (was silently empty pre-fix): all rate30 {} vs branch2 rate30 {}",
        ja.result.rate30, j.result.rate30
    );
}

// ── W6: item clone (user convention) + edit ETL + O-12 override protection ──

#[tokio::test]
async fn items_clone_edit_and_o12_protection() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1, '010', '010', 'Tasman')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, supplier_id, cost, cost_ave, price1, pack_units, is_active, source) \
                 VALUES (1, '5010677014205', '5010677014205', 'Jameson 1L', 1, 40.0, 40.0, 59.99, 1, 1, 'connector')")
        .execute(&pool).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    cfg.sync.install_name = "hos-1".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state.clone());

    // clone 5010677014205 → 999000123456 w/ a cost edit
    let (st, body) = post(&app, "/api/items/clone",
        r#"{"from_upc":"5010677014205","new_upc":"999000123456","operator":"tester","fields":{"cost":44.5,"is_active":true}}"#).await;
    assert_eq!(st, StatusCode::OK, "clone: {body}");

    // user convention verified: new item exists w/ alt barcode = old; old item retired OLD_<new>
    let new_item = webrms_next::modules::items::db::get(&state.pool_arc(), "999000123456").await.unwrap().unwrap();
    assert_eq!(new_item.cost, 44.5, "edited cost on the clone");
    let old_item = webrms_next::modules::items::db::get(&state.pool_arc(), "5010677014205").await.unwrap().unwrap();
    assert!(!old_item.is_active, "old item retired");
    let alt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM item_barcodes WHERE upc='999000123456' AND barcode='5010677014205'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(alt, 1, "new item alt-barcodes the old upc");
    let sku: String = sqlx::query_scalar("SELECT sku FROM items WHERE upc='5010677014205'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(sku, "OLD_999000123456", "old SKU renamed");
    let alias: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM history_alias WHERE old_upc='5010677014205' AND new_upc='999000123456'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(alias, 1, "history alias recorded");

    // O-12: the cost override exists and the connector must keep the app value
    let ov: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_overrides WHERE entity_type='item' AND entity_key='999000123456' AND field='cost'")
        .fetch_one(&*state.pool_arc()).await.unwrap();
    assert_eq!(ov, 1, "cost override stored");

    // edit endpoint writes an ETL patch file
    let (st, body) = post(&app, "/api/items/etl", r#"{"kind":"edit","upc":"999000123456"}"#).await;
    assert_eq!(st, StatusCode::OK, "etl patch: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["filename"].as_str().unwrap().starts_with("Item-edit-"), "{body}");
    let fname = v["filename"].as_str().unwrap().to_string();
    let (st, _) = get(&app, &format!("/api/items/patch/{fname}")).await;
    assert_eq!(st, StatusCode::OK, "patch downloadable");
    let p = tmp.path().join("output/items").join(&fname);
    assert!(p.exists(), "patch written to output/items");

}


// ── Payment Mix + Hourly Curve over local rollups ────────────────────────────

#[tokio::test]
async fn reports_payments_and_hourly() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (2, 'BoS', 0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sales_payment (branch_id, sale_date, media, txns, value, fees, change_amt) VALUES \
                 (2, '2026-08-15', 'EFTPOS', 12, 300.0, 1.5, 0.0), \
                 (2, '2026-08-15', 'CASH', 5, 100.0, 0.0, 4.0), \
                 (2, '2026-08-16', 'CASH', 2, 50.0, 0.0, 2.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sales_hourly (branch_id, sale_date, hour, dow, station, txns, net) VALUES \
                 (2, '2026-08-15', 9, 6, 1, 10, 200.0), \
                 (2, '2026-08-15', 10, 6, 1, 25, 500.0), \
                 (2, '2026-08-16', 9, 0, 1, 8, 150.0)")
        .execute(&pool).await.unwrap();
    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);

    let (st, body) = get(&app, "/api/reports/payments?from=2026-08-01&to=2026-08-31&branch=2").await;
    assert_eq!(st, StatusCode::OK, "payments: {body}");
    assert!(body.contains("EFTPOS"), "{body}");
    assert!(body.contains("\"value\":300.0"), "{body}");
    assert!(body.contains("\"value\":150.0"), "cash aggregated across days: {body}");

    let (st, body) = get(&app, "/api/reports/hourly?from=2026-08-01&to=2026-08-31&branch=2").await;
    assert_eq!(st, StatusCode::OK, "hourly: {body}");
    assert!(body.contains("\"hour\":9"), "{body}");
    assert!(body.contains("\"net\":500.0"), "{body}");
}

// ── Store ranking (branch league table) ─────────────────────────────────────

#[tokio::test]
async fn branch_ranking_totals_order_and_prior_window() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query(
        "INSERT INTO branches (id, name, short_name, is_ho, is_active) VALUES \
         (2,'BoS A','A',0,1),(3,'BoS B','B',0,1),(4,'BoS C','C',0,1),(5,'Closed','X',0,0)")
        .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO items (id, upc, sku, description, cost, price1, is_active) \
         VALUES (1,'5010677014205','S1','Jameson 1L',40.0,59.99,1)")
        .execute(&pool).await.unwrap();
    // Current window 2027-01-05..2027-01-06 — both days must count (inclusive 'to').
    // gross: b3 345, b4 230, b2 115; inactive b5 must be excluded despite 999.
    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, cost_amount) VALUES \
         (2,'5010677014205','2027-01-05',8.0,60.0,30.0),\
         (2,'5010677014205','2027-01-06',7.0,55.0,30.0),\
         (3,'5010677014205','2027-01-05',20.0,200.0,110.0),\
         (3,'5010677014205','2027-01-06',15.0,145.0,85.0),\
         (4,'5010677014205','2027-01-06',20.0,230.0,120.0),\
         (5,'5010677014205','2027-01-06',99.0,999.0,500.0)")
        .execute(&pool).await.unwrap();
    // Comparison window 2027-01-03..2027-01-04: b3 300, b4 115, b2 none.
    sqlx::query(
        "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, cost_amount) VALUES \
         (3,'5010677014205','2027-01-04',30.0,300.0,165.0),\
         (4,'5010677014205','2027-01-04',10.0,115.0,60.0)")
        .execute(&pool).await.unwrap();
    // Hourly txns exist for b2 (10) and b3 (30); b4 has none → txns null, not 0.
    // A branch with both hourly rows and sale rows must not double-count the money:
    // 2 sale rows × 1 hourly row would inflate gross if the join were naive.
    sqlx::query(
        "INSERT INTO sales_hourly (branch_id, sale_date, hour, dow, station, txns, net) VALUES \
         (2,'2027-01-05',10,2,1,10,115.0),\
         (3,'2027-01-05',10,2,1,30,345.0)")
        .execute(&pool).await.unwrap();

    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);

    let (st, body) = get(&app, "/api/reports/branch-ranking?from=2027-01-05&to=2027-01-06").await;
    assert_eq!(st, StatusCode::OK, "ranking: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let rows = v["branches"].as_array().expect("branches array");
    assert_eq!(rows.len(), 3, "inactive branch 5 excluded: {body}");
    assert_eq!(v["compared_from"], "2027-01-03", "derived prior window: {body}");
    assert_eq!(v["compared_to"], "2027-01-04", "derived prior window: {body}");

    // order: b3 345 → rank 1, b4 230 → 2, b2 115 → 3
    assert_eq!(rows[0]["branch_id"], 3, "rank 1: {body}");
    assert_eq!(rows[0]["rank"], 1, "{body}");
    assert_eq!(rows[1]["branch_id"], 4, "rank 2: {body}");
    assert_eq!(rows[2]["branch_id"], 2, "rank 3: {body}");

    // inclusive 'to' — both days counted
    let g: f64 = rows[0]["gross_total"].as_f64().unwrap();
    assert!((g - 345.0).abs() < 0.01, "inclusive to — both days: {g} {body}");
    let total: f64 = v["total_gross"].as_f64().unwrap();
    assert!((total - 690.0).abs() < 0.01, "total gross: {total} {body}");

    // GP% excl GST: b3 (300 − 195)/300 = 35%; b4 40%; b2 40%
    let gp = |i: usize| rows[i]["gp_pct"].as_f64().unwrap();
    assert!((gp(0) - 35.0).abs() < 0.01, "b3 gp: {body}");
    assert!((gp(1) - 40.0).abs() < 0.01, "b4 gp: {body}");

    // txns + avg sale; b4 has no hourly rows → null (never a false zero)
    assert_eq!(rows[0]["txns"], 30, "{body}");
    assert!((rows[0]["avg_sale"].as_f64().unwrap() - 11.5).abs() < 0.01, "{body}");
    assert!(rows[1]["txns"].is_null(), "b4 txns null: {body}");
    assert!(rows[1]["avg_sale"].is_null(), "b4 avg_sale null: {body}");

    // prior-window deltas: b3 +15%, b4 +100%, b2 null (no prior sales)
    assert!((rows[0]["change_pct"].as_f64().unwrap() - 15.0).abs() < 0.01, "{body}");
    assert!((rows[1]["change_pct"].as_f64().unwrap() - 100.0).abs() < 0.01, "{body}");
    assert!(rows[2]["change_pct"].is_null(), "b2 change null: {body}");
    assert_eq!(rows[2]["prev_gross"], 0.0, "{body}");

    // sale-day coverage + freshness
    assert_eq!(rows[0]["sale_days"], 2, "{body}");
    assert_eq!(rows[1]["sale_days"], 1, "{body}");
    assert_eq!(rows[0]["last_sale_date"], "2027-01-06", "{body}");

    // explicit comparison override (UI sends same-weekday-last-week for "Today")
    let (st, body) = get(&app,
        "/api/reports/branch-ranking?from=2027-01-05&to=2027-01-06&compare_from=2026-12-01&compare_to=2026-12-02").await;
    assert_eq!(st, StatusCode::OK, "override: {body}");
    let v2: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v2["compared_from"], "2026-12-01", "{body}");
    assert!(v2["branches"][0]["change_pct"].is_null(), "no rows in override window: {body}");

    // bad dates → 400, not a 500
    let (st, _) = get(&app, "/api/reports/branch-ranking?from=nope&to=2027-01-06").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "invalid date is a 400");

    // one branch → still ranked (a BoS sees only the stores it has data for)
    let (st, body) = get(&app, "/api/reports/branch-ranking?from=2027-01-05&to=2027-01-06&branch=4").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v3: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v3["branches"].as_array().unwrap().len(), 1, "{body}");
}

// ── Window convention: the caller's `to` date is INCLUDED ───────────────────

#[tokio::test]
async fn report_windows_include_the_to_date() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = webrms_next::db::init_pool(tmp.path()).await.unwrap();
    sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (2,'BoS',0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO departments (id, name, target_margin) VALUES (60,'Spirits',25.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO suppliers (id, ext_key, code, name) VALUES (1,'010','010','Tasman')")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO items (id, upc, sku, description, department_id, supplier_id, cost, price1, is_active) \
                 VALUES (1,'5010677014205','S1','Jameson 1L',60,1,40.0,59.99,1)")
        .execute(&pool).await.unwrap();
    // two sale days; the SECOND is the `to` boundary
    sqlx::query("INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue, cost_amount) VALUES \
                 (2,'5010677014205','2027-02-10',5.0,100.0,60.0),\
                 (2,'5010677014205','2027-02-11',10.0,200.0,120.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sales_hourly (branch_id, sale_date, hour, dow, station, txns, net) \
                 VALUES (2,'2027-02-11',11,4,1,7,200.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sales_payment (branch_id, sale_date, media, txns, value, fees, change_amt) \
                 VALUES (2,'2027-02-11','EFTPOS',7,50.0,0.3,0.0)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO receipts (branch_id, trans_no, station, trans_type, supplier_id, total_cost, logged) \
                 VALUES (2,200,1,'G',1,75.0,'2027-02-11 10:00:00')")
        .execute(&pool).await.unwrap();

    let mut cfg = AppConfig::default();
    cfg.role.mode = "hos".into();
    let state = AppState::new(pool, cfg, tmp.path().to_path_buf());
    let app = webrms_next::build_app(state);

    // daily: both days, and the total covers the `to` date
    let (st, body) = get(&app, "/api/reports/daily?from=2027-02-10&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["daily"].as_array().unwrap().len(), 2, "both days listed: {body}");
    assert!((v["totals"]["gross_total"].as_f64().unwrap() - 300.0).abs() < 0.01,
        "total includes the to_date: {body}");

    // depts: same window, same total
    let (st, body) = get(&app, "/api/reports/depts?from=2027-02-10&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let net = v[0]["products"][0]["net"].as_f64().unwrap();
    assert!((net - 300.0).abs() < 0.01, "dept product net includes to_date: {body}");

    // overview movers
    let (st, body) = get(&app, "/api/reports/overview/movers?from=2027-02-10&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mnet = v[0]["net"].as_f64().unwrap();
    assert!((mnet - 300.0).abs() < 0.01, "movers net includes to_date: {body}");

    // already-inclusive tabs must stay inclusive (regression guard)
    let (st, body) = get(&app, "/api/reports/payments?from=2027-02-11&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body.contains("\"value\":50.0"), "payment on the to_date: {body}");
    let (st, body) = get(&app, "/api/reports/hourly?from=2027-02-11&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body.contains("\"hour\":11"), "hourly on the to_date: {body}");
    let (st, body) = get(&app, "/api/reports/receipts?from=2027-02-11&to=2027-02-11&branch=2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body.contains("\"goods_in\":75.0"), "receipt on the to_date: {body}");
}

#[tokio::test]
async fn a_receipt_cost_correction_is_used_and_stands_down_if_the_source_changes() {
    // Infinity cannot amend a goods-in receipt, so the correction is held here and
    // applied when the layers are built. Real case: Disaronno at Bethlehem SH2,
    // receipt 3430, keyed 6 @ 96.50 for a 12 @ 48.25 delivery (same money).
    let (app, _tmp) = seed_app_with(|pool| {
        Box::pin(async move {
            seed_promo_data(&pool).await;
            sqlx::query(
                "INSERT INTO stock_current (branch_id, upc, qty, as_of, source) \
                 VALUES (2, '5010677014205', 6.0, '2027-01-01', 'seed')",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) \
                 VALUES (3430, 2, 3430, 1, 'G', 579.00, '2026-12-18 10:00:00')",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) \
                 VALUES (3430, '5010677014205', 6.0, 96.50, 579.00)",
            )
            .execute(&pool)
            .await
            .unwrap();

            webrms_next::cost::recompute_item_cost(&pool).await.unwrap();
            let before: f64 = sqlx::query_scalar(
                "SELECT unit_cost FROM item_cost WHERE upc = '5010677014205' AND branch_id = 2",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!((before - 96.50).abs() < 1e-6, "as keyed at the till, got {before}");

            // hold the correction
            let corr = webrms_next::cost::Correction {
                upc: "5010677014205".into(),
                receipt_id: 3430,
                expect_qty: 6.0,
                expect_cost: 96.50,
                qty: 12.0,
                unit_cost: 48.25,
                reason: "keyed 6 @ 96.50 for a 12 @ 48.25 delivery".into(),
            };
            sqlx::query(
                "INSERT INTO app_overrides (entity_type, entity_key, field, value, conflict_state, updated_by) \
                 VALUES ('receipt_line', ?1, 'qty_unit_cost', ?2, 'clean', 'test')",
            )
            .bind(corr.key())
            .bind(corr.value_json().to_string())
            .execute(&pool)
            .await
            .unwrap();

            webrms_next::cost::recompute_item_cost(&pool).await.unwrap();
            let (after, src): (f64, String) = sqlx::query_as(
                "SELECT unit_cost, source FROM item_cost WHERE upc = '5010677014205' AND branch_id = 2",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!((after - 48.25).abs() < 1e-6, "corrected branch cost, got {after}");
            assert_eq!(src, "fifo", "the corrected layer covers the on-hand quantity");

            let group: f64 = sqlx::query_scalar(
                "SELECT unit_cost FROM item_cost WHERE upc = '5010677014205' AND branch_id = 0",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!((group - 48.25).abs() < 1e-6, "group cost follows, got {group}");

            // the receipt is now right at the source (12 @ 48.25): our correction must
            // stand down rather than compound, and must say so
            sqlx::query(
                "UPDATE receipt_lines SET quantity = 12.0, unit_cost = 48.25 WHERE receipt_id = 3430",
            )
            .execute(&pool)
            .await
            .unwrap();
            webrms_next::cost::recompute_item_cost(&pool).await.unwrap();

            let fixed: f64 = sqlx::query_scalar(
                "SELECT unit_cost FROM item_cost WHERE upc = '5010677014205' AND branch_id = 2",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!((fixed - 48.25).abs() < 1e-6, "still 48.25, from the source, got {fixed}");
            let state: String = sqlx::query_scalar(
                "SELECT conflict_state FROM app_overrides WHERE entity_key = '5010677014205|3430'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(state, "external_edit", "a stale correction must be flagged, not applied");
        })
    })
    .await;
    let _ = app;
}

// ── flagged items (Stock → Flagged) ───────────────────────────────────────────

/// Seed one item on the test supplier (7) in department 10.
async fn flag_item(pool: &sqlx::SqlitePool, upc: &str, desc: &str, cost: f64, price1: f64, prod: &str) {
    sqlx::query(
        "INSERT INTO items (upc, description, cost, price1, supplier_id, supplier_prod_code, \
                            department_id, is_active, source) \
         VALUES (?, ?, ?, ?, 7, ?, 10, 1, 'seed')",
    )
    .bind(upc)
    .bind(desc)
    .bind(cost)
    .bind(price1)
    .bind(prod)
    .execute(pool)
    .await
    .unwrap();
}

async fn flag_receipt(pool: &sqlx::SqlitePool, id: i64, upc: &str, qty: f64, unit_cost: f64, logged: &str) {
    sqlx::query(
        "INSERT INTO receipts (id, branch_id, trans_no, station, trans_type, total_cost, logged) \
         VALUES (?, 2, ?, 1, 'G', ?, ?)",
    )
    .bind(id)
    .bind(id)
    .bind(qty * unit_cost)
    .bind(logged)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO receipt_lines (receipt_id, upc, quantity, unit_cost, ext_cost) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(upc)
    .bind(qty)
    .bind(unit_cost)
    .bind(qty * unit_cost)
    .execute(pool)
    .await
    .unwrap();
}

async fn flag_cost(pool: &sqlx::SqlitePool, upc: &str, cost: f64) {
    sqlx::query(
        "INSERT INTO item_cost (upc, branch_id, unit_cost, source, soh, computed_at) \
         VALUES (?, 2, ?, 'seed', 1.0, '2027-01-02 09:00:00')",
    )
    .bind(upc)
    .bind(cost)
    .execute(pool)
    .await
    .unwrap();
}

/// The worklist: three kinds behind one endpoint, evidence on the rows, and a
/// dismissal that really takes the row out of the list (and can be undone).
#[tokio::test]
async fn flagged_items_lists_each_kind_and_a_dismissal_removes_the_row() {
    let (app, _tmp) = seed_app_with(|pool| {
        Box::pin(async move {
            sqlx::query("INSERT INTO branches (id, name, is_ho) VALUES (1, 'HoS', 1), (2, 'BoS', 0)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO departments (id, name, target_margin) VALUES (10, 'Test Dept', 25.0)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO suppliers (id, code, name) VALUES (7, '007', 'Test Supplier')")
                .execute(&pool)
                .await
                .unwrap();

            // a duplicate pair: same supplier, same product code, same description
            flag_item(&pool, "1111111111111", "TEST GIN 200ML", 10.0, 24.99, "PACK-9").await;
            flag_item(&pool, "2222222222222", "TEST GIN 200ML", 10.0, 24.99, "PACK-9").await;
            // a receipt 2.00x the set cost: a pack shape, not a real error
            flag_item(&pool, "3333333333333", "TEST PACK SPIRIT", 50.0, 99.99, "PACK-1").await;
            flag_receipt(&pool, 9001, "3333333333333", 2.0, 100.0, "2027-01-01 10:00:00").await;
            flag_cost(&pool, "3333333333333", 100.0).await;
            // a receipt 4.5x the set cost on a bigger quantity: a real error, top of list
            flag_item(&pool, "4444444444444", "TEST MISKEYED SPIRIT", 10.0, 99.99, "MIS-1").await;
            flag_receipt(&pool, 9002, "4444444444444", 6.0, 45.0, "2027-01-01 11:00:00").await;
            flag_cost(&pool, "4444444444444", 45.0).await;
            // an item priced too close to its cost, with sales in the window
            flag_item(&pool, "5555555555555", "TEST THIN MARGIN", 21.0, 25.0, "THIN-1").await;
            flag_cost(&pool, "5555555555555", 21.0).await;
            sqlx::query(
                "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue) \
                 VALUES (2, '5555555555555', date('now','-2 days'), 10.0, 250.0)",
            )
            .execute(&pool)
            .await
            .unwrap();
            // a priced-below-cost item must NOT appear: that is a different problem
            flag_item(&pool, "6666666666666", "TEST BELOW COST", 30.0, 20.0, "UNDER-1").await;
            flag_cost(&pool, "6666666666666", 30.0).await;
            sqlx::query(
                "INSERT INTO sales_daily (branch_id, upc, sale_date, units, revenue) \
                 VALUES (2, '6666666666666', date('now','-2 days'), 5.0, 100.0)",
            )
            .execute(&pool)
            .await
            .unwrap();
        })
    })
    .await;

    // ── cost ──────────────────────────────────────────────────────────────────
    let (st, body) = get(&app, "/api/items/flags?kind=cost&min=0.05").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let rows = v["rows"].as_array().unwrap();
    let upcs: Vec<&str> = rows.iter().map(|r| r["upc"].as_str().unwrap()).collect();
    assert!(upcs.contains(&"4444444444444"), "the miskeyed item is flagged: {upcs:?}");
    assert!(upcs.contains(&"3333333333333"), "the pack-priced item is flagged: {upcs:?}");
    assert_eq!(
        rows[0]["upc"].as_str().unwrap(),
        "4444444444444",
        "worst cash impact first: 6 x 35 beats 2 x 50"
    );
    let miskeyed = rows.iter().find(|r| r["upc"] == "4444444444444").unwrap();
    assert_eq!(miskeyed["pack_ratio_like"], serde_json::json!(false), "4.5x is not a pack");
    assert_eq!(miskeyed["impact"], serde_json::json!(210.0), "6 x (45-10)");
    assert_eq!(miskeyed["corrected"], serde_json::json!(false));
    let packed = rows.iter().find(|r| r["upc"] == "3333333333333").unwrap();
    assert_eq!(packed["pack_ratio_like"], serde_json::json!(true), "2.00x is a pack shape");
    assert_eq!(packed["last_receipt"], serde_json::json!("2027-01-01"), "evidence, not just a claim");

    // the threshold means what it says: a 100% floor is exclusive, so the exactly-2x
    // pack drops out and only the 4.5x miskey stays
    let (_, narrow) = get(&app, "/api/items/flags?kind=cost&min=1.0").await;
    let n: serde_json::Value = serde_json::from_str(&narrow).unwrap();
    let only: Vec<&str> = n["rows"].as_array().unwrap().iter().map(|r| r["upc"].as_str().unwrap()).collect();
    assert_eq!(only, vec!["4444444444444"], "floor is exclusive at exactly 100%");

    // ── dup ───────────────────────────────────────────────────────────────────
    let (st, body) = get(&app, "/api/items/flags?kind=dup").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let groups = v["rows"].as_array().unwrap();
    let g = groups
        .iter()
        .find(|g| g["key"] == "1111111111111|2222222222222")
        .expect("the pair is grouped, and the key is order-independent");
    assert_eq!(g["rank"], serde_json::json!("high"), "product code and description agree");
    assert_eq!(g["count"], serde_json::json!(2));
    let ev = g["items"].as_array().unwrap();
    assert_eq!(ev.len(), 2);
    assert!(ev[0]["description"].as_str().unwrap().contains("TEST GIN"));
    assert!(ev[0].get("soh").is_some(), "each candidate carries its evidence");
    assert!(ev[0].get("last_sale").is_some());

    // ── price ─────────────────────────────────────────────────────────────────
    let (st, body) = get(&app, "/api/items/flags?kind=price&min=0.2").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let rows = v["rows"].as_array().unwrap();
    let thin = rows
        .iter()
        .find(|r| r["upc"] == "5555555555555")
        .expect("3.4% GP is under the 20% target");
    // (25.00/1.15 - 21.00) / (25.00/1.15) = 3.4% on the GST-exclusive basis
    let gp = thin["gp_pct"].as_f64().unwrap();
    assert!((gp - 3.4).abs() < 0.2, "ex-GST GP, got {gp}");
    let inclusive: f64 = (25.0 - 21.0) / 25.0 * 100.0;
    assert!((inclusive - 16.0).abs() < 0.01, "the inclusive figure would have read {inclusive}");
    assert_eq!(thin["dept_target"], serde_json::json!(25.0), "the POS's own target margin");
    assert!(thin["dept_median"].is_number(), "and the department's median for context");
    assert_eq!(thin["gp_30d"], serde_json::json!(7.39), "10 units x (21.739 - 21.0)");
    let under = rows.iter().find(|r| r["upc"] == "6666666666666");
    assert!(under.is_none(), "priced below cost is excluded, not ranked");

    // ── one bad kind, and the counts ──────────────────────────────────────────
    let (st, body) = get(&app, "/api/items/flags?kind=wat").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("unknown kind"), "{body}");

    let (st, body) = get(&app, "/api/items/flags/summary").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let s: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(s["cost"]["count"].as_i64().unwrap() >= 2, "{s}");
    assert_eq!(s["dup"]["count"], serde_json::json!(1), "{s}");
    assert_eq!(s["price"]["count"], serde_json::json!(1), "{s}");

    // ── dismissal: it leaves the list, is recorded, and can be undone ─────────
    let (st, body) = post(
        &app,
        "/api/items/flags/dismiss",
        r#"{"kind":"cost","key":"4444444444444","note":"check with supplier"}"#,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let (_, body) = get(&app, "/api/items/flags?kind=cost&min=0.05").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let upcs: Vec<&str> = v["rows"].as_array().unwrap().iter().map(|r| r["upc"].as_str().unwrap()).collect();
    assert!(!upcs.contains(&"4444444444444"), "dismissed: {upcs:?}");
    assert!(upcs.contains(&"3333333333333"), "the others stay: {upcs:?}");

    let (_, body) = get(&app, "/api/items/flags/dismissed?kind=cost").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let rec = v.as_array().unwrap().iter().find(|r| r["key"] == "4444444444444").unwrap();
    assert_eq!(rec["active"], serde_json::json!(true));
    assert!(rec["note"].as_str().unwrap().contains("supplier"), "why is recorded: {body}");

    let (st, body) = post(&app, "/api/items/flags/undismiss", r#"{"kind":"cost","key":"4444444444444"}"#).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (_, body) = get(&app, "/api/items/flags?kind=cost&min=0.05").await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let upcs: Vec<&str> = v["rows"].as_array().unwrap().iter().map(|r| r["upc"].as_str().unwrap()).collect();
    assert!(upcs.contains(&"4444444444444"), "undone: {upcs:?}");

    let _ = app;
}

