//! GraphQL operation metrics, and the operation's type and name on the request's server
//! span. Installed (with async-graphql's own `Tracing` extension) only when telemetry is on.

use crate::http::telemetry::RequestSpan;
use crate::telemetry::metrics::{instruments, operation_name_attr};
use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery, NextRequest,
};
use async_graphql::parser::types::{ExecutableDocument, OperationType};
use async_graphql::{Response, ServerResult, Variables};
use opentelemetry::trace::Status;
use opentelemetry::KeyValue;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// Counts operations and errors by `graphql.operation.type` / `graphql.operation.name`.
pub struct GraphQLMetrics;

impl ExtensionFactory for GraphQLMetrics {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(MetricsExtension::default())
    }
}

/// One per request (`create` is called for every request).
#[derive(Default)]
struct MetricsExtension {
    /// The document's operations, from `parse_query`.
    operations: Mutex<Vec<(Option<String>, OperationType)>>,
    /// The operation that ran: set by `parse_query` for a one-operation document, and by
    /// `execute`, which knows which one the request picked.
    selected: Mutex<Option<(Option<String>, OperationType)>>,
}

fn type_label(ty: OperationType) -> &'static str {
    match ty {
        OperationType::Query => "query",
        OperationType::Mutation => "mutation",
        OperationType::Subscription => "subscription",
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[async_trait::async_trait]
impl Extension for MetricsExtension {
    async fn request(&self, ctx: &ExtensionContext<'_>, next: NextRequest<'_>) -> Response {
        let start = Instant::now();
        let response = next.run(ctx).await;
        let elapsed = start.elapsed().as_secs_f64();

        let selected = lock(&self.selected).clone();
        let (ty, name) = match &selected {
            Some((name, ty)) => (type_label(*ty), operation_name_attr(name.as_deref())),
            // The document did not parse, or did not say which operation to run.
            None => ("unknown", "unknown".to_string()),
        };
        let errors = response.errors.len() as u64;
        if let Some(m) = instruments() {
            let op_attrs = [
                KeyValue::new("graphql.operation.type", ty),
                KeyValue::new("graphql.operation.name", name),
            ];
            let mut attrs = op_attrs.to_vec();
            attrs.push(KeyValue::new("error", errors > 0));
            m.graphql_operations.add(1, &attrs);
            m.graphql_duration.record(elapsed, &attrs);
            if errors > 0 {
                m.graphql_errors.add(errors, &op_attrs);
            }
        }

        // The request's server span gets the operation name as sent (up to 128 chars):
        // span attributes are not aggregated, so they need no cardinality bound.
        let span = ctx
            .data_opt::<RequestSpan>()
            .map(|s| s.0.clone())
            .unwrap_or_else(tracing::Span::current);
        span.set_attribute("graphql.operation.type", ty);
        if let Some((Some(name), _)) = &selected {
            let name: String = name.chars().take(128).collect();
            span.set_attribute("graphql.operation.name", name);
        }
        if errors > 0 {
            span.set_attribute("graphql.errors", errors as i64);
            let first = response
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_default();
            span.set_status(Status::error(first));
        }
        response
    }

    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let doc = next.run(ctx, query, variables).await?;
        let ops: Vec<_> = doc
            .operations
            .iter()
            .map(|(name, op)| (name.map(|n| n.to_string()), op.node.ty))
            .collect();
        if let [only] = ops.as_slice() {
            *lock(&self.selected) = Some(only.clone());
        }
        *lock(&self.operations) = ops;
        Ok(doc)
    }

    async fn execute(
        &self,
        ctx: &ExtensionContext<'_>,
        operation_name: Option<&str>,
        next: NextExecute<'_>,
    ) -> Response {
        if let Some(wanted) = operation_name {
            let found = lock(&self.operations)
                .iter()
                .find(|(name, _)| name.as_deref() == Some(wanted))
                .cloned();
            if found.is_some() {
                *lock(&self.selected) = found;
            }
        }
        next.run(ctx, operation_name).await
    }
}
