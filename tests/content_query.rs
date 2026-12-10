//! Content API: filter, order, fields and include.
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
            field("tags", None),
            field("views", None),
            field("featured", None),
            FieldConfig {
                field_type: FieldType::Relation,
                target: Some("user".into()),
                cardinality: "many".into(),
                ..field("authors", None)
            },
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
    // CMS_TEST_POSTGRES_URL runs these against PostgreSQL (use --test-threads=1).
    let store: Box<dyn ContentStore> = match std::env::var("CMS_TEST_POSTGRES_URL") {
        Ok(url) => {
            let pg = opensourceheadlesscms::db::PostgresStore::new(&url, "migrations/postgres")
                .await
                .unwrap();
            pg.run_migrations().await.unwrap();
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            sqlx::query("TRUNCATE _cms_content, _cms_content_versions, _cms_users CASCADE")
                .execute(&pool)
                .await
                .unwrap();
            Box::new(pg)
        }
        Err(_) => {
            let s = SqliteStore::new("sqlite://:memory:", "migrations/sqlite")
                .await
                .unwrap();
            s.run_migrations().await.unwrap();
            Box::new(s)
        }
    };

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

    let store: Arc<dyn ContentStore> = Arc::from(store);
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
async fn put(app: &App, slug: &str, status: &str, extra: Vec<(&str, FieldValue)>) {
    let mut fields = HashMap::from([
        (
            "title".to_string(),
            FieldValue::Text(format!("Post {slug}")),
        ),
        ("slug".to_string(), FieldValue::Text(slug.to_string())),
        (
            "internal_notes".to_string(),
            FieldValue::Text(format!("secret-{slug}")),
        ),
    ]);
    for (k, v) in extra {
        fields.insert(k.to_string(), v);
    }
    app.store
        .create(
            "article",
            ContentData {
                fields,
                status: Some(status.into()),
                scheduled_at: None,
            },
            "seed",
        )
        .await
        .unwrap();
}

fn tags(t: &[&str]) -> FieldValue {
    FieldValue::List(t.iter().map(|s| FieldValue::Text(s.to_string())).collect())
}

async fn fixture() -> App {
    let app = app().await;
    let admin = app.store.get_user_by_email("admin@test.com").await.unwrap();
    put(
        &app,
        "a",
        "published",
        vec![
            ("tags", tags(&["news", "rust"])),
            ("views", FieldValue::Number(50.0)),
            ("featured", FieldValue::Bool(true)),
            ("authors", FieldValue::Relation(vec![admin.id.clone()])),
        ],
    )
    .await;
    put(
        &app,
        "b",
        "published",
        vec![
            ("tags", tags(&["news"])),
            ("views", FieldValue::Number(5.0)),
            ("featured", FieldValue::Bool(false)),
        ],
    )
    .await;
    put(
        &app,
        "c",
        "published",
        vec![
            ("tags", tags(&["go"])),
            ("views", FieldValue::Number(500.0)),
        ],
    )
    .await;
    put(
        &app,
        "d",
        "draft",
        vec![
            ("tags", tags(&["news"])),
            ("views", FieldValue::Number(999.0)),
        ],
    )
    .await;
    app
}

fn slugs(body: &Value) -> Vec<String> {
    body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{body}"))
        .iter()
        .map(|i| i["fields"]["slug"].as_str().unwrap_or("?").to_string())
        .collect()
}

/// Percent-encode what a URI can't carry raw, keeping `&`, `=`, `+` and existing escapes.
fn enc(q: &str) -> String {
    q.bytes()
        .map(|b| match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'&'
            | b'='
            | b'+'
            | b'%'
            | b','
            | b':' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn list(app: &App, q: &str) -> (StatusCode, Value) {
    let (s, b, _) = get(app, &format!("/api/v1/article?{}", enc(q)), None).await;
    (s, b)
}

#[tokio::test]
async fn filters_match_scalars_lists_and_ranges() {
    let app = fixture().await;
    let cases: &[(&str, &[&str])] = &[
        ("filter=tags:news&order=slug", &["a", "b"]),
        ("filter=tags:[go,rust]&order=slug", &["a", "c"]),
        ("filter=tags:-news&order=slug", &["c"]),
        ("filter=views:>10&order=views%20desc", &["c", "a"]),
        ("filter=views:<=5", &["b"]),
        ("filter=featured:true", &["a"]),
        ("filter=featured:null&order=slug", &["c"]),
        ("filter=title:~'POST%20B'", &["b"]),
        ("filter=tags:news%2Bviews:>10", &["a"]),
        ("filter=tags:news+views:>10", &["a"]), // '+' decoded to a space still means AND
        ("filter=(tags:go,featured:true)%2Bviews:>100", &["c"]),
        ("filter=slug:c,slug:b&order=slug%20desc", &["c", "b"]),
    ];
    for (q, want) in cases {
        let (status, body) = list(&app, q).await;
        assert_eq!(status, StatusCode::OK, "{q}: {body}");
        assert_eq!(slugs(&body), *want, "{q}");
        assert_eq!(body["total"], want.len(), "{q}");
    }
}

#[tokio::test]
async fn drafts_stay_hidden_whatever_the_filter() {
    let app = fixture().await;
    let (_, body) = list(&app, "filter=views:999").await;
    assert!(slugs(&body).is_empty());
    let (_, body) = list(&app, "filter=status:draft").await;
    assert!(slugs(&body).is_empty());
}

#[tokio::test]
async fn restricted_and_unknown_fields_are_rejected() {
    let app = fixture().await;
    for q in [
        "filter=internal_notes:secret-a", // would leak through yes/no answers
        "filter=nope:1",
        "order=internal_notes",
        "fields=internal_notes",
        "include=title",
        "filter=title:'unterminated",
    ] {
        let (status, body) = list(&app, q).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
        assert!(body["error"].is_string());
    }
    // An admin may filter on what they can read.
    let token = login(&app, "admin@test.com").await;
    let (status, body, _) = get(
        &app,
        "/api/v1/article?filter=internal_notes:secret-a",
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(slugs(&body), vec!["a"]);
}

#[tokio::test]
async fn fields_and_include_shape_the_output() {
    let app = fixture().await;
    let (_, body) = list(
        &app,
        "filter=slug:a&fields=title,slug,authors&include=authors",
    )
    .await;
    let item = &body["items"][0];
    let fields = item["fields"].as_object().unwrap();
    assert_eq!(fields.len(), 3, "{item}");
    assert_eq!(item["id"].is_string(), true, "system attributes stay");
    let author = &fields["authors"][0];
    assert_eq!(author["display_name"], "Admin");
    assert!(
        author.get("email").is_none(),
        "no emails in public profiles"
    );

    let (status, one, _) = get(&app, "/api/v1/article/a?fields=title&include=authors", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["fields"].as_object().unwrap().len(), 1);
}

#[tokio::test]
async fn results_are_cached_per_query() {
    let app = fixture().await;
    let (_, news) = list(&app, "filter=tags:news&order=slug").await;
    let (_, go) = list(&app, "filter=tags:go").await;
    assert_ne!(slugs(&news), slugs(&go));
}

#[tokio::test]
async fn graphql_content_list_takes_filter_and_order() {
    let app = fixture().await;
    let token = login(&app, "admin@test.com").await;
    let v = gql(
        &app,
        Some(&token),
        r#"{ contentList(type: "article", status: "published", filter: "tags:news", order: "slug desc") { fields } }"#,
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
    let got: Vec<&str> = v["data"]["contentList"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["fields"]["slug"].as_str().unwrap())
        .collect();
    assert_eq!(got, vec!["b", "a"]);
    let bad = gql(
        &app,
        Some(&token),
        r#"{ contentList(type: "article", filter: "nope:1") { id } }"#,
    )
    .await;
    assert!(bad["errors"].is_array());
}

#[tokio::test]
async fn unquoted_numbers_match_text_fields() {
    let app = fixture().await;
    // `views` is a text field holding numbers: equality matches either form.
    let (_, body) = list(&app, "filter=views:50").await;
    assert_eq!(slugs(&body), vec!["a"]);
    let (_, body) = list(&app, "filter=views:-50&order=slug").await;
    assert!(!slugs(&body).contains(&"a".to_string()));
}
