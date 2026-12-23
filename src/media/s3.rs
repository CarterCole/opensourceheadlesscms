//! S3-compatible object storage (AWS S3, Cloudflare R2, MinIO, ...) with AWS Signature V4.
//!
//! Only `PUT` and `DELETE` of single objects are needed, so requests are signed here
//! directly rather than pulling in a full SDK.
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use crate::config::MediaConfig;
use crate::core::CmsError;

const UNRESERVED: &[u8] = b"-._~";

fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut k = if key.len() > BLOCK {
        Sha256::digest(key).to_vec()
    } else {
        key.to_vec()
    };
    k.resize(BLOCK, 0);
    let mut inner = Sha256::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
    inner.update(msg);
    let mut outer = Sha256::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<_>>());
    outer.update(inner.finalize());
    outer.finalize().to_vec()
}

/// Percent-encode a path, keeping `/` between segments.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || UNRESERVED.contains(&b) || b == b'/' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct Credentials<'a> {
    pub access_key: &'a str,
    pub secret_key: &'a str,
}

/// The `Authorization` header value for a request with an empty query string.
/// `headers` are the lowercase-named headers to sign (must include `host`,
/// `x-amz-content-sha256` and `x-amz-date`).
pub fn authorization(
    method: &str,
    canonical_path: &str,
    headers: &[(&str, String)],
    payload_hash: &str,
    now: DateTime<Utc>,
    region: &str,
    creds: &Credentials,
) -> String {
    let mut sorted: Vec<_> = headers.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let canonical_headers: String = sorted
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let signed = sorted.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(";");
    let canonical =
        format!("{method}\n{canonical_path}\n\n{canonical_headers}\n{signed}\n{payload_hash}");
    let date = now.format("%Y%m%d").to_string();
    let scope = format!("{date}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
        now.format("%Y%m%dT%H%M%SZ"),
        sha256_hex(canonical.as_bytes())
    );
    let k = hmac_sha256(
        format!("AWS4{}", creds.secret_key).as_bytes(),
        date.as_bytes(),
    );
    let k = hmac_sha256(&k, region.as_bytes());
    let k = hmac_sha256(&k, b"s3");
    let k = hmac_sha256(&k, b"aws4_request");
    let signature = hex(&hmac_sha256(&k, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
        creds.access_key
    )
}

pub struct S3Store {
    client: reqwest::Client,
    /// `https://host[:port]`, no trailing slash.
    base: String,
    host: String,
    /// `""` for virtual-hosted style, `"/<bucket>"` for path style.
    path_prefix: String,
    region: String,
    access_key: String,
    secret_key: String,
    /// Key prefix inside the bucket, `""` or ending in `/`.
    key_prefix: String,
    public_url: String,
}

impl S3Store {
    pub fn new(cfg: &MediaConfig) -> Result<Self, CmsError> {
        let bad = |m: &str| CmsError::Validation(format!("[media] {m}"));
        let bucket = cfg
            .s3_bucket
            .clone()
            .filter(|b| !b.is_empty())
            .ok_or_else(|| bad("s3_bucket is required for s3/r2 storage"))?;
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let access_key = cfg
            .s3_access_key_id
            .clone()
            .or_else(|| env("CMS_S3_ACCESS_KEY_ID"))
            .ok_or_else(|| bad("s3_access_key_id (or CMS_S3_ACCESS_KEY_ID) is required"))?;
        let secret_key = cfg
            .s3_secret_access_key
            .clone()
            .or_else(|| env("CMS_S3_SECRET_ACCESS_KEY"))
            .ok_or_else(|| bad("s3_secret_access_key (or CMS_S3_SECRET_ACCESS_KEY) is required"))?;

        let is_r2 = cfg.storage == "r2";
        let region = cfg
            .s3_region
            .clone()
            .unwrap_or_else(|| if is_r2 { "auto" } else { "us-east-1" }.into());
        let endpoint = match (&cfg.s3_endpoint, &cfg.r2_account_id) {
            (Some(e), _) => Some(e.trim_end_matches('/').to_string()),
            (None, Some(a)) if is_r2 => Some(format!("https://{a}.r2.cloudflarestorage.com")),
            (None, None) if is_r2 => {
                return Err(bad("r2 storage needs r2_account_id or s3_endpoint"))
            }
            _ => None,
        };
        // A custom endpoint (R2, MinIO) is addressed path-style; AWS uses virtual-hosted style.
        let (base, path_prefix) = match (&endpoint, cfg.s3_path_style) {
            (Some(e), _) => (e.clone(), format!("/{bucket}")),
            (None, true) => (
                format!("https://s3.{region}.amazonaws.com"),
                format!("/{bucket}"),
            ),
            (None, false) => (
                format!("https://{bucket}.s3.{region}.amazonaws.com"),
                String::new(),
            ),
        };
        let host = base
            .split_once("://")
            .map_or(base.as_str(), |(_, h)| h)
            .to_string();
        let public_url = if cfg.public_url != "/media" {
            cfg.public_url.trim_end_matches('/').to_string()
        } else if is_r2 || endpoint.is_some() {
            return Err(bad(
                "public_url must be set to the public address of the bucket (an r2.dev or custom domain, or CDN)",
            ));
        } else {
            format!("{base}{path_prefix}")
        };
        let mut key_prefix = cfg.s3_prefix.trim_matches('/').to_string();
        if !key_prefix.is_empty() {
            key_prefix.push('/');
        }
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .map_err(|e| CmsError::Internal(format!("http client: {e}")))?,
            base,
            host,
            path_prefix,
            region,
            access_key,
            secret_key,
            key_prefix,
            public_url,
        })
    }

    pub fn url(&self, key: &str) -> String {
        format!("{}/{}{key}", self.public_url, self.key_prefix)
    }

    /// The storage key behind a URL made by [`url`](Self::url).
    pub fn key_from_url(&self, url: &str) -> Option<String> {
        let rest = url.strip_prefix(&self.public_url)?.strip_prefix('/')?;
        rest.strip_prefix(&self.key_prefix).map(str::to_string)
    }

    async fn send(
        &self,
        method: reqwest::Method,
        key: &str,
        body: Vec<u8>,
        content_type: Option<&str>,
    ) -> Result<(), CmsError> {
        if key.is_empty()
            || key
                .split('/')
                .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err(CmsError::Validation(format!("bad media path {key:?}")));
        }
        let path = encode_path(&format!("{}/{}{key}", self.path_prefix, self.key_prefix));
        let now = Utc::now();
        let payload_hash = sha256_hex(&body);
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let headers = [
            ("host", self.host.clone()),
            ("x-amz-content-sha256", payload_hash.clone()),
            ("x-amz-date", amz_date.clone()),
        ];
        let auth = authorization(
            method.as_str(),
            &path,
            &headers,
            &payload_hash,
            now,
            &self.region,
            &Credentials {
                access_key: &self.access_key,
                secret_key: &self.secret_key,
            },
        );
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header("authorization", auth);
        if let Some(ct) = content_type {
            req = req
                .header("content-type", ct)
                // Keys are unique per upload, so objects never change.
                .header("cache-control", "public, max-age=31536000, immutable");
        }
        let resp = req
            .body(body)
            .send()
            .await
            .map_err(|e| CmsError::Storage(format!("s3 request: {e}")))?;
        let status = resp.status();
        if status.is_success() || (status.as_u16() == 404 && content_type.is_none()) {
            return Ok(());
        }
        let text = resp.text().await.unwrap_or_default();
        Err(CmsError::Storage(format!(
            "s3 {status}: {}",
            text.chars().take(300).collect::<String>()
        )))
    }

    pub async fn put(&self, key: &str, bytes: &[u8], content_type: &str) -> Result<(), CmsError> {
        self.send(
            reqwest::Method::PUT,
            key,
            bytes.to_vec(),
            Some(content_type),
        )
        .await
    }

    pub async fn delete(&self, key: &str) {
        if let Err(e) = self.send(reqwest::Method::DELETE, key, vec![], None).await {
            tracing::warn!("media delete {key}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn hmac_known_vector() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn matches_aws_documented_signature() {
        // "GET Object" example from the S3 Signature V4 documentation.
        let now = Utc.with_ymd_and_hms(2013, 5, 24, 0, 0, 0).unwrap();
        let empty = sha256_hex(b"");
        let headers = [
            ("host", "examplebucket.s3.amazonaws.com".to_string()),
            ("range", "bytes=0-9".to_string()),
            ("x-amz-content-sha256", empty.clone()),
            ("x-amz-date", "20130524T000000Z".to_string()),
        ];
        let auth = authorization(
            "GET",
            "/test.txt",
            &headers,
            &empty,
            now,
            "us-east-1",
            &Credentials {
                access_key: "AKIAIOSFODNN7EXAMPLE",
                secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            },
        );
        assert!(auth.ends_with(
            "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        ));
    }

    #[test]
    fn encodes_paths() {
        assert_eq!(encode_path("/a b/é.jpg"), "/a%20b/%C3%A9.jpg");
    }

    fn cfg(storage: &str) -> MediaConfig {
        MediaConfig {
            storage: storage.into(),
            s3_bucket: Some("b".into()),
            s3_access_key_id: Some("id".into()),
            s3_secret_access_key: Some("secret".into()),
            ..MediaConfig::default()
        }
    }

    #[test]
    fn r2_needs_account_and_public_url() {
        assert!(S3Store::new(&cfg("r2")).is_err());
        let mut c = cfg("r2");
        c.r2_account_id = Some("acct".into());
        assert!(S3Store::new(&c).is_err());
        c.public_url = "https://cdn.example.com/".into();
        c.s3_prefix = "/site/".into();
        let s = S3Store::new(&c).unwrap();
        assert_eq!(s.base, "https://acct.r2.cloudflarestorage.com");
        assert_eq!(s.region, "auto");
        let url = s.url("2026/12/x.jpg");
        assert_eq!(url, "https://cdn.example.com/site/2026/12/x.jpg");
        assert_eq!(s.key_from_url(&url).as_deref(), Some("2026/12/x.jpg"));
    }

    #[test]
    fn aws_defaults_to_virtual_hosted() {
        let s = S3Store::new(&cfg("s3")).unwrap();
        assert_eq!(s.base, "https://b.s3.us-east-1.amazonaws.com");
        assert_eq!(s.url("k.png"), "https://b.s3.us-east-1.amazonaws.com/k.png");
    }

    #[tokio::test]
    async fn puts_and_deletes_with_signed_requests() {
        use axum::{http::Method, routing::any, Router};
        use std::sync::{Arc, Mutex};
        let seen: Arc<Mutex<Vec<(Method, String, bool, usize)>>> = Arc::default();
        let log = seen.clone();
        let app = Router::new().fallback(any(
            move |m: Method,
                  uri: axum::http::Uri,
                  h: axum::http::HeaderMap,
                  body: axum::body::Bytes| {
                let log = log.clone();
                async move {
                    let signed = h
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|a| a.starts_with("AWS4-HMAC-SHA256 Credential=id/"));
                    log.lock()
                        .unwrap()
                        .push((m, uri.path().to_string(), signed, body.len()));
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut c = cfg("s3");
        c.s3_endpoint = Some(format!("http://{addr}"));
        c.public_url = "https://cdn.example.com".into();
        let s = S3Store::new(&c).unwrap();
        s.put("2026/12/a b.png", b"hello", "image/png")
            .await
            .unwrap();
        s.delete("2026/12/a b.png").await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[0],
            (Method::PUT, "/b/2026/12/a%20b.png".into(), true, 5)
        );
        assert_eq!(
            seen[1],
            (Method::DELETE, "/b/2026/12/a%20b.png".into(), true, 0)
        );
    }
}
