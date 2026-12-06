//! Sitemap, RSS and SEO fields.
#![allow(dead_code)]

use argon2::{password_hash::SaltString, Argon2, PasswordHasher};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use opensourceheadlesscms::{
    cache::{MokaCache, TwoLayerCache},
    config::{
        CacheConfig, CmsConfig, ConfigDirs, ContentPermissions, ContentTypeConfig, DatabaseConfig,
        DatabaseDriver, FieldAccess, FieldConfig, FieldPermission, FieldType, FlatfileConfig,
        MediaConfig, RateLimitConfig, RoleConfig, SecurityConfig, ServerConfig, StorageBackend,
        Transition, WorkflowConfig,
    },
    core::{ContentData, ContentStore, FieldValue},
    db::SqliteStore,
    http::{build_router, router::RouterConfig},
    rbac::RbacEngine,
    schema::{build_schema, SchemaContext},
};
use rand_core::OsRng;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery staple";

fn field(name: &str, access: Option<FieldAccess>) -> FieldConfig {
    FieldConfig {
        name: name.into(),
        field_type: FieldType::Text,
        required: false,
        list: false,
        source: None,
        target: None,
        cardinality: "one".into(),
        access,
        default: None,
        label: None,
    }
}

fn config() -> CmsConfig {
    let mut article = ContentTypeConfig {
        name: "article".into(),
        label: Some("Article".into()),
        storage: StorageBackend::Database,
        fields: vec![
            field("title", None),
            field("slug", None),
            field(
                "internal_notes",
                Some(FieldAccess {
                    read: vec!["admin".into()],
                    write: vec!["admin".into()],
                }),
            ),
        ],
        workflow: Some("editorial".into()),
        searchable: true,
        preview_url: None,
        seo: Default::default(),
    };
    article.fields[0].required = true; // title
    let workflow = WorkflowConfig {
        name: "editorial".into(),
        states: vec!["draft".into(), "published".into()],
        transitions: vec![Transition {
            from: "draft".into(),
            to: "published".into(),
            roles: vec!["admin".into()],
            trigger: None,
        }],
    };
    let admin = RoleConfig {
        name: "admin".into(),
        permissions: HashMap::from([(
            "*".to_string(),
            ContentPermissions {
                create: true,
                read: true,
                update: true,
                delete: true,
                fields: HashMap::new(),
            },
        )]),
    };
    let editor = RoleConfig {
        name: "editor".into(),
        permissions: HashMap::from([(
            "article".to_string(),
            ContentPermissions {
                create: true,
                read: true,
                update: true,
                delete: false,
                fields: HashMap::from([(
                    "internal_notes".to_string(),
                    FieldPermission {
                        read: false,
                        write: false,
                    },
                )]),
            },
        )]),
    };

    CmsConfig {
        server: ServerConfig {
            http_port: 8080,
            grpc_port: 50051,
            jwt_secret: "test-jwt-secret-that-is-long-enough".into(),
            env: "test".into(),
            database: DatabaseConfig {
                driver: DatabaseDriver::Sqlite,
                url: Some("sqlite://:memory:".into()),
                auto_migrate: false,
                cf_account_id: None,
                cf_database_id: None,
                cf_api_token: None,
            },
            cache: CacheConfig::default(),
            flatfile: FlatfileConfig::default(),
            config_dirs: ConfigDirs::default(),
            webhooks: vec![],
            rate_limit: RateLimitConfig::default(),
            media: MediaConfig::default(),
            security: Default::default(),
            oidc: None,
            globals: Default::default(),
            site: Default::default(),
        },
        content_types: HashMap::from([("article".to_string(), article)]),
        workflows: HashMap::from([("editorial".to_string(), workflow)]),
        roles: HashMap::from([("admin".to_string(), admin), ("editor".to_string(), editor)]),
        globals: HashMap::new(),
    }
}

struct App {
    router: axum::Router,
    store: Arc<dyn ContentStore>,
}

async fn app() -> App {
    app_with(SecurityConfig::default(), RateLimitConfig::default()).await
}

async fn app_with(security: SecurityConfig, rate_limit: RateLimitConfig) -> App {
    app_cfg(security, rate_limit, |_| {}).await
}

async fn app_cfg(
    security: SecurityConfig,
    rate_limit: RateLimitConfig,
    tweak: impl FnOnce(&mut CmsConfig),
) -> App {
    let store = SqliteStore::new("sqlite://:memory:", "migrations/sqlite")
        .await
        .unwrap();
    store.run_migrations().await.unwrap();

    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(PASSWORD.as_bytes(), &salt)
        .unwrap()
        .to_string();
    store
        .create_user("admin@test.com", "Admin", &hash, vec!["admin".into()])
        .await
        .unwrap();
    store
        .create_user("editor@test.com", "Editor", &hash, vec!["editor".into()])
        .await
        .unwrap();

    let store: Arc<dyn ContentStore> = Arc::new(store);
    let cache = Arc::new(TwoLayerCache::new(MokaCache::new(
        1000,
        Duration::from_secs(60),
    )));
    let mut cfg = config();
    tweak(&mut cfg);
    let config = Arc::new(cfg);
    let rbac: Arc<dyn opensourceheadlesscms::core::PermissionEngine> =
        Arc::new(RbacEngine::new(&config));
    let events = Arc::new(opensourceheadlesscms::core::EventBus::new());
    let ctx = SchemaContext::new(store.clone(), cache.clone(), rbac, config.clone(), events);
    let schema = build_schema(&config, ctx.clone()).unwrap();

    let router = build_router(RouterConfig {
        store: store.clone(),
        cache,
        schema,
        ctx_template: ctx,
        jwt_secret: config.server.jwt_secret.clone(),
        dev_mode: false,
        admin_ui_dir: None,
        security,
        rate_limit,
        oidc: None,
    });
    App { router, store }
}

async fn seed(app: &App, slug: &str, status: &str, notes: &str) {
    let fields = HashMap::from([
        (
            "title".to_string(),
            FieldValue::Text(format!("Title {slug}")),
        ),
        ("slug".to_string(), FieldValue::Text(slug.to_string())),
        (
            "internal_notes".to_string(),
            FieldValue::Text(notes.to_string()),
        ),
    ]);
    app.store
        .create(
            "article",
            ContentData {
                fields,
                status: Some(status.to_string()),
                scheduled_at: None,
            },
            "seed",
        )
        .await
        .unwrap();
}

async fn get(app: &App, uri: &str, token: Option<&str>) -> (StatusCode, Value, String) {
    let mut req = Request::builder().uri(uri);
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let resp = app
        .router
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let cache_control = resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json, cache_control)
}

async fn login(app: &App, email: &str) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"email": email, "password": PASSWORD}).to_string(),
        ))
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    v["access_token"].as_str().unwrap().to_string()
}

async fn gql(app: &App, token: Option<&str>, query: &str) -> Value {
    let mut req = Request::builder()
        .method("POST")
        .uri("/graphql")
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let resp = app
        .router
        .clone()
        .oneshot(
            req.body(Body::from(json!({ "query": query }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
use opensourceheadlesscms::config::SeoConfig;

async fn seo_app(site: Option<&str>, feed: bool) -> App {
    let site = site.map(str::to_string);
    app_cfg(
        SecurityConfig::default(),
        RateLimitConfig::default(),
        move |c| {
            c.server.site.url = site;
            c.server.site.title = Some("Example & Co".into());
            let ct = c.content_types.get_mut("article").unwrap();
            ct.seo = SeoConfig {
                url: Some("/blog/{slug}/".into()),
                fields: true,
                feed,
                ..Default::default()
            };
            ct.apply_seo_fields();
        },
    )
    .await
}

async fn put(app: &App, slug: &str, status: &str, extra: &[(&str, FieldValue)]) {
    let mut fields = HashMap::from([
        (
            "title".to_string(),
            FieldValue::Text(format!("Title <{slug}> & more")),
        ),
        ("slug".to_string(), FieldValue::Text(slug.to_string())),
        (
            "internal_notes".to_string(),
            FieldValue::Text("SECRET".into()),
        ),
    ]);
    for (k, v) in extra {
        fields.insert(k.to_string(), v.clone());
    }
    app.store
        .create(
            "article",
            ContentData {
                fields,
                status: Some(status.to_string()),
                scheduled_at: None,
            },
            "seed",
        )
        .await
        .unwrap();
}

async fn text_get(app: &App, uri: &str) -> (StatusCode, String, String) {
    let resp = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let ct = resp
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, ct, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn sitemap_lists_public_published_urls() {
    let app = seo_app(Some("https://example.com/"), false).await;
    put(&app, "first", "published", &[]).await;
    put(&app, "second", "published", &[]).await;
    put(&app, "wip", "draft", &[]).await;
    put(
        &app,
        "hidden",
        "published",
        &[("noindex", FieldValue::Bool(true))],
    )
    .await;
    put(
        &app,
        "syndicated",
        "published",
        &[(
            "canonical_url",
            FieldValue::Text("https://medium.com/x".into()),
        )],
    )
    .await;

    let (status, ct, body) = text_get(&app, "/sitemap.xml").await;
    assert_eq!(status, StatusCode::OK);
    assert!(ct.starts_with("application/xml"), "{ct}");
    assert!(body.starts_with("<?xml"));
    assert!(
        body.contains("<loc>https://example.com/blog/first/</loc>"),
        "{body}"
    );
    assert!(body.contains("<loc>https://example.com/blog/second/</loc>"));
    for absent in ["wip", "hidden", "syndicated"] {
        assert!(!body.contains(absent), "{absent} listed: {body}");
    }
    assert_eq!(body.matches("<lastmod>").count(), 2);
}

#[tokio::test]
async fn sitemap_needs_a_site_url_and_patterns() {
    // No seo.url on any type.
    let app = app_cfg(
        SecurityConfig::default(),
        RateLimitConfig::default(),
        |_| {},
    )
    .await;
    assert_eq!(
        text_get(&app, "/sitemap.xml").await.0,
        StatusCode::NOT_FOUND
    );
    // Relative pattern without an origin: an empty but valid sitemap.
    let app = seo_app(None, false).await;
    put(&app, "first", "published", &[]).await;
    let (status, _, body) = text_get(&app, "/sitemap.xml").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("<url>"));
}

#[tokio::test]
async fn rss_feed_is_escaped_and_public_only() {
    let app = seo_app(Some("https://example.com"), true).await;
    put(
        &app,
        "first",
        "published",
        &[
            (
                "meta_description",
                FieldValue::Text("Summary & such".into()),
            ),
            ("og_image", FieldValue::Text("/media/a.jpg".into())),
        ],
    )
    .await;
    put(&app, "wip", "draft", &[]).await;

    for uri in ["/rss/article", "/rss/article.xml"] {
        let (status, ct, body) = text_get(&app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(ct.starts_with("application/rss+xml"), "{ct}");
        assert!(
            body.contains("<title>Example &amp; Co: Article</title>"),
            "{body}"
        );
        assert!(body.contains("<title>Title &lt;first&gt; &amp; more</title>"));
        assert!(body.contains("<link>https://example.com/blog/first/</link>"));
        assert!(body.contains("<description>Summary &amp; such</description>"));
        assert!(body.contains("url=\"https://example.com/media/a.jpg\""));
        assert!(!body.contains("wip"));
        assert!(!body.contains("SECRET"));
    }
}

#[tokio::test]
async fn rss_is_off_unless_enabled() {
    let app = seo_app(Some("https://example.com"), false).await;
    assert_eq!(
        text_get(&app, "/rss/article").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(text_get(&app, "/rss/nope").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn seo_fields_are_added_to_the_type() {
    let app = seo_app(Some("https://example.com"), false).await;
    let admin = login(&app, "admin@test.com").await;
    let req = Request::builder()
        .uri("/api/admin/config")
        .header("Authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    let article = v["content_types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "article")
        .unwrap();
    let names: Vec<_> = article["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap().to_string())
        .collect();
    for f in [
        "meta_title",
        "meta_description",
        "og_image",
        "canonical_url",
        "noindex",
    ] {
        assert!(names.contains(&f.to_string()), "{f} missing: {names:?}");
    }
    // And they're writable through GraphQL.
    let r = gql(
        &app,
        Some(&admin),
        r#"mutation { createContent(type:"article", input:{title:"T", slug:"t", metaTitle:"Meta", noindex:true}) { id fields } }"#,
    )
    .await;
    assert!(r["errors"].is_null(), "{r}");
    let id = r["data"]["createContent"]["id"].as_str().unwrap();
    let item = app.store.get("article", id).await.unwrap();
    // Stored under the snake_case names the sitemap and feed read.
    assert_eq!(item.fields["meta_title"], FieldValue::Text("Meta".into()));
    assert_eq!(item.fields["noindex"], FieldValue::Bool(true));
}
