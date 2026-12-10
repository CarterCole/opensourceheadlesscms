//! `/sitemap.xml` and `/rss/{type}`: published content for search engines and feed readers.
//!
//! A content type takes part when its `seo.url` pattern is set and `[site] url` gives the
//! public origin. Only published items are listed, with the same field restrictions as
//! the anonymous Content API.

use axum::{
    extract::{Extension, Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Datelike, Utc};
use std::fmt::Write as _;

use super::rest::{public_denied_fields, strip_denied, RestState};
use crate::config::{CmsConfig, ContentTypeConfig};
use crate::core::{ContentItem, FieldValue, ListQuery, Pagination};
use crate::schema::SchemaContext;

/// The sitemap protocol's limit for one file.
const SITEMAP_MAX: usize = 50_000;
/// Items scanned per type when building a feed, before sorting by date.
const FEED_SCAN_MAX: usize = 1_000;

/// Escape text for XML element content and attribute values.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters other than tab/newline/CR are not allowed in XML 1.0.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn text(item: &ContentItem, name: &str) -> Option<String> {
    match item.fields.get(name)? {
        FieldValue::Text(s) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn truthy(item: &ContentItem, name: &str) -> bool {
    matches!(item.fields.get(name), Some(FieldValue::Bool(true)))
}

/// Percent-encode a value for one URL path segment (unreserved characters pass).
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Fill a `seo.url` pattern for an item and join it to the site origin.
/// `None` if a placeholder has no value or there is no origin for a relative pattern.
pub fn item_url(pattern: &str, site_url: Option<&str>, item: &ContentItem) -> Option<String> {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('}')? + start;
        let key = &rest[start + 1..end];
        let value = match key {
            "id" => item.id.clone(),
            "year" => format!("{:04}", item.created_at.year()),
            "month" => format!("{:02}", item.created_at.month()),
            "day" => format!("{:02}", item.created_at.day()),
            other => text(item, other)?,
        };
        out.push_str(&encode_segment(&value));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    if out.starts_with("https://") || out.starts_with("http://") {
        return Some(out);
    }
    let origin = site_url?.trim_end_matches('/');
    if out.starts_with('/') {
        Some(format!("{origin}{out}"))
    } else {
        Some(format!("{origin}/{out}"))
    }
}

/// Every published item of a type, field-restricted for anonymous readers, up to `max`.
async fn published(
    state: &RestState,
    ctx: &SchemaContext,
    content_type: &str,
    max: usize,
) -> Result<Vec<ContentItem>, StatusCode> {
    // Output is publicly cached, so always the anonymous view, whoever asks.
    let denied = public_denied_fields(ctx, content_type);
    let mut out = vec![];
    let mut page = 1;
    loop {
        let q = ListQuery {
            status: Some("published".into()),
            pagination: Some(Pagination {
                page,
                per_page: 100,
            }),
            ..Default::default()
        };
        let res = state.store.list(content_type, q).await.map_err(|e| {
            tracing::error!("seo list {content_type}: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        let n = res.items.len();
        for mut item in res.items {
            strip_denied(&mut item, &denied);
            out.push(item);
        }
        if n < 100 || out.len() >= max {
            break;
        }
        page += 1;
    }
    out.truncate(max);
    Ok(out)
}

/// Rendered sitemap and feed parts live five minutes, or until their type changes.
const PART_TTL: std::time::Duration = std::time::Duration::from_secs(300);

async fn cached_part(state: &RestState, key: &str) -> Option<(String, usize)> {
    state.cache.get(key).await?.to_json().ok()
}

async fn store_part(state: &RestState, key: &str, part: &str, n: usize) {
    if let Ok(v) = crate::core::CachedValue::from_json(&(part, n)) {
        state.cache.set(key, v, PART_TTL).await;
    }
}

fn types_with_urls(config: &CmsConfig) -> Vec<&ContentTypeConfig> {
    let mut types: Vec<_> = config
        .content_types
        .values()
        .filter(|ct| ct.seo.url.is_some())
        .collect();
    types.sort_by(|a, b| a.name.cmp(&b.name));
    types
}

fn xml_response(content_type: &'static str, body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        body,
    )
        .into_response()
}

/// Whether an item should be left out of the sitemap: hidden from search engines, or
/// canonical elsewhere.
fn skip_in_sitemap(item: &ContentItem, url: &str) -> bool {
    if truthy(item, "noindex") {
        return true;
    }
    matches!(text(item, "canonical_url"), Some(c) if c.trim() != url)
}

#[utoipa::path(
    get,
    path = "/sitemap.xml",
    responses(
        (status = 200, description = "Sitemap of published items with a public URL", content_type = "application/xml"),
        (status = 404, description = "No `[site] url` configured, or no type has `seo.url`"),
    ),
    tag = "Content"
)]
pub async fn sitemap_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
) -> Response {
    let config = ctx.config();
    let site = config.server.site.url.as_deref();
    let types: Vec<_> = types_with_urls(config)
        .into_iter()
        .filter(|ct| ct.seo.sitemap)
        .collect();
    if types.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let mut body = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    let mut count = 0;
    for ct in types {
        // Each type's part is cached under the type's prefix, so any change to the type
        // (which invalidates that prefix) rebuilds it.
        let key = format!("{}:seo:sitemap", ct.name);
        let (part, n) = match cached_part(&state, &key).await {
            Some(hit) => hit,
            None => {
                let pattern = ct.seo.url.as_deref().unwrap_or_default();
                let items = match published(&state, &ctx, &ct.name, SITEMAP_MAX).await {
                    Ok(items) => items,
                    Err(s) => return s.into_response(),
                };
                let mut part = String::new();
                let mut n = 0usize;
                for item in items {
                    let Some(url) = item_url(pattern, site, &item) else {
                        continue;
                    };
                    if skip_in_sitemap(&item, &url) {
                        continue;
                    }
                    let _ = writeln!(
                        part,
                        "  <url><loc>{}</loc><lastmod>{}</lastmod></url>",
                        xml_escape(&url),
                        item.updated_at.format("%Y-%m-%dT%H:%M:%SZ")
                    );
                    n += 1;
                }
                store_part(&state, &key, &part, n).await;
                (part, n)
            }
        };
        if count + n > SITEMAP_MAX {
            // Keep whole <url> lines up to the protocol's limit.
            for line in part.lines().take(SITEMAP_MAX - count) {
                body.push_str(line);
                body.push('\n');
            }
            break;
        }
        body.push_str(&part);
        count += n;
    }
    body.push_str("</urlset>\n");
    xml_response("application/xml; charset=utf-8", body)
}

/// Publication date: a `published_at` date field if the type has one, else creation.
fn pub_date(item: &ContentItem) -> DateTime<Utc> {
    match item.fields.get("published_at") {
        Some(FieldValue::Date(d)) => *d,
        Some(FieldValue::Text(s)) => DateTime::parse_from_rfc3339(s)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(item.created_at),
        _ => item.created_at,
    }
}

const SUMMARY_FIELDS: &[&str] = &[
    "meta_description",
    "excerpt",
    "summary",
    "description",
    "seo_description",
];

#[utoipa::path(
    get,
    path = "/rss/{type}",
    params(("type" = String, Path, description = "Content type with `seo.feed: true`")),
    responses(
        (status = 200, description = "RSS 2.0 feed of the newest published items", content_type = "application/rss+xml"),
        (status = 404, description = "Unknown type, or feed not enabled"),
    ),
    tag = "Content"
)]
pub async fn rss_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(content_type): Path<String>,
) -> Response {
    let config = ctx.config();
    let content_type = content_type
        .strip_suffix(".xml")
        .unwrap_or(&content_type)
        .to_string();
    let Some(ct) = config.content_type(&content_type) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (Some(pattern), true) = (ct.seo.url.as_deref(), ct.seo.feed) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let site = config.server.site.url.as_deref();
    let key = format!("{content_type}:seo:rss");
    if let Some((body, _)) = cached_part(&state, &key).await {
        return xml_response("application/rss+xml; charset=utf-8", body);
    }
    let mut items = match published(&state, &ctx, &content_type, FEED_SCAN_MAX).await {
        Ok(items) => items,
        Err(s) => return s.into_response(),
    };
    items.sort_by_key(|i| std::cmp::Reverse(pub_date(i)));
    items.truncate(ct.seo.feed_limit.clamp(1, 100) as usize);

    let site_title = config.server.site.title.as_deref().unwrap_or("CMS");
    let title = format!("{site_title}: {}", ct.display_label());
    let link = site.unwrap_or("");
    let mut body = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:media=\"http://search.yahoo.com/mrss/\">\n<channel>\n",
    );
    let _ = writeln!(body, "  <title>{}</title>", xml_escape(&title));
    let _ = writeln!(body, "  <link>{}</link>", xml_escape(link));
    let _ = writeln!(
        body,
        "  <description>{}</description>",
        xml_escape(config.server.site.description.as_deref().unwrap_or(&title))
    );
    if let Some(lang) = &config.server.site.language {
        let _ = writeln!(body, "  <language>{}</language>", xml_escape(lang));
    }
    if let Some(first) = items.first() {
        let _ = writeln!(
            body,
            "  <lastBuildDate>{}</lastBuildDate>",
            pub_date(first).to_rfc2822()
        );
    }
    body.push_str("  <generator>opensourceheadlesscms</generator>\n");

    for item in &items {
        let Some(url) = item_url(pattern, site, item) else {
            continue;
        };
        let item_title = text(item, "title")
            .or_else(|| text(item, "meta_title"))
            .unwrap_or_else(|| item.id.clone());
        body.push_str("  <item>\n");
        let _ = writeln!(body, "    <title>{}</title>", xml_escape(&item_title));
        let _ = writeln!(body, "    <link>{}</link>", xml_escape(&url));
        let _ = writeln!(
            body,
            "    <guid isPermaLink=\"false\">{}</guid>",
            xml_escape(&item.id)
        );
        let _ = writeln!(
            body,
            "    <pubDate>{}</pubDate>",
            pub_date(item).to_rfc2822()
        );
        if let Some(summary) = SUMMARY_FIELDS.iter().find_map(|f| text(item, f)) {
            let _ = writeln!(
                body,
                "    <description>{}</description>",
                xml_escape(&summary)
            );
        }
        if let Some(FieldValue::List(tags)) = item.fields.get("tags") {
            for tag in tags {
                if let FieldValue::Text(t) = tag {
                    let _ = writeln!(body, "    <category>{}</category>", xml_escape(t));
                }
            }
        }
        if let Some(img) = text(item, "og_image") {
            let img = item_url(&img, site, item).unwrap_or(img);
            let _ = writeln!(
                body,
                "    <media:content url=\"{}\" medium=\"image\"/>",
                xml_escape(&img)
            );
        }
        body.push_str("  </item>\n");
    }
    body.push_str("</channel>\n</rss>\n");
    store_part(&state, &key, &body, items.len()).await;
    xml_response("application/rss+xml; charset=utf-8", body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn item(fields: &[(&str, FieldValue)]) -> ContentItem {
        ContentItem {
            id: "abc".into(),
            content_type: "article".into(),
            status: "published".into(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect::<HashMap<_, _>>(),
            version: 1,
            created_at: "2026-03-04T05:06:07Z".parse().unwrap(),
            updated_at: "2026-03-04T05:06:07Z".parse().unwrap(),
            created_by: String::new(),
            updated_by: String::new(),
            scheduled_at: None,
        }
    }

    #[test]
    fn fills_url_patterns() {
        let i = item(&[("slug", FieldValue::Text("hello world".into()))]);
        assert_eq!(
            item_url("/blog/{year}/{month}/{slug}/", Some("https://ex.com/"), &i).unwrap(),
            "https://ex.com/blog/2026/03/hello%20world/"
        );
        assert_eq!(
            item_url("https://other.org/p/{id}", None, &i).unwrap(),
            "https://other.org/p/abc"
        );
        // Missing placeholder value or origin: no URL.
        assert!(item_url("/t/{missing}", Some("https://ex.com"), &i).is_none());
        assert!(item_url("/blog/{slug}", None, &i).is_none());
        // A slug can't escape its segment.
        let evil = item(&[("slug", FieldValue::Text("../../admin?x=<y>".into()))]);
        assert_eq!(
            item_url("/blog/{slug}", Some("https://ex.com"), &evil).unwrap(),
            "https://ex.com/blog/..%2F..%2Fadmin%3Fx%3D%3Cy%3E"
        );
    }

    #[test]
    fn escapes_xml() {
        assert_eq!(
            xml_escape("a & <b> \"c\" 'd'\u{1}"),
            "a &amp; &lt;b&gt; &quot;c&quot; &apos;d&apos;"
        );
    }

    #[test]
    fn sitemap_skips_noindex_and_foreign_canonicals() {
        let url = "https://ex.com/blog/x";
        assert!(!skip_in_sitemap(&item(&[]), url));
        assert!(skip_in_sitemap(
            &item(&[("noindex", FieldValue::Bool(true))]),
            url
        ));
        assert!(skip_in_sitemap(
            &item(&[(
                "canonical_url",
                FieldValue::Text("https://medium.com/x".into())
            )]),
            url
        ));
        assert!(!skip_in_sitemap(
            &item(&[("canonical_url", FieldValue::Text(url.into()))]),
            url
        ));
    }
}
