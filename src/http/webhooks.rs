//! Admin API for webhooks: `GET/POST /api/admin/webhooks`, `DELETE /api/admin/webhooks/{id}`,
//! `POST /api/admin/webhooks/{id}/test`. Needs the `webhooks` RBAC resource.
use axum::{
    extract::{Extension, Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use rand_core::{OsRng, RngCore};
use serde::Deserialize;
use serde_json::json;

use crate::core::{Action, CmsError, Webhook};
use crate::http::rest::RestState;
use crate::schema::SchemaContext;
use crate::webhooks::{deliver, valid_pattern, validate_url, Target};

pub const WEBHOOKS_RESOURCE: &str = "webhooks";
const MAX_HOOKS: usize = 100;
const MAX_PATTERNS: usize = 50;

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn check(ctx: &SchemaContext, action: Action) -> Result<(), Box<Response>> {
    if !ctx.is_authenticated() {
        return Err(Box::new(error(StatusCode::UNAUTHORIZED, "sign in first")));
    }
    if !ctx.can(action, WEBHOOKS_RESOURCE) {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "your role can't manage webhooks",
        )));
    }
    Ok(())
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn internal(e: CmsError) -> Response {
    tracing::error!("webhooks: {e}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// GET /api/admin/webhooks — stored hooks (secrets omitted) plus read-only config hooks.
pub async fn list_webhooks_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Read) {
        return *r;
    }
    let hooks = match state.store.list_webhooks().await {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let from_config: Vec<_> = ctx
        .config()
        .server
        .webhooks
        .iter()
        .map(|h| json!({ "url": h.url, "events": h.events, "content_types": h.content_types }))
        .collect();
    no_store(Json(json!({ "webhooks": hooks, "config_webhooks": from_config })).into_response())
}

#[derive(Debug, Deserialize)]
pub struct CreateWebhook {
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    #[serde(default)]
    pub content_types: Vec<String>,
}

/// POST /api/admin/webhooks — the response holds the signing secret; it isn't shown again.
pub async fn create_webhook_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Json(req): Json<CreateWebhook>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Create) {
        return *r;
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return error(StatusCode::BAD_REQUEST, "name must be 1-100 characters");
    }
    if let Err(e) = validate_url(req.url.trim()) {
        return error(StatusCode::BAD_REQUEST, &e);
    }
    if req.events.is_empty() || req.events.len() > MAX_PATTERNS {
        return error(StatusCode::BAD_REQUEST, "give 1-50 event patterns");
    }
    if let Some(bad) = req.events.iter().find(|p| !valid_pattern(p)) {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("bad event pattern '{bad}' (use *, article.*, *.published, article.updated)"),
        );
    }
    if let Some(bad) = req
        .content_types
        .iter()
        .find(|t| ctx.config().content_type(t).is_none())
    {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("unknown content type '{bad}'"),
        );
    }
    // A hook delivers drafts too, so its maker must be able to read every type it reaches.
    let config = ctx.config();
    let reached: Vec<&str> = config
        .content_types
        .keys()
        .map(String::as_str)
        .filter(|t| req.content_types.is_empty() || req.content_types.iter().any(|c| c == t))
        .filter(|t| {
            req.events.iter().any(|p| {
                let ty = p.split_once('.').map_or(p.as_str(), |(ty, _)| ty);
                ty == "*" || ty == *t
            })
        })
        .collect();
    if let Some(t) = reached.iter().find(|t| !ctx.can(Action::Read, t)) {
        return error(
            StatusCode::FORBIDDEN,
            &format!("you can't read '{t}', so a hook can't send it to you; limit content_types"),
        );
    }
    match state.store.list_webhooks().await {
        Ok(h) if h.len() >= MAX_HOOKS => {
            return error(StatusCode::BAD_REQUEST, "too many webhooks");
        }
        Ok(_) => {}
        Err(e) => return internal(e),
    }

    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let hook = Webhook {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        url: req.url.trim().to_string(),
        events: req.events,
        content_types: req.content_types,
        secret: format!("whsec_{}", URL_SAFE_NO_PAD.encode(bytes)),
        active: true,
        created_by: ctx.user_id.clone().unwrap_or_default(),
        created_at: Utc::now(),
        last_status: None,
        last_error: None,
        last_delivered_at: None,
    };
    if let Err(e) = state.store.create_webhook(&hook).await {
        return internal(e);
    }
    let mut body = serde_json::to_value(&hook).unwrap_or_default();
    body["secret"] = json!(hook.secret);
    no_store((StatusCode::CREATED, Json(body)).into_response())
}

/// DELETE /api/admin/webhooks/{id}
pub async fn delete_webhook_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Delete) {
        return *r;
    }
    match state.store.delete_webhook(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(CmsError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => internal(e),
    }
}

/// POST /api/admin/webhooks/{id}/test — send a `ping` now (no retries) and report the result.
pub async fn test_webhook_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Update) {
        return *r;
    }
    let hook = match state.store.list_webhooks().await {
        Ok(h) => match h.into_iter().find(|h| h.id == id) {
            Some(h) => h,
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        Err(e) => return internal(e),
    };
    let target = Target::from(&hook);
    let payload = json!({
        "event": "ping",
        "webhook_id": hook.id,
        "triggered_at": Utc::now().to_rfc3339(),
    });
    let allow_private = ctx.config().server.security.webhook_allow_private_targets;
    let result = deliver(&target, "ping", &payload, allow_private, &[]).await;
    let _ = state
        .store
        .record_webhook_delivery(
            &hook.id,
            result.status.map(i32::from),
            result.error.as_deref(),
        )
        .await;
    no_store(
        Json(json!({ "ok": result.ok(), "status": result.status, "error": result.error }))
            .into_response(),
    )
}
