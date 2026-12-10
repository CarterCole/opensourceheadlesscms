//! Outgoing webhooks (Ghost's integration webhooks).
//!
//! A background worker listens on the [`EventBus`](crate::core::EventBus) and POSTs a JSON
//! payload to every hook whose event patterns match. Hooks come from two places:
//! `[[webhooks]]` in `cms.toml` (trusted, operator-owned) and the admin API (stored in
//! `_cms_webhooks`).
//!
//! Event names are `<type>.<event>`: `created`, `updated`, `deleted`, `transitioned`,
//! `published` (entered the `published` state) and `unpublished` (left it, or was deleted
//! while published). Patterns: `*`, `article.*`, `*.published`, or an exact name.
//!
//! Each request is signed: `X-CMS-Signature: t=<unix>,sha256=<hex>` where the hex is
//! HMAC-SHA256 with the hook's secret over `"<t>.<raw body>"`. Payloads carry only the
//! fields the public would see. Admin-managed hooks may not target private or loopback
//! addresses unless `[security] webhook_allow_private_targets = true`.
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast::error::RecvError;

use crate::core::{ContentEvent, MutationType, Webhook};
use crate::http::rest::public_denied_fields;
use crate::schema::resolvers::to_camel;
use crate::schema::SchemaContext;

pub const PUBLISHED: &str = "published";
const TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("opensourceheadlesscms-webhooks/", env!("CARGO_PKG_VERSION"));

/// One place a payload may go.
#[derive(Debug, Clone)]
pub struct Target {
    /// Stored hook id; `None` for hooks from `cms.toml`.
    pub id: Option<String>,
    pub url: String,
    pub secret: Option<String>,
    pub events: Vec<String>,
    pub content_types: Vec<String>,
    /// Operator-configured hooks may reach private addresses; admin-made ones may not by default.
    pub trusted: bool,
}

impl From<&Webhook> for Target {
    fn from(h: &Webhook) -> Self {
        Self {
            id: Some(h.id.clone()),
            url: h.url.clone(),
            secret: Some(h.secret.clone()),
            events: h.events.clone(),
            content_types: h.content_types.clone(),
            trusted: false,
        }
    }
}

impl From<&crate::config::WebhookConfig> for Target {
    fn from(h: &crate::config::WebhookConfig) -> Self {
        Self {
            id: None,
            url: h.url.clone(),
            secret: h.secret.clone(),
            events: h.events.clone(),
            content_types: h.content_types.clone(),
            trusted: true,
        }
    }
}

/// The event names one content change produces.
pub fn event_names(ev: &ContentEvent) -> Vec<String> {
    let ct = &ev.content_type;
    let base = match ev.mutation_type {
        MutationType::Created => "created",
        MutationType::Updated => "updated",
        MutationType::Deleted => "deleted",
        MutationType::Transitioned => "transitioned",
    };
    let mut names = vec![format!("{ct}.{base}")];
    let now = ev
        .item
        .as_ref()
        .and_then(|i| i.get("status"))
        .and_then(Value::as_str);
    let was = ev.previous_status.as_deref();
    let now_published = now == Some(PUBLISHED);
    let was_published = was == Some(PUBLISHED);
    if now_published && !was_published {
        names.push(format!("{ct}.published"));
    }
    if was_published && !now_published {
        names.push(format!("{ct}.unpublished"));
    }
    names
}

/// Whether an event pattern (`*`, `article.*`, `*.published`, exact) matches a name.
pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    if pattern == "*" || pattern == name {
        return true;
    }
    let Some((pt, pe)) = pattern.split_once('.') else {
        return false;
    };
    let Some((nt, ne)) = name.split_once('.') else {
        return false;
    };
    (pt == "*" || pt == nt) && (pe == "*" || pe == ne)
}

/// Whether a pattern is well formed (`<type|*>.<event|*>` or `*`).
pub fn valid_pattern(pattern: &str) -> bool {
    let part = |s: &str| {
        s == "*"
            || (!s.is_empty()
                && s.len() <= 64
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
    };
    pattern == "*"
        || pattern
            .split_once('.')
            .is_some_and(|(a, b)| part(a) && part(b))
}

impl Target {
    pub fn wants(&self, content_type: &str, name: &str) -> bool {
        (self.content_types.is_empty() || self.content_types.iter().any(|c| c == content_type))
            && self.events.iter().any(|p| pattern_matches(p, name))
    }
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// `X-CMS-Signature` value for a body sent at unix time `t`.
pub fn signature(secret: &str, t: i64, body: &str) -> String {
    let mac = hmac_sha256(secret.as_bytes(), format!("{t}.{body}").as_bytes());
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    format!("t={t},sha256={hex}")
}

/// Remove fields the public can't see from an event's item snapshot (camelCase keys).
fn public_item(ctx: &SchemaContext, ev: &ContentEvent) -> Option<Value> {
    let mut item = ev.item.clone()?;
    let denied: Vec<String> = public_denied_fields(ctx, &ev.content_type)
        .iter()
        .map(|f| to_camel(f))
        .collect();
    if let Some(obj) = item.as_object_mut() {
        for key in &denied {
            obj.remove(key);
        }
        if let Some(fields) = obj.get_mut("fields").and_then(Value::as_object_mut) {
            for key in &denied {
                fields.remove(key);
            }
        }
    }
    Some(item)
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // benchmarking 198.18.0.0/15
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
                || o[0] >= 240 // reserved
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let o = v6.octets();
            let embedded = |a: u8, b: u8, c: u8, d: u8| is_private(IpAddr::V4([a, b, c, d].into()));
            // IPv4 carried inside IPv6: mapped ::ffff:a.b.c.d, compatible ::a.b.c.d,
            // NAT64 64:ff9b::/96 and 6to4 2002:a.b.c.d::/16 all reach IPv4 hosts.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            if seg[..6] == [0; 6] && !v6.is_loopback() && !v6.is_unspecified() {
                return embedded(o[12], o[13], o[14], o[15]);
            }
            if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return embedded(o[12], o[13], o[14], o[15]);
            }
            if seg[0] == 0x2002 {
                return embedded(o[2], o[3], o[4], o[5]);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // unique local
                || (seg[0] & 0xffc0) == 0xfe80 // link local
                || (seg[0] & 0xffc0) == 0xfec0 // site local (deprecated)
        }
    }
}

/// Check a URL's shape (used when a hook is saved).
pub fn validate_url(raw: &str) -> Result<url::Url, String> {
    if raw.len() > 2000 {
        return Err("url is too long".into());
    }
    let url = url::Url::parse(raw).map_err(|e| format!("invalid url: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("url must be http or https".into());
    }
    if url.host_str().is_none() {
        return Err("url needs a host".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("put credentials in the secret, not the url".into());
    }
    Ok(url)
}

/// Resolve the host and refuse private targets unless allowed; returns the address to pin.
pub(crate) async fn resolve_target(
    url: &url::Url,
    allow_private: bool,
) -> Result<SocketAddr, String> {
    let host = url.host_str().ok_or("no host")?;
    let port = url.port_or_known_default().ok_or("no port")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("dns: {e}"))?
        .collect();
    let first = *addrs.first().ok_or("dns: no addresses")?;
    if !allow_private && addrs.iter().any(|a| is_private(a.ip())) {
        return Err("target resolves to a private or loopback address".into());
    }
    Ok(first)
}

/// The result of one delivery (after retries).
#[derive(Debug, Clone)]
pub struct DeliveryResult {
    pub status: Option<u16>,
    pub error: Option<String>,
}

impl DeliveryResult {
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.status.is_some_and(|s| (200..300).contains(&s))
    }
}

/// POST one payload. Retries on network errors, 429 and 5xx, once per entry in
/// `retry_delays` (waiting that long first); an empty slice means a single attempt.
pub async fn deliver(
    target: &Target,
    event: &str,
    payload: &Value,
    allow_private: bool,
    retry_delays: &[Duration],
) -> DeliveryResult {
    let url = match validate_url(&target.url) {
        Ok(u) => u,
        Err(e) => {
            return DeliveryResult {
                status: None,
                error: Some(e),
            }
        }
    };
    let body = payload.to_string();
    let delivery_id = uuid::Uuid::new_v4().to_string();
    let mut last = DeliveryResult {
        status: None,
        error: Some("not attempted".into()),
    };

    for attempt in 0..=retry_delays.len() {
        if attempt > 0 {
            tokio::time::sleep(retry_delays[attempt - 1]).await;
        }
        // Resolve and pin on every attempt so DNS can't be swapped after the check.
        let addr = match resolve_target(&url, allow_private || target.trusted).await {
            Ok(a) => a,
            Err(e) => {
                // Policy refusals won't change on retry.
                let retry = e.starts_with("dns:");
                last = DeliveryResult {
                    status: None,
                    error: Some(e),
                };
                if retry {
                    continue;
                }
                return last;
            }
        };
        let client = match reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .resolve(url.host_str().unwrap_or_default(), addr)
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                return DeliveryResult {
                    status: None,
                    error: Some(format!("client: {e}")),
                };
            }
        };
        let t = Utc::now().timestamp();
        let mut req = client
            .post(url.clone())
            .header("content-type", "application/json")
            .header("x-cms-event", event)
            .header("x-cms-delivery", &delivery_id)
            .body(body.clone());
        if let Some(secret) = target.secret.as_deref().filter(|s| !s.is_empty()) {
            req = req.header("x-cms-signature", signature(secret, t, &body));
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let retryable = status == 429 || status >= 500;
                last = DeliveryResult {
                    status: Some(status),
                    error: (!(200..300).contains(&status)).then(|| format!("HTTP {status}")),
                };
                if !retryable {
                    return last;
                }
            }
            Err(e) => {
                last = DeliveryResult {
                    status: None,
                    error: Some(format!("request: {e}")),
                };
            }
        }
    }
    last
}

pub fn build_payload(ctx: &SchemaContext, ev: &ContentEvent, name: &str) -> Value {
    json!({
        "event": name,
        "content_type": ev.content_type,
        "id": ev.id,
        "previous_status": ev.previous_status,
        "item": public_item(ctx, ev),
        "triggered_at": Utc::now().to_rfc3339(),
    })
}

async fn record(ctx: &SchemaContext, target: &Target, result: &DeliveryResult) {
    if let Some(id) = &target.id {
        let status = result.status.map(i32::from);
        if let Err(e) = ctx
            .store
            .record_webhook_delivery(id, status, result.error.as_deref())
            .await
        {
            tracing::warn!("record_webhook_delivery: {e}");
        }
    }
}

async fn targets(ctx: &SchemaContext) -> Vec<Target> {
    let mut out: Vec<Target> = ctx
        .config()
        .server
        .webhooks
        .iter()
        .map(Target::from)
        .collect();
    match ctx.store.list_webhooks().await {
        Ok(hooks) => out.extend(hooks.iter().filter(|h| h.active).map(Target::from)),
        Err(e) => tracing::error!("webhooks: list failed: {e}"),
    }
    out
}

/// Run the delivery worker until the event bus closes.
pub fn spawn_worker(ctx: SchemaContext) -> tokio::task::JoinHandle<()> {
    let mut rx = ctx.events.subscribe();
    let allow_private = ctx.config().server.security.webhook_allow_private_targets;
    tokio::spawn(async move {
        loop {
            let ev = match rx.recv().await {
                Ok(ev) => ev,
                Err(RecvError::Lagged(n)) => {
                    tracing::warn!("webhooks: dropped {n} events (worker fell behind)");
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            let names = event_names(&ev);
            let all = targets(&ctx).await;
            for name in names {
                for target in all.iter().filter(|t| t.wants(&ev.content_type, &name)) {
                    let (ctx, target, name) = (ctx.clone(), target.clone(), name.clone());
                    let payload = build_payload(&ctx, &ev, &name);
                    tokio::spawn(async move {
                        let delays = [Duration::from_secs(5), Duration::from_secs(30)];
                        let result =
                            deliver(&target, &name, &payload, allow_private, &delays).await;
                        if !result.ok() {
                            tracing::warn!(
                                "webhook {} for {name} failed: {:?}",
                                target.url,
                                result.error
                            );
                        }
                        record(&ctx, &target, &result).await;
                    });
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: MutationType, now: Option<&str>, was: Option<&str>) -> ContentEvent {
        ContentEvent {
            content_type: "article".into(),
            id: "1".into(),
            mutation_type: kind,
            item: now.map(|s| json!({ "status": s })),
            previous_status: was.map(str::to_string),
        }
    }

    #[test]
    fn publish_and_unpublish_are_derived() {
        assert_eq!(
            event_names(&ev(
                MutationType::Transitioned,
                Some("published"),
                Some("approved")
            )),
            vec!["article.transitioned", "article.published"]
        );
        assert_eq!(
            event_names(&ev(
                MutationType::Transitioned,
                Some("archived"),
                Some("published")
            )),
            vec!["article.transitioned", "article.unpublished"]
        );
        assert_eq!(
            event_names(&ev(MutationType::Deleted, None, Some("published"))),
            vec!["article.deleted", "article.unpublished"]
        );
        assert_eq!(
            event_names(&ev(
                MutationType::Updated,
                Some("published"),
                Some("published")
            )),
            vec!["article.updated"]
        );
        assert_eq!(
            event_names(&ev(MutationType::Created, Some("published"), None)),
            vec!["article.created", "article.published"]
        );
    }

    #[test]
    fn patterns() {
        assert!(pattern_matches("*", "article.created"));
        assert!(pattern_matches("article.*", "article.created"));
        assert!(pattern_matches("*.published", "page.published"));
        assert!(pattern_matches("article.published", "article.published"));
        assert!(!pattern_matches("article.published", "article.created"));
        assert!(!pattern_matches("page.*", "article.created"));
        assert!(valid_pattern("*") && valid_pattern("article.*") && valid_pattern("*.published"));
        assert!(
            !valid_pattern("article") && !valid_pattern("Article.x") && !valid_pattern("a.b.c")
        );
    }

    #[test]
    fn hmac_matches_rfc4231() {
        // RFC 4231 test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(signature("Jefe", 1, "{}").starts_with("t=1,sha256="));
    }

    #[test]
    fn private_addresses_are_detected() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "64:ff9b::a9fe:a9fe",
            "::a9fe:a9fe",
            "::127.0.0.1",
            "2002:a00:1::1",
            "fec0::1",
            "198.18.0.1",
            "192.0.0.8",
            "240.0.0.1",
        ] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "2606:4700::1111",
            "64:ff9b::5db8:d822",
            "2002:5db8:d822::1",
        ] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn url_validation() {
        assert!(validate_url("https://hooks.example.com/x").is_ok());
        assert!(validate_url("ftp://x.com").is_err());
        assert!(validate_url("https://user:pw@x.com").is_err());
        assert!(validate_url("not a url").is_err());
    }
}
