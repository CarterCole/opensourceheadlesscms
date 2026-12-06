//! Media uploads.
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
        seo: Default::default(),
        preview_url: None,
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

// ---------------------------------------------------------------- public REST
use std::path::PathBuf;

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb([10, 120, 200]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn media_app(max_mb: u32) -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().to_string();
    let app = app_cfg(
        SecurityConfig::default(),
        RateLimitConfig::default(),
        move |c| {
            c.server.media.local_dir = path;
            c.server.media.max_upload_mb = max_mb;
            c.server.media.image_sizes = vec![300, 600, 1000];
        },
    )
    .await;
    (app, dir)
}

async fn upload(app: &App, token: Option<&str>, name: &str, bytes: &[u8]) -> (StatusCode, Value) {
    let boundary = "XBOUNDARYx";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"alt\"\r\n\r\nA blue box\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/admin/media")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        );
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let resp = app
        .router
        .clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn raw_get(app: &App, uri: &str) -> (StatusCode, axum::http::HeaderMap) {
    let resp = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    (resp.status(), resp.headers().clone())
}

#[tokio::test]
async fn upload_needs_permission() {
    let (app, _dir) = media_app(20).await;
    let (status, _) = upload(&app, None, "a.png", &png(10, 10)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let editor = login(&app, "editor@test.com").await;
    let (status, _) = upload(&app, Some(&editor), "a.png", &png(10, 10)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn image_upload_makes_sizes_and_is_served_safely() {
    let (app, dir) = media_app(20).await;
    let admin = login(&app, "admin@test.com").await;
    let (status, item) = upload(&app, Some(&admin), "Blue Box!.png", &png(800, 400)).await;
    assert_eq!(status, StatusCode::CREATED, "{item}");
    assert_eq!(item["content_type"], "image/png");
    assert_eq!(item["width"], 800);
    assert_eq!(item["height"], 400);
    assert_eq!(item["alt"], "A blue box");
    let sizes = item["sizes"].as_object().unwrap();
    assert_eq!(sizes.keys().collect::<Vec<_>>(), vec!["300", "600"]);
    let path = item["path"].as_str().unwrap();
    assert!(path.ends_with("-blue-box.png"), "{path}");
    assert!(PathBuf::from(dir.path()).join(path).exists());

    let url = item["url"].as_str().unwrap();
    assert!(url.starts_with("/media/"));
    let (status, headers) = raw_get(&app, url).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(headers["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("sandbox"));
    let (status, _) = raw_get(&app, sizes["300"].as_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn scriptable_or_unknown_files_are_refused() {
    let (app, _dir) = media_app(20).await;
    let admin = login(&app, "admin@test.com").await;
    for (name, bytes) in [
        (
            "x.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec(),
        ),
        ("x.png", b"<html><script>alert(1)</script></html>".to_vec()),
        ("x.png", b"\x89PNG\r\n\x1a\nnot really a png".to_vec()),
    ] {
        let (status, body) = upload(&app, Some(&admin), name, &bytes).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}: {body}");
    }
}

#[tokio::test]
async fn oversized_uploads_are_rejected() {
    let (app, _dir) = media_app(1).await;
    let admin = login(&app, "admin@test.com").await;
    let mut big = png(10, 10);
    big.resize(2 * 1024 * 1024, 0);
    let (status, _) = upload(&app, Some(&admin), "big.png", &big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn list_and_delete_remove_files() {
    let (app, dir) = media_app(20).await;
    let admin = login(&app, "admin@test.com").await;
    let (_, item) = upload(&app, Some(&admin), "a.png", &png(700, 700)).await;
    let id = item["id"].as_str().unwrap();
    let path = PathBuf::from(dir.path()).join(item["path"].as_str().unwrap());

    let req = Request::builder()
        .uri("/api/admin/media")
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
    assert_eq!(v["total"], 1);

    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/admin/media/{id}"))
        .header("Authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(!path.exists());
    let files: Vec<_> = walk(dir.path());
    assert!(files.is_empty(), "variants removed too: {files:?}");
}

fn walk(p: &std::path::Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(p).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
