use crate::schema::SchemaContext;
use axum::{
    extract::{Request, State},
    http::{
        header::{AUTHORIZATION, COOKIE, HOST, ORIGIN},
        HeaderMap,
    },
    middleware::Next,
    response::Response,
};

use crate::http::api_keys::{authenticate_key, hash_key, is_api_key, is_content_key, KeyIdentity};
use crate::http::auth::{authenticate_token, SESSION_COOKIE};
use axum::{http::StatusCode, response::IntoResponse};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often a key's `last_used` is written at most (it would otherwise be a write per request).
const TOUCH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct AuthMiddlewareState {
    pub jwt_secret: String,
    pub ctx_template: SchemaContext,
    /// Extra origins (from `cors_allowed_origins`) trusted to send cookie-authenticated
    /// requests in addition to the server's own origin.
    pub trusted_origins: Vec<String>,
    /// `[security] require_content_key`: the public read API needs a key or a signed-in caller.
    pub require_content_key: bool,
    /// key hash → when its `last_used` was last written.
    pub key_touches: Arc<Mutex<HashMap<String, Instant>>>,
}

impl AuthMiddlewareState {
    fn touch_key(&self, key: &str) {
        let hash = hash_key(key);
        let now = Instant::now();
        {
            let Ok(mut seen) = self.key_touches.lock() else {
                return;
            };
            if seen
                .get(&hash)
                .is_some_and(|t| now.duration_since(*t) < TOUCH_INTERVAL)
            {
                return;
            }
            if seen.len() > 10_000 {
                seen.retain(|_, t| now.duration_since(*t) < TOUCH_INTERVAL);
            }
            seen.insert(hash.clone(), now);
        }
        let store = self.ctx_template.store.clone();
        tokio::spawn(async move {
            if let Err(e) = store.touch_api_token(&hash).await {
                tracing::warn!("touch_api_token: {e}");
            }
        });
    }
}

/// `?key=…` on the query string (content keys only).
fn query_key(query: Option<&str>) -> Option<String> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == "key")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

fn unauthorized(msg: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// Pull the session cookie out of the request headers.
fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_string())
        .filter(|v| !v.is_empty())
}

/// Cookies are sent automatically by browsers, so a cookie-authenticated request must come
/// from our own origin (or an explicitly trusted one). `SameSite=Strict` already blocks
/// cross-site sends; this is defence in depth, and also covers cross-site WebSocket
/// hijacking. Requests with no `Origin` header (same-origin GETs, non-browser clients) pass.
fn origin_allowed(headers: &HeaderMap, trusted: &[String]) -> bool {
    let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) else {
        return !headers.contains_key(ORIGIN);
    };
    if trusted.iter().any(|t| t == origin) {
        return true;
    }
    let origin_host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    matches!((origin_host, host), (Some(o), Some(h)) if o.eq_ignore_ascii_case(h))
}

/// Session auth middleware — attaches a `SchemaContext` carrying the caller's identity to
/// the request. Credentials: `Authorization: Bearer <jwt>` (API clients) or the HttpOnly
/// session cookie (browser admin UI). Public routes still proceed with no user attached.
pub async fn jwt_auth_middleware(
    State(state): State<AuthMiddlewareState>,
    mut request: Request,
    next: Next,
) -> Response {
    let mut ctx = state.ctx_template.clone();

    let bearer = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);

    // API keys: `Authorization: Bearer cms_…`, or `?key=cms_c_…` for content keys.
    // A `?key=` only counts when the caller sent no other credential, so a signed-in
    // request that also carries a key isn't quietly downgraded to anonymous.
    let other_credential = bearer.is_some() || cookie_token(request.headers()).is_some();
    let api_key = match (&bearer, query_key(request.uri().query())) {
        (Some(b), _) if is_api_key(b) => Some(b.clone()),
        (_, Some(q)) if is_content_key(&q) && !other_credential => Some(q),
        (_, Some(q)) if is_api_key(&q) && !is_content_key(&q) => {
            return unauthorized("admin API keys must be sent in the Authorization header")
        }
        _ => None,
    };
    let mut has_content_key = false;
    if let Some(key) = api_key {
        match authenticate_key(state.ctx_template.store.as_ref(), &key).await {
            Some(KeyIdentity::Content) => has_content_key = true,
            Some(KeyIdentity::Admin { user_id, roles }) => {
                ctx = ctx.with_user(user_id, roles);
                ctx.via_api_key = true;
            }
            // A wrong key is a configuration mistake worth surfacing, not a silent anonymous read.
            None => return unauthorized("invalid or expired API key"),
        }
        state.touch_key(&key);
        if state.require_content_key
            && needs_content_key(request.uri().path())
            && !has_content_key
            && !ctx.is_authenticated()
        {
            return unauthorized("a content API key is required");
        }
        request.extensions_mut().insert(ctx);
        return keyed_response(&state, next.run(request).await);
    }

    let token = match bearer {
        Some(t) => Some(t),
        None if origin_allowed(request.headers(), &state.trusted_origins) => {
            cookie_token(request.headers())
        }
        None => None,
    };

    if let Some(token) = token {
        if let Some((user_id, roles)) =
            authenticate_token(state.ctx_template.store.as_ref(), &state.jwt_secret, &token).await
        {
            ctx = ctx.with_user(user_id, roles);
        }
    }

    if state.require_content_key
        && needs_content_key(request.uri().path())
        && !ctx.is_authenticated()
    {
        return unauthorized("a content API key is required");
    }

    request.extensions_mut().insert(ctx);
    keyed_response(&state, next.run(request).await)
}

/// Paths that `require_content_key` covers. A preview link's signed token is its own
/// credential, so previews stay open to whoever holds the link.
fn needs_content_key(path: &str) -> bool {
    path.starts_with("/api/v1/") && !path.starts_with("/api/v1/preview/")
}

/// With `require_content_key`, a response to a keyed request must not be stored by a
/// shared cache and replayed to callers without a key.
fn keyed_response(state: &AuthMiddlewareState, mut resp: Response) -> Response {
    if state.require_content_key {
        let public = resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("public"));
        if public {
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("private, max-age=60"),
            );
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_static(v));
        }
        h
    }

    #[test]
    fn reads_key_from_query() {
        assert_eq!(
            query_key(Some("a=1&key=cms_c_x")).as_deref(),
            Some("cms_c_x")
        );
        assert_eq!(query_key(Some("key=")), None);
        assert_eq!(query_key(Some("keys=1")), None);
        assert_eq!(query_key(None), None);
    }

    #[test]
    fn parses_session_cookie_among_others() {
        let h = headers(&[("cookie", "a=1; cms_session=tok.en; b=2")]);
        assert_eq!(cookie_token(&h).as_deref(), Some("tok.en"));
        assert_eq!(cookie_token(&headers(&[("cookie", "a=1")])), None);
        assert_eq!(cookie_token(&headers(&[("cookie", "cms_session=")])), None);
    }

    #[test]
    fn origin_must_match_host_or_be_trusted() {
        let same = headers(&[
            ("origin", "https://cms.example.com"),
            ("host", "cms.example.com"),
        ]);
        assert!(origin_allowed(&same, &[]));

        let cross = headers(&[
            ("origin", "https://evil.example"),
            ("host", "cms.example.com"),
        ]);
        assert!(!origin_allowed(&cross, &[]));
        assert!(origin_allowed(
            &cross,
            &["https://evil.example".to_string()]
        ));

        let null = headers(&[("origin", "null"), ("host", "cms.example.com")]);
        assert!(!origin_allowed(&null, &[]));

        let none = headers(&[("host", "cms.example.com")]);
        assert!(origin_allowed(&none, &[]));
    }
}
