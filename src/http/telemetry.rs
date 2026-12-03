//! Server span and request metrics for every inbound HTTP request (REST, GraphQL, auth,
//! admin UI). The span continues a caller's trace from its `traceparent` header.

use crate::telemetry::{extract_context, metrics::instruments};
use axum::{
    extract::{MatchedPath, Request},
    http::Method,
    middleware::Next,
    response::Response,
};
use opentelemetry::KeyValue;
use std::time::Instant;
use tracing::{field::Empty, Instrument, Span};
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// The request's server span, put in the request extensions so handlers (the GraphQL one)
/// can add attributes to it whatever span is current.
#[derive(Clone)]
pub struct RequestSpan(pub Span);

/// The matched route as a low-cardinality label. A `nest_service` match ends in axum's
/// private catch-all parameter; that becomes `/*`.
pub fn route_label(matched: &str) -> String {
    match matched.find("/{*__private__axum") {
        Some(i) => format!("{}/*", &matched[..i]),
        None => matched.to_string(),
    }
}

/// `http.request.method`: the standard methods, anything else `_OTHER`.
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::CONNECT => "CONNECT",
        Method::OPTIONS => "OPTIONS",
        Method::TRACE => "TRACE",
        Method::PATCH => "PATCH",
        _ => "_OTHER",
    }
}

/// Middleware: one server span per request, `http.server.request.duration` recorded.
/// Added with `Router::layer`, so it runs after routing and sees `MatchedPath`.
pub async fn otel_http_middleware(mut request: Request, next: Next) -> Response {
    if !crate::telemetry::is_enabled() {
        return next.run(request).await;
    }
    let start = Instant::now();
    let method = method_label(request.method());
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| route_label(p.as_str()));
    let span_name = match &route {
        Some(r) => format!("{method} {r}"),
        None => method.to_string(),
    };

    let span = tracing::info_span!(
        target: "cms_otel::http",
        "http.server.request",
        otel.name = %span_name,
        otel.kind = "server",
        otel.status_code = Empty,
        http.request.method = method,
        http.route = Empty,
        url.path = request.uri().path(),
        http.response.status_code = Empty,
    );
    if !span.is_disabled() {
        if let Some(r) = &route {
            span.record("http.route", r.as_str());
        }
        let _ = span.set_parent(extract_context(request.headers()));
        request.extensions_mut().insert(RequestSpan(span.clone()));
    }

    let response = next.run(request).instrument(span.clone()).await;

    let status = response.status();
    span.record("http.response.status_code", i64::from(status.as_u16()));
    if status.is_server_error() {
        span.record("otel.status_code", "ERROR");
    }

    if let Some(m) = instruments() {
        let mut attrs = vec![
            KeyValue::new("http.request.method", method),
            KeyValue::new("http.response.status_code", i64::from(status.as_u16())),
        ];
        if let Some(r) = route {
            attrs.push(KeyValue::new("http.route", r));
        }
        m.http_server_duration
            .record(start.elapsed().as_secs_f64(), &attrs);
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_labels_are_templates() {
        assert_eq!(
            route_label("/api/v1/{type}/{slug}"),
            "/api/v1/{type}/{slug}"
        );
        assert_eq!(
            route_label("/admin/{*__private__axum_nest_tail_param}"),
            "/admin/*"
        );
    }

    #[test]
    fn unknown_methods_collapse() {
        assert_eq!(method_label(&Method::POST), "POST");
        assert_eq!(
            method_label(&Method::from_bytes(b"PROPFIND").unwrap()),
            "_OTHER"
        );
    }
}
