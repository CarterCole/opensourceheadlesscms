//! Saved snippets: reusable pieces of rich text that editors insert into content.
//!
//! Stored as one internal global (`_cms_snippets`), so they need no migration and work
//! on every database. RBAC resource `snippets`: read lists them, create saves new ones,
//! update renames or replaces, delete removes.

use axum::{
    extract::{Extension, Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::core::{Action, StoredGlobal};
use crate::http::rest::RestState;
use crate::schema::SchemaContext;

pub const STORE_KEY: &str = "_cms_snippets";
const RESOURCE: &str = "snippets";
const MAX_SNIPPETS: usize = 500;
const MAX_HTML: usize = 100 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub html: String,
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Deserialize)]
pub struct SnippetBody {
    pub name: String,
    pub html: String,
}

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn check(ctx: &SchemaContext, action: Action) -> Result<(), StatusCode> {
    if !ctx.is_authenticated() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if !ctx.can(action, RESOURCE) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn load(state: &RestState) -> Result<Vec<Snippet>, StatusCode> {
    match state.store.get_global(STORE_KEY).await {
        Ok(Some(g)) => Ok(serde_json::from_value(g.value).unwrap_or_else(|e| {
            tracing::error!("stored snippets unreadable: {e}");
            vec![]
        })),
        Ok(None) => Ok(vec![]),
        Err(e) => {
            tracing::error!("snippets: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn save(state: &RestState, list: &[Snippet], user: &str) -> Result<(), StatusCode> {
    let stored = StoredGlobal {
        value: json!(list),
        updated_at: Some(Utc::now()),
        updated_by: Some(user.to_string()),
    };
    state
        .store
        .put_global(STORE_KEY, &stored)
        .await
        .map_err(|e| {
            tracing::error!("snippets: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })
}

fn validate(body: &SnippetBody) -> Result<(String, String), &'static str> {
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err("name must be 1-100 characters");
    }
    if body.html.trim().is_empty() || body.html.len() > MAX_HTML {
        return Err("a snippet holds 1 byte to 100 KiB of HTML");
    }
    Ok((name.to_string(), body.html.clone()))
}

/// Names are unique, case ignored, so the insert menu is unambiguous.
fn taken(list: &[Snippet], name: &str, except: Option<&str>) -> bool {
    let name = name.to_lowercase();
    list.iter()
        .any(|s| Some(s.id.as_str()) != except && s.name.to_lowercase() == name)
}

fn no_store(v: serde_json::Value) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(v)).into_response()
}

pub async fn list_snippets_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
) -> Response {
    if let Err(s) = check(&ctx, Action::Read) {
        return s.into_response();
    }
    match load(&state).await {
        Ok(mut list) => {
            list.sort_by_key(|s| s.name.to_lowercase());
            no_store(json!({
                "snippets": list,
                "can_create": ctx.can(Action::Create, RESOURCE),
                "can_delete": ctx.can(Action::Delete, RESOURCE),
            }))
        }
        Err(s) => s.into_response(),
    }
}

pub async fn create_snippet_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Json(body): Json<SnippetBody>,
) -> Response {
    if let Err(s) = check(&ctx, Action::Create) {
        return s.into_response();
    }
    let (name, html) = match validate(&body) {
        Ok(v) => v,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    let user = ctx.user_id.clone().unwrap_or_default();
    let mut list = match load(&state).await {
        Ok(l) => l,
        Err(s) => return s.into_response(),
    };
    if taken(&list, &name, None) {
        return error(
            StatusCode::CONFLICT,
            "a snippet with that name already exists",
        );
    }
    if list.len() >= MAX_SNIPPETS {
        return error(StatusCode::BAD_REQUEST, "too many snippets");
    }
    let snippet = Snippet {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        html,
        created_by: user.clone(),
        updated_at: Utc::now(),
    };
    list.push(snippet.clone());
    if let Err(s) = save(&state, &list, &user).await {
        return s.into_response();
    }
    (StatusCode::CREATED, Json(snippet)).into_response()
}

pub async fn update_snippet_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
    Json(body): Json<SnippetBody>,
) -> Response {
    if let Err(s) = check(&ctx, Action::Update) {
        return s.into_response();
    }
    let (name, html) = match validate(&body) {
        Ok(v) => v,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    let user = ctx.user_id.clone().unwrap_or_default();
    let mut list = match load(&state).await {
        Ok(l) => l,
        Err(s) => return s.into_response(),
    };
    if taken(&list, &name, Some(&id)) {
        return error(
            StatusCode::CONFLICT,
            "a snippet with that name already exists",
        );
    }
    let Some(s) = list.iter_mut().find(|s| s.id == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    s.name = name;
    s.html = html;
    s.updated_at = Utc::now();
    let out = s.clone();
    if let Err(s) = save(&state, &list, &user).await {
        return s.into_response();
    }
    no_store(json!(out))
}

pub async fn delete_snippet_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(s) = check(&ctx, Action::Delete) {
        return s.into_response();
    }
    let user = ctx.user_id.clone().unwrap_or_default();
    let mut list = match load(&state).await {
        Ok(l) => l,
        Err(s) => return s.into_response(),
    };
    let before = list.len();
    list.retain(|s| s.id != id);
    if list.len() == before {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(s) = save(&state, &list, &user).await {
        return s.into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}
