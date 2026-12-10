//! Saved snippets and the link-preview endpoint.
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
        permissions: HashMap::from([
            (
                "snippets".to_string(),
                ContentPermissions {
                    create: true,
                    read: true,
                    update: true,
                    delete: false,
                    fields: HashMap::new(),
                },
            ),
            (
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
            ),
        ]),
    };
    let viewer = RoleConfig {
        name: "viewer".into(),
        permissions: HashMap::from([(
            "article".to_string(),
            ContentPermissions {
                create: false,
                read: true,
                update: false,
                delete: false,
                fields: HashMap::new(),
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
        roles: HashMap::from([
            ("admin".to_string(), admin),
            ("editor".to_string(), editor),
            ("viewer".to_string(), viewer),
        ]),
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
    store
        .create_user("viewer@test.com", "Viewer", &hash, vec!["viewer".into()])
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

// ---------------------------------------------------------------- public REST

async fn call(
    app: &App,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = app.router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn editors_save_list_rename_and_admins_delete() {
    let app = app().await;
    let editor = login(&app, "editor@test.com").await;
    let (s, v) = call(&app, "GET", "/api/admin/snippets", Some(&editor), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["snippets"], json!([]));
    assert_eq!(v["can_create"], json!(true));
    assert_eq!(v["can_delete"], json!(false));

    let (s, a) = call(
        &app,
        "POST",
        "/api/admin/snippets",
        Some(&editor),
        Some(json!({ "name": "  Sign-off ", "html": "<p>Thanks for reading</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(a["name"], json!("Sign-off"));
    let id = a["id"].as_str().unwrap().to_string();
    let (s, _) = call(
        &app,
        "POST",
        "/api/admin/snippets",
        Some(&editor),
        Some(json!({ "name": "affiliate note", "html": "<p>Links may earn us money</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);

    let (s, _) = call(
        &app,
        "POST",
        "/api/admin/snippets",
        Some(&editor),
        Some(json!({ "name": "SIGN-OFF", "html": "<p>dup</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);

    // Listed by name, case ignored.
    let (_, v) = call(&app, "GET", "/api/admin/snippets", Some(&editor), None).await;
    let names: Vec<_> = v["snippets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["affiliate note", "Sign-off"]);

    let (s, v) = call(
        &app,
        "PUT",
        &format!("/api/admin/snippets/{id}"),
        Some(&editor),
        Some(json!({ "name": "Sign-off", "html": "<p>See you next week</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["html"], json!("<p>See you next week</p>"));

    // Editors can't delete; admins can.
    let uri = format!("/api/admin/snippets/{id}");
    let (s, _) = call(&app, "DELETE", &uri, Some(&editor), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let admin = login(&app, "admin@test.com").await;
    let (s, _) = call(&app, "DELETE", &uri, Some(&admin), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = call(&app, "DELETE", &uri, Some(&admin), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, v) = call(&app, "GET", "/api/admin/snippets", Some(&admin), None).await;
    assert_eq!(v["snippets"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn snippets_need_a_role_and_valid_input() {
    let app = app().await;
    let (s, _) = call(&app, "GET", "/api/admin/snippets", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let viewer = login(&app, "viewer@test.com").await;
    let (s, _) = call(&app, "GET", "/api/admin/snippets", Some(&viewer), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = call(
        &app,
        "POST",
        "/api/admin/snippets",
        Some(&viewer),
        Some(json!({ "name": "x", "html": "<p>x</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let editor = login(&app, "editor@test.com").await;
    for body in [
        json!({ "name": " ", "html": "<p>x</p>" }),
        json!({ "name": "x", "html": "" }),
        json!({ "name": "x", "html": "a".repeat(100 * 1024 + 1) }),
        json!({ "name": "n".repeat(101), "html": "<p>x</p>" }),
    ] {
        let (s, _) = call(
            &app,
            "POST",
            "/api/admin/snippets",
            Some(&editor),
            Some(body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, _) = call(
        &app,
        "PUT",
        "/api/admin/snippets/missing",
        Some(&editor),
        Some(json!({ "name": "x", "html": "<p>x</p>" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn link_preview_needs_an_author_and_refuses_private_hosts() {
    let app = app().await;
    let uri = "/api/admin/link-preview?url=http://127.0.0.1:9/";
    let (s, _) = call(&app, "GET", uri, None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let viewer = login(&app, "viewer@test.com").await;
    let (s, _) = call(&app, "GET", uri, Some(&viewer), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let editor = login(&app, "editor@test.com").await;
    for bad in [
        uri,
        "/api/admin/link-preview?url=http://localhost/",
        "/api/admin/link-preview?url=file:///etc/passwd",
        "/api/admin/link-preview?url=not%20a%20url",
    ] {
        let (s, v) = call(&app, "GET", bad, Some(&editor), None).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {v}");
    }
}
