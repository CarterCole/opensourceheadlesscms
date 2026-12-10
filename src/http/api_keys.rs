//! API keys ("integrations"): long-lived credentials for frontends, build steps and scripts.
//!
//! Two kinds, after Ghost's Content and Admin API keys:
//!
//! * **content** (`cms_c_…`): read-only. Grants exactly what an anonymous caller gets
//!   (published content, public globals). Safe to ship in a browser bundle. When
//!   `[security] require_content_key = true`, the public read API needs one.
//! * **admin** (`cms_a_…`): acts as the user who made it, limited to the roles chosen when
//!   it was made. Each request uses the roles the key lists that its owner *still* holds,
//!   so taking a role away from a user also takes it away from their keys.
//!
//! Only a SHA-256 hash of a key is stored; the key itself is shown once, when it is made.
//! Keys are sent as `Authorization: Bearer <key>`; content keys may also be sent as
//! `?key=<key>` (admin keys never: URLs end up in logs).
use axum::{
    extract::{Extension, Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{Duration, Utc};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::{Action, ApiTokenInfo, CmsError};
use crate::http::rest::RestState;
use crate::schema::SchemaContext;

/// RBAC resource for making API keys (`permissions: { api_keys: { create: true } }`).
pub const API_KEYS_RESOURCE: &str = "api_keys";

const CONTENT_PREFIX: &str = "cms_c_";
const ADMIN_PREFIX: &str = "cms_a_";
const SCOPE_CONTENT: &str = "content";
const SCOPE_ADMIN: &str = "admin";
const ROLE_SCOPE_PREFIX: &str = "role:";
const MAX_NAME_LEN: usize = 100;
const MAX_KEYS_PER_USER: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyKind {
    Content,
    Admin,
}

/// What a presented key resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyIdentity {
    /// A content key: read-only, anonymous-equivalent access.
    Content,
    /// An admin key: act as `user_id` with `roles`.
    Admin { user_id: String, roles: Vec<String> },
}

/// Whether a bearer value looks like one of our API keys (as opposed to a session JWT).
pub fn is_api_key(token: &str) -> bool {
    token.starts_with(CONTENT_PREFIX) || token.starts_with(ADMIN_PREFIX)
}

pub fn is_content_key(token: &str) -> bool {
    token.starts_with(CONTENT_PREFIX)
}

pub fn hash_key(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn generate_key(kind: KeyKind) -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let prefix = match kind {
        KeyKind::Content => CONTENT_PREFIX,
        KeyKind::Admin => ADMIN_PREFIX,
    };
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn kind_of(scopes: &[String]) -> KeyKind {
    if scopes.iter().any(|s| s == SCOPE_ADMIN) {
        KeyKind::Admin
    } else {
        KeyKind::Content
    }
}

fn key_roles(scopes: &[String]) -> Vec<String> {
    scopes
        .iter()
        .filter_map(|s| s.strip_prefix(ROLE_SCOPE_PREFIX))
        .map(str::to_string)
        .collect()
}

/// Resolve a presented key. `None` = unknown, expired, or its owner is gone.
pub async fn authenticate_key(
    store: &dyn crate::core::ContentStore,
    key: &str,
) -> Option<KeyIdentity> {
    if !is_api_key(key) {
        return None;
    }
    let hash = hash_key(key);
    let (user, scopes) = store.get_user_by_token_hash(&hash).await.ok()?;
    // The prefix must agree with what was stored, so a content key can't be relabelled.
    let kind = kind_of(&scopes);
    if (kind == KeyKind::Admin) != key.starts_with(ADMIN_PREFIX) {
        return None;
    }
    match kind {
        KeyKind::Content => Some(KeyIdentity::Content),
        KeyKind::Admin => {
            // Re-read roles: the owner's current roles cap what the key can do.
            let (current, _) = store.get_auth_state(&user.id).await.ok()?;
            let roles: Vec<String> = key_roles(&scopes)
                .into_iter()
                .filter(|r| current.contains(r))
                .collect();
            // Every role the key was made for has since been taken away: the key is dead.
            if roles.is_empty() {
                return None;
            }
            Some(KeyIdentity::Admin {
                user_id: user.id,
                roles,
            })
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateKeyRequest {
    pub name: String,
    pub kind: KeyKind,
    /// Admin keys: the roles the key may use, a subset of the caller's. Default: all of them.
    #[serde(default)]
    pub roles: Option<Vec<String>>,
    /// Lifetime in days; absent = never expires.
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct ApiKeyView {
    pub id: String,
    pub name: String,
    pub kind: KeyKind,
    pub roles: Vec<String>,
    pub expires_at: Option<String>,
    pub last_used: Option<String>,
    pub created_at: String,
}

impl From<ApiTokenInfo> for ApiKeyView {
    fn from(t: ApiTokenInfo) -> Self {
        Self {
            kind: kind_of(&t.scopes),
            roles: key_roles(&t.scopes),
            id: t.id,
            name: t.name,
            expires_at: t.expires_at.map(|d| d.to_rfc3339()),
            last_used: t.last_used.map(|d| d.to_rfc3339()),
            created_at: t.created_at.to_rfc3339(),
        }
    }
}

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Keys are made and managed with a signed-in session only: an admin key can't mint more keys.
fn session_user(ctx: &SchemaContext) -> Result<&str, (StatusCode, &'static str)> {
    match (ctx.user_id.as_deref(), ctx.via_api_key) {
        (Some(id), false) => Ok(id),
        (Some(_), true) => Err((
            StatusCode::FORBIDDEN,
            "API keys can't manage API keys; sign in instead",
        )),
        (None, _) => Err((StatusCode::UNAUTHORIZED, "sign in first")),
    }
}

/// GET /api/admin/api-keys — the caller's own keys (never the secrets).
pub async fn list_keys_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
) -> Response {
    let user_id = match session_user(&ctx) {
        Ok(id) => id,
        Err((status, msg)) => return error(status, msg),
    };
    match state.store.list_api_tokens(user_id).await {
        Ok(keys) => no_store(
            Json(serde_json::json!({
                "keys": keys.into_iter().map(ApiKeyView::from).collect::<Vec<_>>()
            }))
            .into_response(),
        ),
        Err(e) => {
            tracing::error!("list_api_tokens: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// POST /api/admin/api-keys — make a key. The response is the only time the key is shown.
pub async fn create_key_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Json(req): Json<CreateKeyRequest>,
) -> Response {
    let user_id = match session_user(&ctx) {
        Ok(id) => id.to_string(),
        Err((status, msg)) => return error(status, msg),
    };
    if !ctx.can(Action::Create, API_KEYS_RESOURCE) {
        return error(StatusCode::FORBIDDEN, "your role can't make API keys");
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
        return error(StatusCode::BAD_REQUEST, "name must be 1-100 characters");
    }
    match state.store.list_api_tokens(&user_id).await {
        Ok(existing) if existing.len() >= MAX_KEYS_PER_USER => {
            return error(
                StatusCode::BAD_REQUEST,
                "too many API keys; revoke some first",
            );
        }
        Ok(_) => {}
        Err(e) => {
            tracing::error!("list_api_tokens: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    let scopes = match req.kind {
        KeyKind::Content => {
            if req.roles.as_ref().is_some_and(|r| !r.is_empty()) {
                return error(StatusCode::BAD_REQUEST, "content keys don't take roles");
            }
            vec![SCOPE_CONTENT.to_string()]
        }
        KeyKind::Admin => {
            let roles = req.roles.clone().unwrap_or_else(|| ctx.user_roles.clone());
            if roles.is_empty() {
                return error(
                    StatusCode::BAD_REQUEST,
                    "an admin key needs at least one role",
                );
            }
            if let Some(bad) = roles.iter().find(|r| !ctx.user_roles.contains(r)) {
                return error(
                    StatusCode::FORBIDDEN,
                    &format!("you don't hold the role '{bad}'"),
                );
            }
            let mut scopes = vec![SCOPE_ADMIN.to_string()];
            scopes.extend(roles.iter().map(|r| format!("{ROLE_SCOPE_PREFIX}{r}")));
            scopes
        }
    };
    // Leave `expires_in_days` out for a key that never expires; 0 is a mistake, not "never".
    if req.expires_in_days == Some(0) {
        return error(
            StatusCode::BAD_REQUEST,
            "expires_in_days must be at least 1 (leave it out for no expiry)",
        );
    }
    let expires_at = req
        .expires_in_days
        .map(|d| Utc::now() + Duration::days(i64::from(d.min(3650))));

    let key = generate_key(req.kind);
    let id = match state
        .store
        .create_api_token(name, &user_id, &hash_key(&key), scopes.clone(), expires_at)
        .await
    {
        Ok(id) => id,
        Err(e) => {
            tracing::error!("create_api_token: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let resp = (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "id": id,
            "name": name,
            "kind": req.kind,
            "roles": key_roles(&scopes),
            "expires_at": expires_at.map(|d| d.to_rfc3339()),
            "key": key,
        })),
    )
        .into_response();
    no_store(resp)
}

/// DELETE /api/admin/api-keys/{id} — revoke one of the caller's keys.
pub async fn revoke_key_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
) -> Response {
    let user_id = match session_user(&ctx) {
        Ok(id) => id,
        Err((status, msg)) => return error(status, msg),
    };
    match state.store.revoke_api_token(&id, user_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(CmsError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!("revoke_api_token: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_have_kind_prefix_and_entropy() {
        let c = generate_key(KeyKind::Content);
        let a = generate_key(KeyKind::Admin);
        assert!(c.starts_with(CONTENT_PREFIX) && is_content_key(&c));
        assert!(a.starts_with(ADMIN_PREFIX) && !is_content_key(&a));
        assert!(is_api_key(&c) && is_api_key(&a));
        assert_eq!(c.len(), CONTENT_PREFIX.len() + 43);
        assert_ne!(generate_key(KeyKind::Content), c);
        assert!(!is_api_key("eyJhbGciOiJIUzI1NiJ9.x.y"));
    }

    #[test]
    fn hash_is_stable_hex_sha256() {
        assert_eq!(
            hash_key("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn scopes_round_trip() {
        let scopes = vec!["admin".into(), "role:editor".into(), "role:x".into()];
        assert_eq!(kind_of(&scopes), KeyKind::Admin);
        assert_eq!(key_roles(&scopes), vec!["editor", "x"]);
        assert_eq!(kind_of(&["content".into()]), KeyKind::Content);
    }
}
