//! Metric instruments, recording into the global meter provider that `telemetry::init`
//! installs. With telemetry off there are none, and nothing is recorded.
//!
//! Attributes are kept low-cardinality: routes are axum's matched route templates, and
//! GraphQL operation names go through [`operation_name_attr`].

use opentelemetry::metrics::{Counter, Histogram};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// OTel semantic-convention buckets for `http.server.request.duration` (seconds).
const HTTP_DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

pub struct Instruments {
    /// `http.server.request.duration`: `http.request.method`, `http.route`,
    /// `http.response.status_code`.
    pub http_server_duration: Histogram<f64>,
    /// `graphql.server.operations`: `graphql.operation.type`, `graphql.operation.name`,
    /// `error` (true when the response carried any errors).
    pub graphql_operations: Counter<u64>,
    /// `graphql.server.errors`: errors in GraphQL responses, by operation.
    pub graphql_errors: Counter<u64>,
    /// `graphql.server.operation.duration`: by operation type and name (seconds).
    pub graphql_duration: Histogram<f64>,
}

/// The instruments, or `None` while telemetry is off.
pub fn instruments() -> Option<&'static Instruments> {
    if !super::is_enabled() {
        return None;
    }
    static INSTRUMENTS: OnceLock<Instruments> = OnceLock::new();
    Some(INSTRUMENTS.get_or_init(|| {
        let meter = opentelemetry::global::meter(env!("CARGO_PKG_NAME"));
        Instruments {
            http_server_duration: meter
                .f64_histogram("http.server.request.duration")
                .with_unit("s")
                .with_description("Duration of inbound HTTP requests")
                .with_boundaries(HTTP_DURATION_BUCKETS.to_vec())
                .build(),
            graphql_operations: meter
                .u64_counter("graphql.server.operations")
                .with_description("GraphQL operations executed")
                .build(),
            graphql_errors: meter
                .u64_counter("graphql.server.errors")
                .with_description("Errors returned in GraphQL responses")
                .build(),
            graphql_duration: meter
                .f64_histogram("graphql.server.operation.duration")
                .with_unit("s")
                .with_description("Duration of GraphQL operations, parse to response")
                .with_boundaries(HTTP_DURATION_BUCKETS.to_vec())
                .build(),
        }
    }))
}

/// Distinct GraphQL operation names reported as themselves; later ones become `_OTHER`.
const MAX_OPERATION_NAMES: usize = 200;

/// The `graphql.operation.name` metric attribute for a client-chosen operation name.
/// Clients pick these names, so to bound cardinality only well-formed names are kept, and
/// only the first [`MAX_OPERATION_NAMES`] distinct ones; anything else is `_OTHER`.
/// Unnamed operations are `anonymous`.
pub fn operation_name_attr(name: Option<&str>) -> String {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    operation_name_attr_in(
        SEEN.get_or_init(Default::default),
        MAX_OPERATION_NAMES,
        name,
    )
}

fn operation_name_attr_in(seen: &Mutex<HashSet<String>>, max: usize, name: Option<&str>) -> String {
    let Some(name) = name else {
        return "anonymous".to_string();
    };
    let well_formed = !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit();
    if !well_formed {
        return "_OTHER".to_string();
    }
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if seen.contains(name) {
        return name.to_string();
    }
    if seen.len() < max {
        seen.insert(name.to_string());
        return name.to_string();
    }
    "_OTHER".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_names_are_bounded() {
        let seen = Mutex::new(HashSet::new());
        let attr = |n| operation_name_attr_in(&seen, 2, n);
        assert_eq!(attr(None), "anonymous");
        assert_eq!(attr(Some("ListPosts")), "ListPosts");
        assert_eq!(attr(Some("get_post")), "get_post");
        // The cap is reached: new names collapse, known ones still report.
        assert_eq!(attr(Some("Third")), "_OTHER");
        assert_eq!(attr(Some("ListPosts")), "ListPosts");
        // Malformed names never take a slot.
        assert_eq!(attr(Some("")), "_OTHER");
        assert_eq!(attr(Some("1abc")), "_OTHER");
        assert_eq!(attr(Some("has space")), "_OTHER");
        assert_eq!(attr(Some(&"x".repeat(65))), "_OTHER");
    }
}
