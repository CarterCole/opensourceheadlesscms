# Telemetry (OpenTelemetry)

When enabled, every HTTP request produces an OTel trace, request and GraphQL
metrics are recorded, and the server's `tracing` log events are exported as OTel
log records carrying the trace and span id of the request they belong to. All
three go out over OTLP/HTTP (protobuf) to a collector or backend of your choice,
e.g. an OTel collector feeding VictoriaMetrics, VictoriaLogs and VictoriaTraces.
Disabled by default; without `[telemetry]` in `cms.toml` the server behaves and
logs exactly as before this feature existed.

## What gets traced

One GraphQL request is one trace, from the HTTP request down to the SQL:

```text
POST /graphql                     server span; continues the caller's `traceparent`
  ├─ db.get_auth_state            session lookup in the auth middleware
  └─ request                      async-graphql (operation type and name on the server span)
       ├─ parse                   `source` = the query, variables inlined
       ├─ validation
       └─ execute
            └─ field              one per resolver that returns an object or list
                 └─ db.get        client span, db.system = sqlite | postgresql
                      · sqlx::query events: the SQL text, rows, elapsed time
```

- **Server span**, every route (REST, GraphQL, auth, OIDC, admin UI): named
  `METHOD route`, with `http.request.method`, `http.route` (the route template,
  e.g. `/api/v1/{type}/{slug}`), `url.path` and `http.response.status_code`;
  status ERROR on 5xx. An incoming W3C `traceparent` header is honoured, so a
  caller's trace continues here; the sampler follows the caller's decision.
- **GraphQL**: async-graphql's `Tracing` extension adds `request`, `parse`,
  `validation`, `execute` and `field` spans (scalar fields are not traced). The
  server span gets `graphql.operation.type` and `graphql.operation.name`; if the
  response has errors, `graphql.errors` and status ERROR (the HTTP status stays 200).
- **Database**: every `ContentStore` call (SQLite and PostgreSQL) and the Redis
  globals store is a client span `db.<operation>` with `db.system` and
  `db.operation`. sqlx's per-query events become span events with the statement.
- **Outbound HTTP** (OIDC discovery, JWKS, token exchange): client spans, and
  `traceparent` is sent to the provider.
- **Scheduled publishing**: one `scheduler.publish_due` trace per minute.

## What gets measured

| Instrument | Type | Attributes |
|---|---|---|
| `http.server.request.duration` | histogram, s | `http.request.method`, `http.route`, `http.response.status_code` |
| `graphql.server.operations` | counter | `graphql.operation.type`, `graphql.operation.name`, `error` |
| `graphql.server.operation.duration` | histogram, s | as above |
| `graphql.server.errors` | counter: errors in responses | `graphql.operation.type`, `graphql.operation.name` |

Cardinality is bounded: routes are templates (never raw paths or ids), unknown
HTTP methods are `_OTHER`, and operation names are client-chosen, so only
well-formed names and only the first 200 distinct ones are kept; the rest are
`_OTHER`, unnamed operations are `anonymous`, documents that failed to parse
are `unknown`. VictoriaMetrics shows dots as underscores and adds unit and
type suffixes (e.g. `http_server_request_duration_seconds_bucket`).

## What gets logged

The existing `tracing::info!/warn!/error!` calls are exported as OTel log
records (filtered by `log_filter`), each carrying the trace and span id of the
request it happened in. Errors are logged with their full source chain (e.g. a
database or connection error and its cause). Panics are logged as ERROR records
with `exception.message`, `exception.stacktrace` (a backtrace) and
`code.location`, then printed to stderr as before. The exporter's own transport
crates (`opentelemetry*`, `hyper`, `reqwest`, `h2`, `tonic`) are never
exported, so exporting cannot feed back into itself. The stdout log is
unchanged. Log lines written while the config file is read, before telemetry
is set up, go to stdout only.

## Config

```toml
[telemetry]
enabled       = true
otlp_endpoint = "http://localhost:4318"   # OTLP/HTTP; /v1/traces, /v1/metrics, /v1/logs are appended
service_name  = "opensourceheadlesscms"
sample_ratio  = 1.0                       # fraction of new traces sampled, 0.0-1.0
log_filter    = "info"                    # RUST_LOG syntax, for exported log records only
```

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Turn export on. Off: no exporters, no OTel globals, logging exactly as before. |
| `otlp_endpoint` | `http://localhost:4318` | OTLP/HTTP base endpoint. |
| `service_name` | `opensourceheadlesscms` | `service.name` resource attribute (`service.version` is the crate version). |
| `sample_ratio` | `1.0` | Head sampling of traces that start here; a caller's `traceparent` decision is followed. Metrics and logs are never sampled. |
| `log_filter` | `info` | Which events become OTel log records. |

Environment variables override the file: `CMS_TELEMETRY_ENABLED=true|false`,
`OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, and `OTEL_SDK_DISABLED=true`
(turns export off). A collector that wants auth gets it from the standard
`OTEL_EXPORTER_OTLP_HEADERS=Authorization=Bearer%20<token>` (values URL-encoded).
The exporter speaks plain HTTP; put a collector on the same host or network
rather than pointing it at an `https://` endpoint.

## Shutdown

With telemetry on, the server stops on SIGINT or SIGTERM, gives open
connections (GraphQL subscriptions) up to 10 seconds, then flushes the trace,
metric and log batches. Batches are otherwise sent every few seconds, so a
process killed with SIGKILL loses the last few seconds.

## Local verification

```bash
docker run -d --name jaeger -p 16686:16686 -p 4318:4318 jaegertracing/all-in-one:latest
CMS_TELEMETRY_ENABLED=true cargo run
```

Send a GraphQL request, then open `http://localhost:16686` and search for
service `opensourceheadlesscms`. To continue a trace from a client, send
`traceparent: 00-<32 hex trace id>-<16 hex span id>-01` with the request.
