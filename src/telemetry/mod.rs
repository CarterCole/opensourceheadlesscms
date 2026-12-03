//! OpenTelemetry export of traces, metrics and logs over OTLP/HTTP (`[telemetry]`).
//!
//! Off by default. When off, the stdout log is set up exactly as it always was and nothing
//! is exported. See docs/telemetry.md for what is traced, measured and logged.
//!
//! The spans this crate adds for export (HTTP server and client spans, database calls,
//! panics) use targets under `cms_otel`, and the GraphQL extension's spans use
//! `async_graphql::graphql`. Both are switched off for the stdout log, so its output is
//! the same with telemetry on or off.

pub mod metrics;

use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::TelemetryConfig;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use opentelemetry::propagation::{Extractor, Injector};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::KeyValue;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::filter::{filter_fn, FilterExt};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Spans and events always sent to the trace exporter (span events carry the SQL text of
/// each `sqlx::query`). The transport crates are excluded separately, see [`is_transport`].
const TRACE_FILTER: &str = "info,sqlx::query=debug,cms_otel=debug,tower_http=off";

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether export is on. When it is off, nothing touches the OTel globals at all (even
/// the no-op meter logs that it was used), which keeps the stdout log unchanged.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Marks export as on; `init` does this. Exposed for tests (and embedders) that install
/// their own subscriber and OTel providers instead of calling `init`.
pub fn set_enabled() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// The filter for the stdout log: what it always was, plus the export-only targets off.
pub fn stdout_filter() -> anyhow::Result<EnvFilter> {
    Ok(EnvFilter::from_default_env()
        .add_directive("cms=info".parse()?)
        .add_directive("cms_otel=off".parse()?)
        .add_directive("async_graphql::graphql=off".parse()?))
}

/// True for events from the exporter's own transport stack. They must never reach the
/// OTel layers: exporting a record would log, which would be exported, and so on.
fn is_transport(target: &str) -> bool {
    const TRANSPORT: &[&str] = &["opentelemetry", "hyper", "reqwest", "h2", "tonic"];
    TRANSPORT.iter().any(|t| {
        target
            .strip_prefix(t)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', ':']))
    })
}

/// The OTLP/HTTP URL for one signal (`traces`, `metrics` or `logs`) under the base
/// endpoint. opentelemetry-otlp uses an endpoint passed to `with_endpoint` exactly as
/// given, so without this every signal would be POSTed to the collector's root.
pub fn otlp_signal_url(base: &str, signal: &str) -> String {
    let base = base.trim_end_matches('/');
    let suffix = format!("/v1/{signal}");
    if base.ends_with(&suffix) {
        base.to_string()
    } else {
        format!("{base}{suffix}")
    }
}

/// Applies the standard OTel environment variables over the config file:
/// `OTEL_SDK_DISABLED=true` turns export off, `OTEL_EXPORTER_OTLP_ENDPOINT` and
/// `OTEL_SERVICE_NAME` replace the endpoint and service name. `CMS_TELEMETRY_ENABLED`
/// (`true`/`false`) turns export on or off, like the other `CMS_*` overrides.
pub fn apply_env(cfg: &mut TelemetryConfig, var: impl Fn(&str) -> Option<String>) {
    let truthy = |v: &str| matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
    if let Some(v) = var("CMS_TELEMETRY_ENABLED") {
        cfg.enabled = truthy(&v);
    }
    if let Some(v) = var("OTEL_EXPORTER_OTLP_ENDPOINT").filter(|v| !v.trim().is_empty()) {
        cfg.otlp_endpoint = v.trim().to_string();
    }
    if let Some(v) = var("OTEL_SERVICE_NAME").filter(|v| !v.trim().is_empty()) {
        cfg.service_name = v.trim().to_string();
    }
    if var("OTEL_SDK_DISABLED").is_some_and(|v| truthy(&v)) {
        cfg.enabled = false;
    }
}

/// The OTel providers, kept until shutdown so their batches can be flushed.
pub struct OtelGuard {
    tracer_provider: SdkTracerProvider,
    meter_provider: SdkMeterProvider,
    logger_provider: SdkLoggerProvider,
}

impl OtelGuard {
    /// Flushes and shuts down all three providers. Blocks while the last batches are
    /// sent, so call it from a blocking context. Logs go last, so records emitted while
    /// the others shut down still get out.
    pub fn shutdown(self) {
        if let Err(e) = self.tracer_provider.shutdown() {
            eprintln!("telemetry: shutting down the tracer provider: {e}");
        }
        if let Err(e) = self.meter_provider.shutdown() {
            eprintln!("telemetry: shutting down the meter provider: {e}");
        }
        if let Err(e) = self.logger_provider.shutdown() {
            eprintln!("telemetry: shutting down the logger provider: {e}");
        }
    }
}

/// Installs the global `tracing` subscriber. With `enabled = false` this is the stdout
/// log alone, as before telemetry existed; otherwise the stdout log plus OTLP trace,
/// metric and log export.
pub fn init(cfg: &TelemetryConfig) -> anyhow::Result<Option<OtelGuard>> {
    use anyhow::Context as _;

    if !cfg.enabled {
        tracing_subscriber::fmt()
            .with_env_filter(stdout_filter()?)
            .init();
        return Ok(None);
    }

    set_enabled();
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());

    let resource = opentelemetry_sdk::Resource::builder()
        .with_service_name(cfg.service_name.clone())
        .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")))
        .build();

    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(otlp_signal_url(&cfg.otlp_endpoint, "traces"))
        .build()
        .context("building OTLP span exporter")?;
    let tracer_provider = SdkTracerProvider::builder()
        .with_batch_exporter(span_exporter)
        .with_resource(resource.clone())
        .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
            cfg.sample_ratio.clamp(0.0, 1.0),
        ))))
        .build();
    let tracer = tracer_provider.tracer(env!("CARGO_PKG_NAME"));

    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_endpoint(otlp_signal_url(&cfg.otlp_endpoint, "metrics"))
        .build()
        .context("building OTLP metric exporter")?;
    let meter_provider = SdkMeterProvider::builder()
        .with_periodic_exporter(metric_exporter)
        .with_resource(resource.clone())
        .build();
    opentelemetry::global::set_meter_provider(meter_provider.clone());

    let log_exporter = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_endpoint(otlp_signal_url(&cfg.otlp_endpoint, "logs"))
        .build()
        .context("building OTLP log exporter")?;
    let logger_provider = SdkLoggerProvider::builder()
        .with_batch_exporter(log_exporter)
        .with_resource(resource)
        .build();

    let not_transport = || filter_fn(|meta| !is_transport(meta.target()));
    let log_filter = EnvFilter::builder()
        .parse(&cfg.log_filter)
        .with_context(|| format!("invalid [telemetry] log_filter {:?}", cfg.log_filter))?;
    let trace_filter = EnvFilter::builder().parse(TRACE_FILTER)?;

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(stdout_filter()?))
        .with(
            tracing_opentelemetry::layer()
                .with_tracer(tracer)
                .with_filter(trace_filter.and(not_transport())),
        )
        .with(
            opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(
                &logger_provider,
            )
            .with_filter(log_filter.and(not_transport())),
        )
        .init();

    install_panic_hook();

    Ok(Some(OtelGuard {
        tracer_provider,
        meter_provider,
        logger_provider,
    }))
}

/// Also reports panics as error log records, with the message, location and a backtrace,
/// then runs the previous hook (which still prints to stderr).
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".to_string());
        let location = info.location().map(|l| l.to_string()).unwrap_or_default();
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::event!(
            target: "cms_otel::panic",
            tracing::Level::ERROR,
            exception.message = %message,
            exception.stacktrace = %backtrace,
            code.location = %location,
            "panic at {location}: {message}"
        );
        previous(info);
    }));
}

/// Reads W3C trace context out of HTTP headers.
pub struct HeaderExtractor<'a>(pub &'a HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(HeaderName::as_str).collect()
    }
}

/// Writes W3C trace context into HTTP headers.
pub struct HeaderInjector<'a>(pub &'a mut HeaderMap);

impl Injector for HeaderInjector<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(key.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            self.0.insert(name, value);
        }
    }
}

/// The caller's trace context from an inbound request's `traceparent` header (empty when
/// there is none, or when telemetry is off and no propagator is installed).
pub fn extract_context(headers: &HeaderMap) -> opentelemetry::Context {
    opentelemetry::global::get_text_map_propagator(|p| p.extract(&HeaderExtractor(headers)))
}

/// Headers carrying the current span's trace context (`traceparent`), for an outbound
/// request. Empty when telemetry is off.
pub fn trace_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !is_enabled() {
        return headers;
    }
    let cx = tracing::Span::current().context();
    opentelemetry::global::get_text_map_propagator(|p| {
        p.inject_context(&cx, &mut HeaderInjector(&mut headers))
    });
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::propagation::TextMapPropagator;
    use opentelemetry::trace::TraceContextExt;

    #[test]
    fn otlp_signal_url_appends_the_signal_path() {
        assert_eq!(
            otlp_signal_url("http://localhost:4318", "metrics"),
            "http://localhost:4318/v1/metrics"
        );
        assert_eq!(
            otlp_signal_url("http://c:4318/", "traces"),
            "http://c:4318/v1/traces"
        );
        assert_eq!(
            otlp_signal_url("http://c:4318/v1/logs", "logs"),
            "http://c:4318/v1/logs"
        );
    }

    #[test]
    fn transport_targets_are_recognised() {
        for t in [
            "opentelemetry",
            "opentelemetry_sdk::trace",
            "opentelemetry_otlp",
            "hyper_util::client",
            "reqwest::connect",
            "h2::codec",
            "tonic::transport",
        ] {
            assert!(is_transport(t), "{t}");
        }
        for t in [
            "opensourceheadlesscms::http",
            "sqlx::query",
            "hyperlocal",
            "tower_http::trace",
        ] {
            assert!(!is_transport(t), "{t}");
        }
    }

    #[test]
    fn env_vars_override_the_config() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            }
        };

        let mut cfg = TelemetryConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.service_name, "opensourceheadlesscms");
        apply_env(
            &mut cfg,
            env(&[
                ("CMS_TELEMETRY_ENABLED", "true"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
                ("OTEL_SERVICE_NAME", "cms-prod"),
            ]),
        );
        assert!(cfg.enabled);
        assert_eq!(cfg.otlp_endpoint, "http://collector:4318");
        assert_eq!(cfg.service_name, "cms-prod");

        apply_env(&mut cfg, env(&[("OTEL_SDK_DISABLED", "TRUE")]));
        assert!(!cfg.enabled);
    }

    #[test]
    fn traceparent_round_trips_through_headers() {
        let propagator = TraceContextPropagator::new();
        let mut inbound = HeaderMap::new();
        inbound.insert(
            "traceparent",
            HeaderValue::from_static("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
        );
        let cx = propagator.extract(&HeaderExtractor(&inbound));
        let span = cx.span();
        let sc = span.span_context();
        assert!(sc.is_remote());
        assert!(sc.is_sampled());
        assert_eq!(
            sc.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        assert_eq!(sc.span_id().to_string(), "00f067aa0ba902b7");

        let mut outbound = HeaderMap::new();
        propagator.inject_context(&cx, &mut HeaderInjector(&mut outbound));
        assert_eq!(
            outbound.get("traceparent").unwrap(),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        );
    }

    #[test]
    fn no_traceparent_means_no_parent() {
        let cx = TraceContextPropagator::new().extract(&HeaderExtractor(&HeaderMap::new()));
        assert!(!cx.span().span_context().is_valid());
    }
}
