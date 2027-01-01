// Promotions HTTP handlers — READ-ONLY everywhere (port of WebRMS).
//
// Endpoints:
//   GET /api/promotions/engine   -> { engine: "Rules_Based"|"Standard" }
//   GET /api/promotions/list     ?branch=&q=&limit=&offset=  (paged)
//   GET /api/promotions/items    ?id=&branch=
//   GET /api/promotions/effectiveness ?from&to&branch

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::modules::promotions::db;
use crate::state::SharedState;
use crate::util::effective_branch;

pub fn routes() -> axum::Router<SharedState> {
    axum::Router::new()
        .route("/api/promotions/engine", axum::routing::get(get_engine))
        .route("/api/promotions/list", axum::routing::get(list_promotions))
        .route("/api/promotions/items", axum::routing::get(promotion_items))
        .route("/api/promotions/effectiveness", axum::routing::get(effectiveness))
}

/// Default page size for /api/promotions/list. The full list is 29k rows /
/// ~6 MB on real data, which is past the point a browser table is useful
/// anyway, so the endpoint pages and the view searches inside it.
const PROMO_PAGE: i64 = 50;
const PROMO_PAGE_MAX: i64 = 500;

#[derive(Deserialize)]
struct PromoQuery {
    branch: Option<i32>,
    from: Option<String>,
    to: Option<String>,
    id: Option<String>,
    /// Free-text filter: description, UPC/set text, or rule id.
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn get_engine(State(state): State<SharedState>) -> impl IntoResponse {
    let engine = db::pricing_engine(&*state.pool_arc()).await;
    (
        StatusCode::OK,
        Json(json!({ "engine": engine, "read_only": true })),
    )
}

async fn list_promotions(
    State(state): State<SharedState>,
    Query(query): Query<PromoQuery>,
) -> impl IntoResponse {
    let branch = effective_branch(&state, query.branch);
    let limit = query.limit.unwrap_or(PROMO_PAGE).clamp(1, PROMO_PAGE_MAX);
    let offset = query.offset.unwrap_or(0).max(0);
    let q = query.q.as_deref();
    match db::list_promotions_page(&*state.pool_arc(), branch, q, limit, offset).await {
        Ok((list, total, active, inactive)) => {
            let engine = db::pricing_engine(&*state.pool_arc()).await;
            let returned = list.len() as i64;
            (
                StatusCode::OK,
                Json(json!({
                    "engine": engine,
                    // total/active/inactive describe the whole filtered set,
                    // not this page, so the header stays honest when paged
                    "total": total,
                    "active": active,
                    "inactive": inactive,
                    "returned": returned,
                    "limit": limit,
                    "offset": offset,
                    "q": q.unwrap_or(""),
                    "has_more": offset + returned < total,
                    "promotions": list,
                })),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Database error: {e}") })),
        ),
    }
}

async fn promotion_items(
    State(state): State<SharedState>,
    Query(query): Query<PromoQuery>,
) -> impl IntoResponse {
    let Some(id) = query.id.clone() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing 'id' query parameter (the promotion id from the list)" })),
        );
    };
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing 'id' query parameter (the promotion id from the list)" })),
        );
    }
    let branch = effective_branch(&state, query.branch);
    match db::promotion_items(&*state.pool_arc(), &id, branch).await {
        Ok(items) => (StatusCode::OK, Json(json!(items))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Database error: {e}") })),
        ),
    }
}

async fn effectiveness(
    State(state): State<SharedState>,
    Query(query): Query<PromoQuery>,
) -> impl IntoResponse {
    let from = query.from.clone().unwrap_or_default();
    let to = query.to.clone().unwrap_or_default();
    let branch = effective_branch(&state, query.branch);
    if from.is_empty() || to.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing 'from' and 'to' query parameters (YYYY-MM-DD format)" })),
        );
    }
    match db::promotion_effectiveness(&*state.pool_arc(), &from, &to, branch).await {
        Ok(rows) => (
            StatusCode::OK,
            Json(json!({
                "engine": db::pricing_engine(&*state.pool_arc()).await,
                "specials": rows,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Database error: {e}") })),
        ),
    }
}
