//! Outgoing webhooks: delivery, signing, filtering and the admin API.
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
    cfg.server.security = security.clone();
    tweak(&mut cfg);
    let config = Arc::new(cfg);
    let rbac: Arc<dyn opensourceheadlesscms::core::PermissionEngine> =
        Arc::new(RbacEngine::new(&config));
    let events = Arc::new(opensourceheadlesscms::core::EventBus::new());
    let ctx = SchemaContext::new(store.clone(), cache.clone(), rbac, config.clone(), events);
    let schema = build_schema(&config, ctx.clone()).unwrap();
    opensourceheadlesscms::webhooks::spawn_worker(ctx.clone());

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
use axum::{extract::State as AxState, http::HeaderMap, routing::post};
use tokio::sync::mpsc;

#[derive(Debug)]
struct Received {
    headers: HeaderMap,
    body: String,
}

/// A local HTTP receiver; returns its URL and a channel of what it got.
async fn receiver(status: u16) -> (String, mpsc::UnboundedReceiver<Received>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let app = axum::Router::new()
        .route(
            "/hook",
            post(
                move |AxState(tx): AxState<mpsc::UnboundedSender<Received>>,
                      headers: HeaderMap,
                      body: String| async move {
                    let _ = tx.send(Received { headers, body });
                    StatusCode::from_u16(status).unwrap()
                },
            ),
        )
        .with_state(tx);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/hook"), rx)
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Received>) -> Received {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("webhook not delivered in time")
        .unwrap()
}

#[tokio::test]
async fn config_hook_receives_signed_public_payloads() {
    let (url, mut rx) = receiver(200).await;
    let app = app_cfg(SecurityConfig::default(), RateLimitConfig::default(), |c| {
        c.server.webhooks = vec![opensourceheadlesscms::config::WebhookConfig {
            url: url.clone(),
            events: vec!["article.published".into(), "article.created".into()],
            secret: Some("topsecret".into()),
            content_types: vec![],
        }];
    })
    .await;
    let admin = login(&app, "admin@test.com").await;

    let v = gql(
        &app,
        Some(&admin),
        r#"mutation { createContent(type: "article", input: {title: "Hi", slug: "hi", internalNotes: "private"}) { id } }"#,
    )
    .await;
    let id = v["data"]["createContent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let got = next(&mut rx).await;
    assert_eq!(got.headers["x-cms-event"], "article.created");
    let payload: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(payload["id"], id.as_str());
    assert_eq!(payload["item"]["fields"]["title"], "Hi");
    assert!(
        !got.body.contains("private"),
        "restricted fields never leave: {}",
        got.body
    );

    // Signature: t=<ts>,sha256=HMAC(secret, "<ts>.<body>")
    let sig = got.headers["x-cms-signature"].to_str().unwrap();
    let t: i64 = sig
        .split(',')
        .next()
        .unwrap()
        .trim_start_matches("t=")
        .parse()
        .unwrap();
    assert_eq!(
        sig,
        opensourceheadlesscms::webhooks::signature("topsecret", t, &got.body)
    );

    gql(
        &app,
        Some(&admin),
        &format!(r#"mutation {{ transitionContent(type: "article", id: "{id}", toState: "published") {{ status }} }}"#),
    )
    .await;
    let got = next(&mut rx).await;
    assert_eq!(got.headers["x-cms-event"], "article.published");
    let payload: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(payload["previous_status"], "draft");
    // article.transitioned was not subscribed, so nothing else arrives.
    assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv())
        .await
        .is_err());
}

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

#[tokio::test]
async fn admin_hooks_are_managed_and_guarded_against_private_targets() {
    let (url, mut rx) = receiver(204).await;
    let app = app().await;
    let admin = login(&app, "admin@test.com").await;
    let editor = login(&app, "editor@test.com").await;

    let body = json!({"name": "Rebuild", "url": url, "events": ["*.published"]});
    let (status, _) = send(
        &app,
        "POST",
        "/api/admin/webhooks",
        Some(&editor),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app,
        "POST",
        "/api/admin/webhooks",
        Some(&admin),
        Some(json!({"name": "x", "url": url, "events": ["nope"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, hook) = send(
        &app,
        "POST",
        "/api/admin/webhooks",
        Some(&admin),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{hook}");
    assert!(hook["secret"].as_str().unwrap().starts_with("whsec_"));
    let id = hook["id"].as_str().unwrap().to_string();

    let (_, list) = send(&app, "GET", "/api/admin/webhooks", Some(&admin), None).await;
    assert_eq!(list["webhooks"].as_array().unwrap().len(), 1);
    assert!(
        list["webhooks"][0].get("secret").is_none(),
        "secret is never listed"
    );

    // 127.0.0.1 is refused for admin-made hooks by default.
    let (_, res) = send(
        &app,
        "POST",
        &format!("/api/admin/webhooks/{id}/test"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(res["ok"], false);
    assert!(res["error"].as_str().unwrap().contains("private"), "{res}");
    assert!(tokio::time::timeout(Duration::from_millis(200), rx.recv())
        .await
        .is_err());

    let (status, _) = send(
        &app,
        "DELETE",
        &format!("/api/admin/webhooks/{id}"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = send(&app, "GET", "/api/admin/webhooks", Some(&admin), None).await;
    assert_eq!(list["webhooks"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn allowed_private_targets_get_pings_and_events() {
    let (url, mut rx) = receiver(200).await;
    let app = app_with(
        SecurityConfig {
            webhook_allow_private_targets: true,
            ..Default::default()
        },
        RateLimitConfig::default(),
    )
    .await;
    let admin = login(&app, "admin@test.com").await;
    let (_, hook) = send(
        &app,
        "POST",
        "/api/admin/webhooks",
        Some(&admin),
        Some(json!({"name": "Local", "url": url, "events": ["article.*"], "content_types": ["article"]})),
    )
    .await;
    let id = hook["id"].as_str().unwrap().to_string();
    let secret = hook["secret"].as_str().unwrap().to_string();

    let (_, res) = send(
        &app,
        "POST",
        &format!("/api/admin/webhooks/{id}/test"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(res["ok"], true, "{res}");
    let ping = next(&mut rx).await;
    assert_eq!(ping.headers["x-cms-event"], "ping");

    seed(&app, "x", "draft", "").await; // store writes don't emit events
    let item = app.store.get_by_slug("article", "x").await.unwrap();
    gql(
        &app,
        Some(&admin),
        &format!(
            r#"mutation {{ deleteContent(type: "article", id: "{}") }}"#,
            item.id
        ),
    )
    .await;
    let got = next(&mut rx).await;
    assert_eq!(got.headers["x-cms-event"], "article.deleted");
    let sig = got.headers["x-cms-signature"].to_str().unwrap();
    let t: i64 = sig
        .split(',')
        .next()
        .unwrap()
        .trim_start_matches("t=")
        .parse()
        .unwrap();
    assert_eq!(
        sig,
        opensourceheadlesscms::webhooks::signature(&secret, t, &got.body)
    );

    // The last delivery is recorded on the hook.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, list) = send(&app, "GET", "/api/admin/webhooks", Some(&admin), None).await;
    assert_eq!(list["webhooks"][0]["last_status"], 200);
}

#[tokio::test]
async fn hooks_only_reach_types_their_maker_can_read() {
    let app = app_cfg(SecurityConfig::default(), RateLimitConfig::default(), |c| {
        // A second type the editor can't read, and webhook rights for the editor.
        let mut memo = c.content_types["article"].clone();
        memo.name = "memo".into();
        c.content_types.insert("memo".into(), memo);
        c.roles.get_mut("editor").unwrap().permissions.insert(
            "webhooks".into(),
            ContentPermissions {
                create: true,
                read: true,
                update: false,
                delete: false,
                fields: HashMap::new(),
            },
        );
    })
    .await;
    let editor = login(&app, "editor@test.com").await;
    let hook = |events: Value, types: Value| json!({ "name": "h", "url": "https://hooks.example.com/x", "events": events, "content_types": types });
    for (events, types) in [
        (json!(["*"]), json!([])),
        (json!(["memo.*"]), json!([])),
        (json!(["*.published"]), json!(["memo"])),
    ] {
        let (s, v) = send(
            &app,
            "POST",
            "/api/admin/webhooks",
            Some(&editor),
            Some(hook(events.clone(), types)),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{events}: {v}");
    }
    for (events, types) in [
        (json!(["article.*"]), json!([])),
        (json!(["*"]), json!(["article"])),
    ] {
        let (s, v) = send(
            &app,
            "POST",
            "/api/admin/webhooks",
            Some(&editor),
            Some(hook(events.clone(), types)),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{events}: {v}");
    }
}
