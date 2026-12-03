//! One GraphQL request is one trace: the HTTP server span (continuing the caller's
//! `traceparent`), async-graphql's parse/validation/execute/field spans, and the database
//! calls with their SQL. REST routes get a server span too, and the request and GraphQL
//! metrics are recorded.
//!
//! Exports to in-memory exporters instead of OTLP. A single test, because it installs the
//! global subscriber, propagator and meter provider.

use argon2::{password_hash::SaltString, Argon2, PasswordHasher};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use opensourceheadlesscms::{
    cache::{MokaCache, TwoLayerCache},
    config::{
        CmsConfig, ContentPermissions, DatabaseConfig, DatabaseDriver, RoleConfig, ServerConfig,
    },
    core::ContentStore,
    db::SqliteStore,
    http::{build_router, router::RouterConfig},
    rbac::RbacEngine,
    schema::{build_schema_with, SchemaContext},
};
use opentelemetry::trace::{SpanId, SpanKind, TraceId, TracerProvider as _};
use opentelemetry::{KeyValue, Value};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use rand_core::OsRng;
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tower::ServiceExt;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer};

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const CALLER_SPAN_ID: &str = "00f067aa0ba902b7";

fn attr<'a>(span: &'a SpanData, key: &str) -> Option<&'a Value> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| &kv.value)
}

async fn build_app() -> (axum::Router, String) {
    let store = SqliteStore::new("sqlite://:memory:", "migrations/sqlite")
        .await
        .unwrap();
    store.run_migrations().await.unwrap();
    let password = "test-password";
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .unwrap()
        .to_string();
    store
        .create_user("admin@test.com", "Admin", &hash, vec!["admin".into()])
        .await
        .unwrap();
    let store: Arc<dyn ContentStore> = Arc::new(store);
    let cache = Arc::new(TwoLayerCache::new(MokaCache::new(
        1000,
        Duration::from_secs(60),
    )));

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
    let config = Arc::new(CmsConfig {
        server: ServerConfig {
            http_port: 8080,
            grpc_port: 50051,
            jwt_secret: "test-jwt-secret".into(),
            env: "test".into(),
            database: DatabaseConfig {
                driver: DatabaseDriver::Sqlite,
                url: Some("sqlite://:memory:".into()),
                auto_migrate: false,
                cf_account_id: None,
                cf_database_id: None,
                cf_api_token: None,
            },
            cache: Default::default(),
            flatfile: Default::default(),
            config_dirs: Default::default(),
            webhooks: vec![],
            rate_limit: Default::default(),
            media: Default::default(),
            security: Default::default(),
            oidc: None,
            globals: Default::default(),
            telemetry: Default::default(),
        },
        content_types: HashMap::new(),
        workflows: HashMap::new(),
        roles: HashMap::from([("admin".to_string(), admin)]),
        globals: HashMap::new(),
    });

    let rbac: Arc<dyn opensourceheadlesscms::core::PermissionEngine> =
        Arc::new(RbacEngine::new(&config));
    let events = Arc::new(opensourceheadlesscms::core::EventBus::new());
    let ctx_template =
        SchemaContext::new(store.clone(), cache.clone(), rbac, config.clone(), events);
    let schema = build_schema_with(&config, ctx_template.clone(), true).unwrap();

    let router = build_router(RouterConfig {
        store,
        cache,
        schema,
        ctx_template,
        jwt_secret: "test-jwt-secret".into(),
        dev_mode: false,
        admin_ui_dir: None,
        security: Default::default(),
        rate_limit: Default::default(),
        oidc: None,
    });
    (router, password.to_string())
}

async fn login(app: &axum::Router, password: &str) -> String {
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"email": "admin@test.com", "password": password}).to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    v["access_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn graphql_request_is_one_trace_down_to_the_sql() {
    let spans = InMemorySpanExporter::default();
    let tracer_provider = SdkTracerProvider::builder()
        .with_simple_exporter(spans.clone())
        .build();
    let metrics = InMemoryMetricExporter::default();
    let meter_provider = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(metrics.clone()).build())
        .build();
    opentelemetry::global::set_meter_provider(meter_provider.clone());
    opensourceheadlesscms::telemetry::set_enabled();
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    // The same filter the service uses for the trace exporter.
    tracing_subscriber::registry()
        .with(
            tracing_opentelemetry::layer()
                .with_tracer(tracer_provider.tracer("test"))
                .with_filter(EnvFilter::new(
                    "info,sqlx::query=debug,cms_otel=debug,tower_http=off",
                )),
        )
        .init();

    let (app, password) = build_app().await;
    let token = login(&app, &password).await;
    spans.reset();

    // GraphQL, continuing a caller's trace.
    let req = Request::builder()
        .method("POST")
        .uri("/graphql")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .header("traceparent", format!("00-{TRACE_ID}-{CALLER_SPAN_ID}-01"))
        .body(Body::from(
            json!({
                "query": "query GetArticle { content(type: \"article\", id: \"nope\") { id } }",
                "operationName": "GetArticle",
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // REST, with no caller trace.
    let req = Request::builder()
        .uri("/api/v1/article/hello-world")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let req = Request::builder()
        .uri("/api/v1/search?q=hello")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let finished = spans.get_finished_spans().unwrap();
    let trace_id = TraceId::from_hex(TRACE_ID).unwrap();
    let trace: Vec<&SpanData> = finished
        .iter()
        .filter(|s| s.span_context.trace_id() == trace_id)
        .collect();
    let by_id: HashMap<SpanId, &SpanData> = trace
        .iter()
        .map(|s| (s.span_context.span_id(), *s))
        .collect();
    let names: Vec<&str> = trace.iter().map(|s| s.name.as_ref()).collect();
    let find = |name: &str| {
        *trace
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no {name:?} span in the trace; spans: {names:?}"))
    };
    let descends_from = |span: &SpanData, ancestor: &SpanData| {
        let mut parent = span.parent_span_id;
        while let Some(p) = by_id.get(&parent) {
            if p.span_context.span_id() == ancestor.span_context.span_id() {
                return true;
            }
            parent = p.parent_span_id;
        }
        false
    };

    // The server span is the caller's child and carries route, status and operation.
    let server = find("POST /graphql");
    assert_eq!(server.span_kind, SpanKind::Server);
    assert_eq!(
        server.parent_span_id,
        SpanId::from_hex(CALLER_SPAN_ID).unwrap()
    );
    assert!(server.parent_span_is_remote);
    assert_eq!(attr(server, "http.route"), Some(&Value::from("/graphql")));
    assert_eq!(
        attr(server, "http.request.method"),
        Some(&Value::from("POST"))
    );
    assert_eq!(
        attr(server, "http.response.status_code"),
        Some(&Value::I64(200))
    );
    assert_eq!(
        attr(server, "graphql.operation.name"),
        Some(&Value::from("GetArticle"))
    );
    assert_eq!(
        attr(server, "graphql.operation.type"),
        Some(&Value::from("query"))
    );

    // async-graphql's own spans sit under it, the resolver under those.
    for name in ["request", "parse", "validation", "execute", "field"] {
        assert!(
            descends_from(find(name), server),
            "{name} is not under the server span"
        );
    }
    let field = find("field");

    // The resolver's database call is a client span with the SQL as a span event, and
    // the auth middleware's session lookup is in the same trace.
    let db_get = find("db.get");
    assert_eq!(db_get.span_kind, SpanKind::Client);
    assert_eq!(attr(db_get, "db.system"), Some(&Value::from("sqlite")));
    assert_eq!(attr(db_get, "db.operation"), Some(&Value::from("get")));
    assert!(
        descends_from(db_get, field),
        "db.get is not under the resolver"
    );
    let sql_events: Vec<_> = db_get
        .events
        .events
        .iter()
        .filter(|e| {
            e.attributes
                .iter()
                .any(|kv| kv.key.as_str() == "summary" || kv.key.as_str() == "db.statement")
        })
        .collect();
    assert!(
        !sql_events.is_empty(),
        "no sqlx query event on db.get: {:?}",
        db_get.events.events
    );
    assert!(descends_from(find("db.get_auth_state"), server));

    // The REST route has its own trace, labelled with the route template.
    let rest = finished
        .iter()
        .find(|s| s.name == "GET /api/v1/{type}/{slug}")
        .expect("no server span for the REST route");
    assert_ne!(rest.span_context.trace_id(), trace_id);
    assert_eq!(
        attr(rest, "http.response.status_code"),
        Some(&Value::I64(404))
    );
    let search = finished
        .iter()
        .find(|s| s.name == "GET /api/v1/search")
        .expect("no server span for the search route");
    assert!(finished
        .iter()
        .any(|s| s.name == "db.search"
            && s.span_context.trace_id() == search.span_context.trace_id()));

    // Metrics: request duration by route, and the GraphQL operation by name.
    meter_provider.force_flush().unwrap();
    let exported = metrics.get_finished_metrics().unwrap();
    let mut points: HashMap<String, Vec<Vec<KeyValue>>> = HashMap::new();
    for rm in &exported {
        for sm in rm.scope_metrics() {
            for m in sm.metrics() {
                let attrs: Vec<Vec<KeyValue>> = match m.data() {
                    AggregatedMetrics::F64(MetricData::Histogram(h)) => h
                        .data_points()
                        .map(|p| p.attributes().cloned().collect())
                        .collect(),
                    AggregatedMetrics::U64(MetricData::Sum(s)) => s
                        .data_points()
                        .map(|p| p.attributes().cloned().collect())
                        .collect(),
                    _ => continue,
                };
                points
                    .entry(m.name().to_string())
                    .or_default()
                    .extend(attrs);
            }
        }
    }
    let has = |metric: &str, want: &[KeyValue]| {
        points
            .get(metric)
            .is_some_and(|ps| ps.iter().any(|p| want.iter().all(|w| p.contains(w))))
    };
    assert!(
        has(
            "http.server.request.duration",
            &[
                KeyValue::new("http.route", "/graphql"),
                KeyValue::new("http.response.status_code", 200i64),
            ]
        ),
        "{points:?}"
    );
    assert!(
        has(
            "graphql.server.operations",
            &[
                KeyValue::new("graphql.operation.type", "query"),
                KeyValue::new("graphql.operation.name", "GetArticle"),
            ]
        ),
        "{points:?}"
    );
}
