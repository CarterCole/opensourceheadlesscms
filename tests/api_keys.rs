//! API keys: content keys (read-only) and admin keys (act as their owner, role-capped).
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
async fn send(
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
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .router
        .clone()
        .oneshot(req.body(body).unwrap())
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

async fn make_key(app: &App, session: &str, body: Value) -> (StatusCode, Value) {
    send(
        app,
        "POST",
        "/api/admin/api-keys",
        Some(session),
        Some(body),
    )
    .await
}

async fn content_key(app: &App, session: &str) -> String {
    let (status, v) = make_key(app, session, json!({"name": "site", "kind": "content"})).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    v["key"].as_str().unwrap().to_string()
}

async fn admin_key(app: &App, session: &str) -> String {
    let (status, v) = make_key(app, session, json!({"name": "ci", "kind": "admin"})).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    assert_eq!(v["roles"], json!(["admin"]));
    v["key"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn making_keys_needs_a_session_with_permission() {
    let app = app().await;
    let (status, _) = send(
        &app,
        "POST",
        "/api/admin/api-keys",
        None,
        Some(json!({"name": "x", "kind": "content"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let editor = login(&app, "editor@test.com").await;
    let (status, _) = make_key(&app, &editor, json!({"name": "x", "kind": "content"})).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "editor role has no api_keys grant"
    );

    let admin = login(&app, "admin@test.com").await;
    let (status, _) = make_key(&app, &admin, json!({"name": " ", "kind": "content"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = make_key(
        &app,
        &admin,
        json!({"name": "x", "kind": "admin", "roles": ["editor"]}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "can't grant a role you don't hold"
    );
}

#[tokio::test]
async fn content_key_reads_like_anonymous() {
    let app = app().await;
    seed(&app, "live", "published", "secret").await;
    seed(&app, "wip", "draft", "secret").await;
    let admin = login(&app, "admin@test.com").await;
    let key = content_key(&app, &admin).await;

    for (uri, token) in [
        (format!("/api/v1/article?status=draft&key={key}"), None),
        (
            "/api/v1/article?status=draft".to_string(),
            Some(key.as_str()),
        ),
    ] {
        let (status, body, _) = get(&app, &uri, token).await;
        assert_eq!(status, StatusCode::OK);
        let items = body["items"].as_array().unwrap();
        assert!(
            items.iter().all(|i| i["status"] == "published"),
            "a content key never sees drafts: {body}"
        );
    }
    let (_, body, _) = get(&app, &format!("/api/v1/article?key={key}"), None).await;
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert!(body["items"][0]["fields"].get("internal_notes").is_none());

    // A content key can't write.
    let res = gql(
        &app,
        Some(&key),
        r#"mutation { createContent(type: "article", input: {title: "x"}) { id } }"#,
    )
    .await;
    assert!(res["errors"].is_array(), "{res}");
}

#[tokio::test]
async fn bad_keys_are_rejected_not_ignored() {
    let app = app().await;
    let (status, _, _) = get(&app, "/api/v1/article?key=cms_c_nope", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = get(&app, "/api/v1/article", Some("cms_a_nope")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Admin keys never travel in URLs.
    let admin = login(&app, "admin@test.com").await;
    let key = admin_key(&app, &admin).await;
    let (status, _, _) = get(&app, &format!("/api/v1/article?key={key}"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn required_content_key_gates_the_public_api() {
    let app = app_with(
        SecurityConfig {
            require_content_key: true,
            ..Default::default()
        },
        RateLimitConfig::default(),
    )
    .await;
    seed(&app, "live", "published", "").await;
    let (status, _, _) = get(&app, "/api/v1/article", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let admin = login(&app, "admin@test.com").await;
    let (status, _, _) = get(&app, "/api/v1/article", Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "signed-in callers don't need a key");

    let key = content_key(&app, &admin).await;
    let (status, body, _) = get(&app, &format!("/api/v1/article?key={key}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);

    // Health and login stay open.
    let (status, _, _) = get(&app, "/health", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn admin_key_acts_as_owner_within_its_roles() {
    let app = app().await;
    seed(&app, "wip", "draft", "notes").await;
    let admin = login(&app, "admin@test.com").await;
    let key = admin_key(&app, &admin).await;

    let (status, body, cc) = get(&app, "/api/v1/article?status=draft", Some(&key)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert!(cc.contains("no-store"));

    let res = gql(
        &app,
        Some(&key),
        r#"mutation { createContent(type: "article", input: {title: "From CI", slug: "ci"}) { id } }"#,
    )
    .await;
    assert!(res["errors"].is_null(), "{res}");

    // Keys can't mint keys.
    let (status, _) = make_key(&app, &key, json!({"name": "x", "kind": "content"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Taking the role from the owner takes it from the key; with no role left, the key
    // stops working altogether instead of passing as a signed-in caller.
    let owner = app.store.get_user_by_email("admin@test.com").await.unwrap();
    app.store
        .update_user_roles(&owner.id, vec!["editor".into()])
        .await
        .unwrap();
    let (status, _, _) = get(&app, "/api/v1/article?status=draft", Some(&key)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keys_are_listed_without_secrets_and_revocable_by_owner_only() {
    let app = app().await;
    let admin = login(&app, "admin@test.com").await;
    let key = content_key(&app, &admin).await;

    let (status, list) = send(&app, "GET", "/api/admin/api-keys", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let keys = list["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["kind"], "content");
    assert!(
        !list.to_string().contains(&key),
        "the secret is never listed"
    );
    let id = keys[0]["id"].as_str().unwrap().to_string();

    // Another user can't see or revoke it.
    let other = app
        .store
        .get_user_by_email("editor@test.com")
        .await
        .unwrap();
    app.store
        .update_user_roles(&other.id, vec!["admin".into()])
        .await
        .unwrap();
    let other_session = login(&app, "editor@test.com").await;
    let (_, list) = send(
        &app,
        "GET",
        "/api/admin/api-keys",
        Some(&other_session),
        None,
    )
    .await;
    assert_eq!(list["keys"].as_array().unwrap().len(), 0);
    let uri = format!("/api/admin/api-keys/{id}");
    let (status, _) = send(&app, "DELETE", &uri, Some(&other_session), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(&app, "DELETE", &uri, Some(&admin), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = get(&app, &format!("/api/v1/article?key={key}"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_keys_stop_working() {
    let app = app().await;
    let admin_user = app.store.get_user_by_email("admin@test.com").await.unwrap();
    let key = "cms_c_expiredexpiredexpiredexpiredexpiredexpir";
    app.store
        .create_api_token(
            "old",
            &admin_user.id,
            &opensourceheadlesscms::http::api_keys::hash_key(key),
            vec!["content".into()],
            Some(chrono::Utc::now() - chrono::Duration::days(1)),
        )
        .await
        .unwrap();
    let (status, _, _) = get(&app, &format!("/api/v1/article?key={key}"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
