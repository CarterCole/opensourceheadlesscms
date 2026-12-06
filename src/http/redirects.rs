//! HTTP endpoints for redirect rules: see [`crate::redirects`].

use axum::{
    extract::{Extension, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use crate::core::{Action, StoredGlobal};
use crate::http::rest::RestState;
use crate::redirects::{self, Redirect, STORE_KEY};
use crate::schema::SchemaContext;

const RESOURCE: &str = "redirects";

async fn load(state: &RestState) -> Result<(Vec<Redirect>, Option<StoredGlobal>), StatusCode> {
    match state.store.get_global(STORE_KEY).await {
        Ok(Some(g)) => {
            let rules = serde_json::from_value(g.value.clone()).unwrap_or_else(|e| {
                tracing::error!("stored redirects unreadable: {e}");
                vec![]
            });
            Ok((rules, Some(g)))
        }
        Ok(None) => Ok((vec![], None)),
        Err(e) => {
            tracing::error!("redirects: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/redirects",
    responses((status = 200, description = "All redirect rules, for a frontend to apply")),
    tag = "Content"
)]
pub async fn list_redirects_handler(State(state): State<RestState>) -> Response {
    match load(&state).await {
        Ok((rules, _)) => (
            [(header::CACHE_CONTROL, "public, max-age=60")],
            Json(json!({ "redirects": rules })),
        )
            .into_response(),
        Err(s) => s.into_response(),
    }
}

#[derive(Deserialize)]
pub struct ResolveParams {
    pub path: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/redirects/resolve",
    params(("path" = String, Query, description = "Request path, optionally with a query string")),
    responses(
        (status = 200, description = "`{to, status}` for the matching rule"),
        (status = 404, description = "No rule matches"),
    ),
    tag = "Content"
)]
pub async fn resolve_redirect_handler(
    State(state): State<RestState>,
    Query(p): Query<ResolveParams>,
) -> Response {
    let (rules, _) = match load(&state).await {
        Ok(v) => v,
        Err(s) => return s.into_response(),
    };
    match redirects::resolve(&rules, &p.path) {
        Some((to, permanent)) => (
            [(header::CACHE_CONTROL, "public, max-age=60")],
            Json(json!({ "to": to, "status": if permanent { 301 } else { 302 } })),
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "public, max-age=60")],
            Json(json!({ "error": "no redirect" })),
        )
            .into_response(),
    }
}

fn admin_json(rules: &[Redirect], meta: Option<&StoredGlobal>) -> serde_json::Value {
    json!({
        "redirects": rules,
        "updated_at": meta.and_then(|m| m.updated_at),
        "updated_by": meta.and_then(|m| m.updated_by.clone()),
    })
}

pub async fn admin_get_redirects_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
) -> Response {
    if !ctx.is_authenticated() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !ctx.can(Action::Read, RESOURCE) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match load(&state).await {
        Ok((rules, meta)) => {
            let mut body = admin_json(&rules, meta.as_ref());
            body["can_edit"] = json!(ctx.can(Action::Update, RESOURCE));
            ([(header::CACHE_CONTROL, "private, no-store")], Json(body)).into_response()
        }
        Err(s) => s.into_response(),
    }
}

#[derive(Deserialize)]
pub struct PutRedirects {
    pub redirects: Vec<Redirect>,
}

pub async fn admin_put_redirects_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Json(body): Json<PutRedirects>,
) -> Response {
    let Some(user_id) = ctx.user_id.clone() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !ctx.can(Action::Update, RESOURCE) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let rules = redirects::clean(body.redirects);
    if let Err(errors) = redirects::validate(&rules) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "some redirects are invalid", "errors": errors })),
        )
            .into_response();
    }
    let stored = StoredGlobal {
        value: json!(rules),
        updated_at: Some(Utc::now()),
        updated_by: Some(user_id),
    };
    if let Err(e) = state.store.put_global(STORE_KEY, &stored).await {
        tracing::error!("redirects: {e}");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let mut out = admin_json(&rules, Some(&stored));
    out["can_edit"] = json!(true);
    ([(header::CACHE_CONTROL, "private, no-store")], Json(out)).into_response()
}
