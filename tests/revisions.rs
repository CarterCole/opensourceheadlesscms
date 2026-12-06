//! Revision history: listing earlier versions and restoring one.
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

// ---------------------------------------------------------------- public REST
async fn seed_id(app: &App, slug: &str, status: &str, notes: &str) -> String {
    seed(app, slug, status, notes).await;
    app.store.get_by_slug("article", slug).await.unwrap().id
}

async fn update_title(app: &App, token: &str, id: &str, title: &str) {
    let v = gql(
        app,
        Some(token),
        &format!(
            r#"mutation {{ updateContent(type: "article", id: "{id}", input: {{title: "{title}", slug: "s"}}) {{ id }} }}"#
        ),
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
}

#[tokio::test]
async fn versions_are_listed_newest_first_with_author() {
    let app = app().await;
    let id = seed_id(&app, "s", "draft", "n").await;
    let token = login(&app, "admin@test.com").await;
    update_title(&app, &token, &id, "Second").await;
    update_title(&app, &token, &id, "Third").await;

    let v = gql(
        &app,
        Some(&token),
        &format!(r#"{{ contentVersions(type: "article", id: "{id}") {{ version status createdBy fields }} }}"#),
    )
    .await;
    let versions = v["data"]["contentVersions"]
        .as_array()
        .unwrap_or_else(|| panic!("{v}"));
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["version"], 2);
    assert_eq!(versions[0]["fields"]["title"], "Second");
    assert_eq!(versions[1]["version"], 1);
    assert_eq!(versions[1]["fields"]["title"], "Title s");
    assert_eq!(
        versions[1]["createdBy"], "seed",
        "version 1 was made by the seeder"
    );
    let admin = app.store.get_user_by_email("admin@test.com").await.unwrap();
    assert_eq!(versions[0]["createdBy"], admin.id);
}

#[tokio::test]
async fn history_needs_an_editor() {
    let app = app().await;
    let id = seed_id(&app, "s", "published", "n").await;
    let q = format!(r#"{{ contentVersions(type: "article", id: "{id}") {{ version }} }}"#);
    let v = gql(&app, None, &q).await;
    assert!(v["errors"].is_array(), "anonymous: {v}");
    let r = format!(
        r#"mutation {{ restoreContentVersion(type: "article", id: "{id}", version: 1) {{ id }} }}"#
    );
    let v = gql(&app, None, &r).await;
    assert!(v["errors"].is_array(), "anonymous restore: {v}");
}

#[tokio::test]
async fn editor_history_hides_restricted_fields() {
    let app = app().await;
    let id = seed_id(&app, "s", "draft", "secret-notes").await;
    let admin = login(&app, "admin@test.com").await;
    update_title(&app, &admin, &id, "Second").await;
    let editor = login(&app, "editor@test.com").await;
    let v = gql(
        &app,
        Some(&editor),
        &format!(r#"{{ contentVersions(type: "article", id: "{id}") {{ fields }} }}"#),
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
    assert!(!v.to_string().contains("secret-notes"), "{v}");
}

#[tokio::test]
async fn restore_copies_fields_but_keeps_status_and_restricted_fields() {
    let app = app().await;
    let id = seed_id(&app, "s", "draft", "old-notes").await;
    let admin = login(&app, "admin@test.com").await;
    update_title(&app, &admin, &id, "Second").await;
    // Admin publishes and changes the notes after version 1.
    app.store
        .transition("article", &id, "published", "seed")
        .await
        .unwrap();
    let mut item = app.store.get("article", &id).await.unwrap();
    item.fields.insert(
        "internal_notes".into(),
        FieldValue::Text("new-notes".into()),
    );
    app.store
        .update(
            "article",
            &id,
            ContentData {
                fields: item.fields.clone(),
                status: None,
                scheduled_at: None,
            },
            "seed",
        )
        .await
        .unwrap();

    // The editor restores version 1 (a draft with old notes).
    let editor = login(&app, "editor@test.com").await;
    let v = gql(
        &app,
        Some(&editor),
        &format!(r#"mutation {{ restoreContentVersion(type: "article", id: "{id}", version: 1) {{ status version fields }} }}"#),
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
    assert_eq!(
        v["data"]["restoreContentVersion"]["fields"]["title"],
        "Title s"
    );
    assert_eq!(
        v["data"]["restoreContentVersion"]["status"], "published",
        "restoring never changes the workflow state"
    );
    let after = app.store.get("article", &id).await.unwrap();
    assert!(
        matches!(after.fields.get("internal_notes"), Some(FieldValue::Text(t)) if t == "new-notes"),
        "a field the editor can't write keeps its current value: {:?}",
        after.fields.get("internal_notes")
    );

    let bad = gql(
        &app,
        Some(&editor),
        &format!(r#"mutation {{ restoreContentVersion(type: "article", id: "{id}", version: 99) {{ id }} }}"#),
    )
    .await;
    assert!(bad["errors"].is_array());
}
