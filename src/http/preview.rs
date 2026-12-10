//! Draft preview links (Ghost's "preview" button), for headless frontends.
//!
//! An editor asks for a link with the `createPreviewLink` mutation. It holds a signed,
//! expiring token naming one item; `GET /api/v1/preview/{token}` returns that item in any
//! workflow state, with the fields the *public* would see. Frontends route their own
//! preview page to that endpoint (`preview_url` in the content type YAML builds the link).
//!
//! Tokens are signed with a key derived from `jwt_secret`, never the secret itself, so a
//! preview token can never pass as a session token (or the other way round).
use axum::{
    extract::{Extension, Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::CmsError;
use crate::http::rest::{public_denied_fields, strip_denied, RestState};
use crate::schema::SchemaContext;

const TOKEN_TYPE: &str = "preview";
pub const DEFAULT_TTL_HOURS: i64 = 24 * 7;
pub const MAX_TTL_HOURS: i64 = 24 * 30;

#[derive(Debug, Serialize, Deserialize)]
struct PreviewClaims {
    typ: String,
    ct: String,
    id: String,
    exp: i64,
}

fn preview_key(secret: &str) -> Vec<u8> {
    Sha256::digest(format!("cms-preview-link:{secret}").as_bytes()).to_vec()
}

/// Sign a preview token for one item.
pub fn create_token(
    secret: &str,
    content_type: &str,
    id: &str,
    ttl_hours: i64,
) -> Result<(String, DateTime<Utc>), CmsError> {
    let expires = Utc::now() + Duration::hours(ttl_hours.clamp(1, MAX_TTL_HOURS));
    let claims = PreviewClaims {
        typ: TOKEN_TYPE.into(),
        ct: content_type.into(),
        id: id.into(),
        exp: expires.timestamp(),
    };
    let key = EncodingKey::from_secret(&preview_key(secret))
        .map_err(|e| CmsError::Internal(format!("preview key: {e}")))?;
    let token = encode(&Header::new(Algorithm::HS256), &claims, &key)
        .map_err(|e| CmsError::Internal(format!("preview token: {e}")))?;
    Ok((token, expires))
}

/// `(content_type, id)` named by a valid, unexpired preview token.
pub fn verify_token(secret: &str, token: &str) -> Option<(String, String)> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 0;
    validation.set_required_spec_claims(&["exp"]);
    let key = DecodingKey::from_secret(&preview_key(secret)).ok()?;
    let claims = decode::<PreviewClaims>(token, &key, &validation)
        .ok()?
        .claims;
    (claims.typ == TOKEN_TYPE).then_some((claims.ct, claims.id))
}

/// Fill a `preview_url` template.
pub fn render_url(template: &str, token: &str, content_type: &str, id: &str, slug: &str) -> String {
    let enc = |s: &str| urlencoding_encode(s);
    template
        .replace("{token}", &enc(token))
        .replace("{id}", &enc(id))
        .replace("{slug}", &enc(slug))
        .replace("{type}", &enc(content_type))
}

fn urlencoding_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// GET /api/v1/preview/{token} — the item a preview link names, in any state.
pub async fn preview_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(token): Path<String>,
) -> Response {
    let Some((content_type, id)) = verify_token(&ctx.config().server.jwt_secret, &token) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "preview link is invalid or has expired"})),
        )
            .into_response();
    };
    if ctx.config().content_type(&content_type).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match state.store.get(&content_type, &id).await {
        Ok(mut item) => {
            // Show what the public will see once it is published.
            strip_denied(&mut item, &public_denied_fields(&ctx, &content_type));
            let mut resp = Json(item).into_response();
            let h = resp.headers_mut();
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            h.insert("x-robots-tag", HeaderValue::from_static("noindex"));
            resp
        }
        Err(CmsError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!("preview get: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::auth::{decode_jwt, JwtClaims};

    #[test]
    fn round_trip_and_wrong_secret() {
        let (t, _) = create_token("s3cret", "article", "abc", 1).unwrap();
        assert_eq!(
            verify_token("s3cret", &t),
            Some(("article".into(), "abc".into()))
        );
        assert_eq!(verify_token("other", &t), None);
        assert_eq!(verify_token("s3cret", "garbage"), None);
    }

    #[test]
    fn preview_and_session_tokens_never_cross() {
        let (preview, _) = create_token("s3cret", "article", "abc", 1).unwrap();
        assert!(decode_jwt(&preview, "s3cret").is_err());
        let session = crate::http::auth::encode_jwt(
            &JwtClaims {
                sub: "u".into(),
                email: "e".into(),
                roles: vec![],
                exp: Utc::now().timestamp() + 60,
                ep: 0,
            },
            "s3cret",
        )
        .unwrap();
        assert_eq!(verify_token("s3cret", &session), None);
    }

    #[test]
    fn ttl_is_clamped() {
        let (_, exp) = create_token("s", "a", "b", 100_000).unwrap();
        assert!(exp <= Utc::now() + Duration::hours(MAX_TTL_HOURS) + Duration::seconds(5));
    }

    #[test]
    fn url_template_is_filled_and_escaped() {
        assert_eq!(
            render_url(
                "https://x.com/p/{type}/{slug}?t={token}&id={id}",
                "a.b_c",
                "article",
                "1",
                "héllo world"
            ),
            "https://x.com/p/article/h%C3%A9llo%20world?t=a.b_c&id=1"
        );
    }
}
