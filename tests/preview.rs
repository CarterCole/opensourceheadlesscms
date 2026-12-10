//! Draft preview links.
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
    let config = Arc::new(config());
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

async fn link(app: &App, token: &str, id: &str, extra: &str) -> Value {
    gql(
        app,
        Some(token),
        &format!(r#"mutation {{ createPreviewLink(type: "article", id: "{id}"{extra}) }}"#),
    )
    .await
}

#[tokio::test]
async fn editor_can_share_a_draft_that_shows_public_fields_only() {
    let app = app().await;
    seed(&app, "wip", "draft", "secret-notes").await;
    let id = app.store.get_by_slug("article", "wip").await.unwrap().id;
    let editor = login(&app, "editor@test.com").await;

    let v = link(&app, &editor, &id, "").await;
    assert!(v["errors"].is_null(), "{v}");
    let api_url = v["data"]["createPreviewLink"]["apiUrl"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(v["data"]["createPreviewLink"]["previewUrl"].is_null());

    // Anyone holding the link sees the draft, without restricted fields, uncached.
    let (status, body, cc) = get(&app, &api_url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "draft");
    assert_eq!(body["fields"]["title"], "Title wip");
    assert!(!body.to_string().contains("secret-notes"), "{body}");
    assert!(cc.contains("no-store"));

    // The draft is still hidden from the normal public API.
    let (status, _, _) = get(&app, "/api/v1/article/wip", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn preview_needs_an_editor_and_a_real_token() {
    let app = app().await;
    seed(&app, "wip", "draft", "").await;
    let id = app.store.get_by_slug("article", "wip").await.unwrap().id;
    let v = gql(
        &app,
        None,
        &format!(r#"mutation {{ createPreviewLink(type: "article", id: "{id}") }}"#),
    )
    .await;
    assert!(v["errors"].is_array());

    let (status, _, _) = get(&app, "/api/v1/preview/not-a-token", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A session token is not a preview token.
    let session = login(&app, "admin@test.com").await;
    let (status, _, _) = get(&app, &format!("/api/v1/preview/{session}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn preview_token_is_not_a_session() {
    let app = app().await;
    seed(&app, "wip", "draft", "").await;
    let id = app.store.get_by_slug("article", "wip").await.unwrap().id;
    let admin = login(&app, "admin@test.com").await;
    let v = link(&app, &admin, &id, ", expiresInHours: 2").await;
    let token = v["data"]["createPreviewLink"]["token"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, body, _) = get(&app, "/api/v1/article?status=draft", Some(&token)).await;
    assert!(
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["status"] == "published"),
        "a preview token must not authenticate: {body}"
    );
}

#[tokio::test]
async fn deleted_item_preview_is_gone() {
    let app = app().await;
    seed(&app, "wip", "draft", "").await;
    let id = app.store.get_by_slug("article", "wip").await.unwrap().id;
    let admin = login(&app, "admin@test.com").await;
    let v = link(&app, &admin, &id, "").await;
    let api_url = v["data"]["createPreviewLink"]["apiUrl"]
        .as_str()
        .unwrap()
        .to_string();
    app.store.delete("article", &id).await.unwrap();
    let (status, _, _) = get(&app, &api_url, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn preview_links_work_when_content_keys_are_required() {
    let app = app_with(
        SecurityConfig {
            require_content_key: true,
            ..Default::default()
        },
        RateLimitConfig::default(),
    )
    .await;
    seed(&app, "wip", "draft", "n").await;
    let id = app.store.get_by_slug("article", "wip").await.unwrap().id;
    let editor = login(&app, "editor@test.com").await;
    let v = link(&app, &editor, &id, "").await;
    let api_url = v["data"]["createPreviewLink"]["apiUrl"]
        .as_str()
        .unwrap()
        .to_string();
    // The link is the credential: no key or session needed.
    let (status, body, _) = get(&app, &api_url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The rest of the read API still needs a key.
    let (status, _, _) = get(&app, "/api/v1/article", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
