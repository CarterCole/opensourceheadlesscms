//! `GET /api/admin/link-preview?url=` — title, description and image of a web page, for
//! the editor's bookmark card.
//!
//! The server fetches a URL an editor typed, so the webhook SSRF guard applies: http(s)
//! only, no credentials in the URL, every hop (up to 3 redirects) resolved, checked
//! against private ranges and pinned, 5 s timeout, at most 512 KiB read, HTML only.

use axum::{
    extract::{Extension, Query},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

use crate::core::Action;
use crate::schema::SchemaContext;
use crate::webhooks::{resolve_target, validate_url};

const MAX_BYTES: usize = 512 * 1024;
const MAX_REDIRECTS: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
pub struct PreviewParams {
    pub url: String,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct LinkMeta {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub publisher: Option<String>,
    pub icon: Option<String>,
}

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub async fn link_preview_handler(
    Extension(ctx): Extension<SchemaContext>,
    Query(p): Query<PreviewParams>,
) -> Response {
    if !ctx.is_authenticated() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Anyone who can write some content type may preview links for it.
    let config = ctx.config();
    let can_write = config
        .content_types
        .keys()
        .any(|t| ctx.can(Action::Create, t) || ctx.can(Action::Update, t));
    if !can_write {
        return StatusCode::FORBIDDEN.into_response();
    }
    let allow_private = config.server.security.webhook_allow_private_targets;
    match fetch(p.url.trim(), allow_private).await {
        Ok(meta) => (
            [(header::CACHE_CONTROL, "private, max-age=300")],
            Json(meta),
        )
            .into_response(),
        Err(e) => error(StatusCode::UNPROCESSABLE_ENTITY, &e),
    }
}

async fn fetch(raw: &str, allow_private: bool) -> Result<LinkMeta, String> {
    let mut url = validate_url(raw)?;
    for _ in 0..=MAX_REDIRECTS {
        let addr = resolve_target(&url, allow_private).await?;
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("opensourceheadlesscms-link-preview")
            .resolve(url.host_str().unwrap_or_default(), addr)
            .build()
            .map_err(|e| format!("client: {e}"))?;
        let mut resp = client
            .get(url.clone())
            .header(header::ACCEPT, "text/html,application/xhtml+xml")
            .send()
            .await
            .map_err(|e| format!("couldn't fetch the page: {e}"))?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("redirect without a location")?;
            let next = url.join(loc).map_err(|e| format!("bad redirect: {e}"))?;
            url = validate_url(next.as_str())?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("the page answered {}", resp.status()));
        }
        let is_html = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("html"));
        if !is_html {
            return Err("that link isn't a web page".into());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| format!("read: {e}"))? {
            body.extend_from_slice(&chunk);
            if body.len() >= MAX_BYTES {
                body.truncate(MAX_BYTES);
                break;
            }
        }
        let html = String::from_utf8_lossy(&body);
        return Ok(parse_meta(&html, &url));
    }
    Err("too many redirects".into())
}

/// Attributes of one start tag, lowercased names. Tolerant of either quote style.
fn attrs(tag: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let b = tag.as_bytes();
    let mut i = 0;
    // Skip the tag name.
    while i < b.len() && !b[i].is_ascii_whitespace() {
        i += 1;
    }
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' {
            i += 1;
        }
        let name = tag[start..i].to_ascii_lowercase();
        if name.is_empty() {
            break;
        }
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                i += 1;
                let vs = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = tag[vs..i].to_string();
                i += 1;
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = tag[vs..i].to_string();
            }
        }
        out.push((name, decode_entities(&value)));
    }
    out
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // `;` is ASCII, so its byte offset is a char boundary.
        let Some(end) = rest.as_bytes()[..rest.len().min(12)]
            .iter()
            .position(|&b| b == b';')
        else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn clean(s: &str, max: usize) -> Option<String> {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return None;
    }
    Some(s.chars().take(max).collect())
}

/// An http(s) URL, made absolute against the page.
fn absolute(base: &url::Url, href: &str) -> Option<String> {
    let u = base.join(href.trim()).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.to_string())
}

pub fn parse_meta(html: &str, base: &url::Url) -> LinkMeta {
    let lower = html.to_ascii_lowercase();
    // Only the head matters, and it keeps a hostile page from costing much.
    let head_end = lower.find("</head>").unwrap_or(lower.len());
    let mut meta = LinkMeta {
        url: base.to_string(),
        ..Default::default()
    };
    let mut fallback_title = None;
    let mut fallback_desc = None;
    let mut pos = 0;
    while let Some(i) = lower[pos..head_end].find('<') {
        let start = pos + i + 1;
        let Some(len) = lower[start..head_end].find('>') else {
            break;
        };
        let tag = &html[start..start + len];
        let tag_l = &lower[start..start + len];
        pos = start + len;
        if tag_l.starts_with("title") && fallback_title.is_none() {
            if let Some(close) = lower[pos..head_end].find("</title") {
                fallback_title = clean(&decode_entities(&html[pos + 1..pos + close]), 300);
            }
        } else if tag_l.starts_with("meta") {
            let a = attrs(tag);
            let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            let key = get("property")
                .or_else(|| get("name"))
                .unwrap_or("")
                .to_ascii_lowercase();
            let Some(content) = get("content") else {
                continue;
            };
            match key.as_str() {
                "og:title" | "twitter:title" if meta.title.is_none() => {
                    meta.title = clean(content, 300)
                }
                "og:description" | "twitter:description" if meta.description.is_none() => {
                    meta.description = clean(content, 500)
                }
                "description" => fallback_desc = clean(content, 500),
                "og:image" | "twitter:image" if meta.image.is_none() => {
                    meta.image = absolute(base, content)
                }
                "og:site_name" => meta.publisher = clean(content, 100),
                _ => {}
            }
        } else if tag_l.starts_with("link") && meta.icon.is_none() {
            let a = attrs(tag);
            let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            if get("rel").is_some_and(|r| {
                r.to_ascii_lowercase()
                    .split_whitespace()
                    .any(|t| t == "icon")
            }) {
                meta.icon = get("href").and_then(|h| absolute(base, h));
            }
        }
    }
    meta.title = meta.title.or(fallback_title);
    meta.description = meta.description.or(fallback_desc);
    if meta.publisher.is_none() {
        meta.publisher = base
            .host_str()
            .map(|h| h.trim_start_matches("www.").to_string());
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_open_graph_then_falls_back() {
        let base = url::Url::parse("https://www.example.com/post/1").unwrap();
        let html = r#"<!doctype html><html><head>
            <title>Plain &amp; simple</title>
            <meta name="description" content="Fallback">
            <meta property='og:title' content="OG &quot;title&quot;">
            <meta property="og:image" content="/img/cover.jpg">
            <meta property="og:site_name" content="Example">
            <link rel="shortcut icon" href="/favicon.ico">
            </head><body><meta property="og:description" content="in body, ignored"></body></html>"#;
        let m = parse_meta(html, &base);
        assert_eq!(m.title.as_deref(), Some("OG \"title\""));
        assert_eq!(m.description.as_deref(), Some("Fallback"));
        assert_eq!(
            m.image.as_deref(),
            Some("https://www.example.com/img/cover.jpg")
        );
        assert_eq!(m.publisher.as_deref(), Some("Example"));
        assert_eq!(
            m.icon.as_deref(),
            Some("https://www.example.com/favicon.ico")
        );

        // Multi-byte text next to `&` doesn't trip the entity decoder.
        assert_eq!(decode_entities("a & ééééééé; b"), "a & ééééééé; b");
        let m = parse_meta("<title>Only</title>", &base);
        assert_eq!(m.title.as_deref(), Some("Only"));
        assert_eq!(m.publisher.as_deref(), Some("example.com"));
    }

    #[test]
    fn images_must_be_http() {
        let base = url::Url::parse("https://example.com/").unwrap();
        let m = parse_meta(
            r#"<head><meta property="og:image" content="javascript:alert(1)"></head>"#,
            &base,
        );
        assert_eq!(m.image, None);
    }
}
