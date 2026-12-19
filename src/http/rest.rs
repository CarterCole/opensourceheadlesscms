use crate::core::filter::{self, Filter, OrderBy};
use crate::core::{
    Action, AllowedFields, CacheLayer, CachedValue, CmsError, ContentItem, ContentStore, ListQuery,
    Pagination,
};
use crate::schema::SchemaContext;
use axum::{
    extract::{Extension, Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

/// Callers who are signed in *and* may read this content type can see non-published
/// items; everyone else (anonymous, or a role without read access) only ever sees
/// `published` content.
fn may_see_unpublished(ctx: &SchemaContext, content_type: &str) -> bool {
    ctx.is_authenticated() && ctx.can(Action::Read, content_type)
}

/// Fields that must be stripped from API responses for this caller.
///
/// Signed-in readers get their own role's deny-list. Anonymous callers have no role,
/// so they get the union of every role's read restrictions for the type: a field that
/// any role is barred from reading is never served publicly.
fn denied_fields(ctx: &SchemaContext, content_type: &str) -> Vec<String> {
    if may_see_unpublished(ctx, content_type) {
        return match ctx
            .rbac
            .allowed_fields(&ctx.user_roles, content_type, Action::Read)
        {
            AllowedFields::Except(d) => d,
            _ => vec![],
        };
    }
    public_denied_fields(ctx, content_type)
}

/// Fields hidden from the public (anonymous) view of a type.
pub fn public_denied_fields(ctx: &SchemaContext, content_type: &str) -> Vec<String> {
    // No roles: the engine's view already hides fields restricted by content-type
    // `access:` rules; then add anything a role's own deny-list restricts.
    let mut denied = match ctx.rbac.allowed_fields(&[], content_type, Action::Read) {
        AllowedFields::Except(d) => d,
        _ => vec![],
    };
    for role in ctx.config().roles.values() {
        if let Some(perms) = role.permissions_for(content_type) {
            for (name, fp) in &perms.fields {
                if !fp.read && !denied.contains(name) {
                    denied.push(name.clone());
                }
            }
        }
    }
    denied
}

pub(crate) fn strip_denied(item: &mut ContentItem, denied: &[String]) {
    item.fields.retain(|k, _| !denied.contains(k));
}

/// Who a cached response was built for. Signed-in readers see fields by role, so
/// their entries are kept apart by role set; everyone anonymous shares one.
fn audience(ctx: &SchemaContext, privileged: bool) -> String {
    if !privileged {
        return "pub".to_string();
    }
    let mut roles = ctx.user_roles.clone();
    roles.sort();
    format!("priv[{}]", roles.join(","))
}

/// Responses that depend on the caller's identity must never land in a shared cache.
fn cache_control(privileged: bool) -> &'static str {
    if privileged {
        "private, no-store"
    } else {
        "public, max-age=60"
    }
}

fn is_known_type(ctx: &SchemaContext, content_type: &str) -> bool {
    ctx.config().content_type(content_type).is_some()
}

#[derive(Clone)]
pub struct RestState {
    pub store: Arc<dyn ContentStore>,
    pub cache: Arc<dyn CacheLayer>,
}

#[derive(Deserialize)]
pub struct ListParams {
    pub status: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    /// Ghost-style alias for `per_page`.
    pub limit: Option<u32>,
    /// Filter expression, e.g. `tags:news+featured:true` (see `core::filter`).
    pub filter: Option<String>,
    /// Sort, e.g. `title asc,updated_at desc`.
    pub order: Option<String>,
    /// Only these content fields in each item, e.g. `title,slug`.
    pub fields: Option<String>,
    /// Expand these relation fields into objects, e.g. `authors`.
    pub include: Option<String>,
}

/// Parse and check `filter`/`order` against the fields this caller may read.
pub fn checked_query(
    ctx: &SchemaContext,
    content_type: &str,
    denied: &[String],
    filter: Option<&str>,
    order: Option<&str>,
) -> Result<(Option<Filter>, Vec<OrderBy>), String> {
    let ct = ctx
        .config()
        .content_type(content_type)
        .ok_or_else(|| "unknown content type".to_string())?;
    let allowed = |name: &str| {
        filter::is_column(name) || (ct.field(name).is_some() && !denied.iter().any(|d| d == name))
    };
    let filter = match filter.map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => {
            let mut parsed = filter::parse(f)?;
            if let Some(bad) = parsed.fields().into_iter().find(|n| !allowed(n)) {
                return Err(format!("filter: unknown field '{bad}'"));
            }
            parsed.numbers_as_text(&|name| {
                matches!(
                    ct.field(name).map(|f| &f.field_type),
                    Some(
                        crate::config::FieldType::Text
                            | crate::config::FieldType::Slug
                            | crate::config::FieldType::RichText
                            | crate::config::FieldType::Image
                    )
                )
            });
            Some(parsed)
        }
        None => None,
    };
    let order = match order {
        Some(o) => filter::parse_order(o)?,
        None => vec![],
    };
    if let Some(bad) = order.iter().find(|o| !allowed(&o.field)) {
        return Err(format!("order: unknown field '{}'", bad.field));
    }
    Ok((filter, order))
}

/// Check `fields` (readable content fields) and `include` (readable relation fields).
fn shape_params(
    ctx: &SchemaContext,
    content_type: &str,
    denied: &[String],
    fields: &Option<String>,
    include: &Option<String>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let ct = ctx
        .config()
        .content_type(content_type)
        .ok_or_else(|| "unknown content type".to_string())?;
    let readable = |n: &str| ct.field(n).is_some() && !denied.iter().any(|d| d == n);
    let only = split_names(fields);
    if let Some(bad) = only.iter().find(|n| !readable(n)) {
        return Err(format!("fields: unknown field '{bad}'"));
    }
    let include = split_names(include);
    for n in &include {
        let is_relation = ct
            .field(n)
            .is_some_and(|f| matches!(f.field_type, crate::config::FieldType::Relation));
        if !readable(n) || !is_relation {
            return Err(format!("include: '{n}' is not a relation field"));
        }
    }
    Ok((only, include))
}

fn bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

fn split_names(s: &Option<String>) -> Vec<String> {
    s.as_deref()
        .map(|s| {
            s.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .take(50)
                .collect()
        })
        .unwrap_or_default()
}

/// Replace the ids in `include`d relation fields with the related records, in serialized
/// items. Users become public profiles; content items appear only if this caller could read
/// them directly. Unknown or unreadable ids are dropped.
async fn expand_relations(
    state: &RestState,
    ctx: &SchemaContext,
    content_type: &str,
    items: &mut [serde_json::Value],
    include: &[String],
) {
    use serde_json::Value;
    let Some(ct) = ctx.config().content_type(content_type) else {
        return;
    };
    // Each distinct id is one database read; past this budget, ids are left unexpanded
    // (null) so one anonymous request can't cost thousands of reads.
    const MAX_LOOKUPS: usize = 500;
    let mut lookups = 0usize;
    for name in include {
        let Some(target) = ct.field(name).and_then(|f| f.target.clone()) else {
            continue;
        };
        let mut seen: std::collections::HashMap<String, Value> = Default::default();
        for item in items.iter_mut() {
            let Some(slot) = item
                .get_mut("fields")
                .and_then(|f| f.get_mut(name.as_str()))
            else {
                continue;
            };
            let ids: Vec<String> = match &*slot {
                Value::String(id) => vec![id.clone()],
                Value::Array(vals) => vals
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .take(100)
                    .collect(),
                _ => continue,
            };
            let mut out = vec![];
            for id in ids {
                if !seen.contains_key(&id) {
                    lookups += 1;
                    let v = if lookups > MAX_LOOKUPS {
                        Value::Null
                    } else if target == "user" {
                        match state.store.get_user(&id).await {
                            Ok(u) => serde_json::json!({
                                "id": u.id,
                                "display_name": u.display_name,
                                "bio": u.bio,
                                "avatar_url": u.avatar_url,
                            }),
                            Err(_) => Value::Null,
                        }
                    } else if ctx.config().content_type(&target).is_some() {
                        match state.store.get(&target, &id).await {
                            Ok(mut rel)
                                if rel.status == "published"
                                    || may_see_unpublished(ctx, &target) =>
                            {
                                strip_denied(&mut rel, &denied_fields(ctx, &target));
                                serde_json::to_value(&rel).unwrap_or_default()
                            }
                            _ => Value::Null,
                        }
                    } else {
                        Value::Null
                    };
                    seen.insert(id.clone(), v);
                }
                if let Some(v) = seen.get(&id).filter(|v| !v.is_null()) {
                    out.push(v.clone());
                }
            }
            *slot = Value::Array(out);
        }
    }
}

/// GET /api/v1/:type — list content (public, CDN-cacheable)
#[utoipa::path(
    get,
    path = "/api/v1/{type}",
    tag = "Content",
    params(
        ("type" = String, Path, description = "Content type name (e.g. `posts`, `pages`)"),
        ("status" = Option<String>, Query, description = "Filter by status (default: `published`)"),
        ("page" = Option<u32>, Query, description = "Page number, 1-indexed (default: 1)"),
        ("per_page" = Option<u32>, Query, description = "Items per page, max 100 (default: 20); `limit` is an alias"),
        ("filter" = Option<String>, Query, description = "Filter, e.g. `tags:news+views:>10`, `title:~'rust'`, `tags:[a,b]`, `status:-draft`; `+` AND, `,` OR, `( )` groups"),
        ("order" = Option<String>, Query, description = "Sort, e.g. `title asc,updated_at desc` (default `updated_at desc`)"),
        ("fields" = Option<String>, Query, description = "Only these content fields, e.g. `title,slug`"),
        ("include" = Option<String>, Query, description = "Expand relation fields into objects, e.g. `authors`"),
    ),
    responses(
        (status = 200, description = "Paginated list of content items", body = crate::http::openapi::ContentListResponse),
        (status = 400, description = "Bad filter, order, fields or include", body = crate::http::openapi::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::http::openapi::ErrorResponse),
    )
)]
pub async fn list_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(content_type): Path<String>,
    Query(params): Query<ListParams>,
) -> Response {
    if !is_known_type(&ctx, &content_type) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let page = params.page.unwrap_or(1).max(1);
    let per_page = params.per_page.or(params.limit).unwrap_or(20).clamp(1, 100);
    // Only privileged callers may ask for a status other than `published`.
    let status = if may_see_unpublished(&ctx, &content_type) {
        params
            .status
            .clone()
            .unwrap_or_else(|| "published".to_string())
    } else {
        "published".to_string()
    };
    let privileged = may_see_unpublished(&ctx, &content_type);
    let denied = denied_fields(&ctx, &content_type);
    let (filter, order) = match checked_query(
        &ctx,
        &content_type,
        &denied,
        params.filter.as_deref(),
        params.order.as_deref(),
    ) {
        Ok(q) => q,
        Err(e) => return bad_request(&e),
    };
    let (only, include) = match shape_params(
        &ctx,
        &content_type,
        &denied,
        &params.fields,
        &params.include,
    ) {
        Ok(x) => x,
        Err(e) => return bad_request(&e),
    };
    // `include` embeds other types' items, which this type's cache invalidation doesn't
    // track, so expanded responses aren't cached here.
    let cache_key = include.is_empty().then(|| {
        format!(
            "{content_type}:list:{page}:{per_page}:{status}:{}:{}",
            audience(&ctx, privileged),
            serde_json::json!([params.filter, params.order, params.fields, params.include])
        )
    });

    if let Some(cached) = match &cache_key {
        Some(k) => state.cache.get(k).await,
        None => None,
    } {
        if let Ok(json) = cached.to_json::<serde_json::Value>() {
            return (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control(privileged))],
                Json(json),
            )
                .into_response();
        }
    }

    let query = ListQuery {
        status: Some(status),
        pagination: Some(Pagination { page, per_page }),
        filter,
        order,
        ..Default::default()
    };

    match state.store.list(&content_type, query).await {
        Ok(mut result) => {
            for item in &mut result.items {
                strip_denied(item, &denied);
                if !only.is_empty() {
                    item.fields.retain(|k, _| only.contains(k));
                }
            }
            let mut items: Vec<serde_json::Value> = result
                .items
                .iter()
                .map(|i| serde_json::to_value(i).unwrap_or_default())
                .collect();
            expand_relations(&state, &ctx, &content_type, &mut items, &include).await;
            let json = serde_json::json!({
                "items": items,
                "total": result.total,
                "page": result.page,
                "per_page": result.per_page,
            });
            if let (Some(k), Ok(cached)) = (&cache_key, CachedValue::from_json(&json)) {
                state.cache.set(k, cached, Duration::from_secs(60)).await;
            }
            (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control(privileged))],
                Json(json),
            )
                .into_response()
        }
        Err(CmsError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!("list error: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize, Default)]
pub struct ItemParams {
    pub fields: Option<String>,
    pub include: Option<String>,
}

/// GET /api/v1/:type/:slug — single content item (public, CDN-cacheable)
#[utoipa::path(
    get,
    path = "/api/v1/{type}/{slug}",
    tag = "Content",
    params(
        ("type" = String, Path, description = "Content type name"),
        ("slug" = String, Path, description = "Content item slug"),
        ("fields" = Option<String>, Query, description = "Only these content fields"),
        ("include" = Option<String>, Query, description = "Expand relation fields into objects"),
    ),
    responses(
        (status = 200, description = "Content item", body = crate::http::openapi::ContentItemResponse),
        (status = 404, description = "Not found"),
        (status = 500, description = "Internal server error", body = crate::http::openapi::ErrorResponse),
    )
)]
pub async fn get_by_slug_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path((content_type, slug)): Path<(String, String)>,
    Query(params): Query<ItemParams>,
) -> Response {
    if !is_known_type(&ctx, &content_type) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let privileged = may_see_unpublished(&ctx, &content_type);
    let denied = denied_fields(&ctx, &content_type);
    let (only, include) = match shape_params(
        &ctx,
        &content_type,
        &denied,
        &params.fields,
        &params.include,
    ) {
        Ok(x) => x,
        Err(e) => return bad_request(&e),
    };
    let cache_key = include.is_empty().then(|| {
        format!(
            "{content_type}:slug:{slug}:{}:{}",
            audience(&ctx, privileged),
            serde_json::json!([params.fields, params.include])
        )
    });

    if let Some(cached) = match &cache_key {
        Some(k) => state.cache.get(k).await,
        None => None,
    } {
        if let Ok(json) = cached.to_json::<serde_json::Value>() {
            return (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control(privileged))],
                Json(json),
            )
                .into_response();
        }
    }

    match state.store.get_by_slug(&content_type, &slug).await {
        Ok(mut item) => {
            // Drafts and other unpublished states are invisible to the public.
            if !privileged && item.status != "published" {
                return StatusCode::NOT_FOUND.into_response();
            }
            strip_denied(&mut item, &denied);
            if !only.is_empty() {
                item.fields.retain(|k, _| only.contains(k));
            }
            let mut one = [serde_json::to_value(&item).unwrap_or_default()];
            expand_relations(&state, &ctx, &content_type, &mut one, &include).await;
            let [json] = one;
            if let (Some(k), Ok(cached)) = (&cache_key, CachedValue::from_json(&json)) {
                state.cache.set(k, cached, Duration::from_secs(60)).await;
            }
            (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control(privileged))],
                Json(json),
            )
                .into_response()
        }
        Err(CmsError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!("get_by_slug error: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// GET /health
#[utoipa::path(
    get,
    path = "/health",
    tag = "System",
    responses(
        (status = 200, description = "Service is healthy", body = crate::http::openapi::HealthResponse),
    )
)]
pub async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

/// GET /api/v1/search
#[derive(Deserialize)]
pub struct SearchParams {
    pub q: String,
    #[serde(rename = "type")]
    pub content_type: Option<String>,
    pub page: Option<u32>,
}

/// GET /api/admin/config — content type definitions for the admin UI sidebar
pub async fn admin_config_handler(Extension(ctx): Extension<SchemaContext>) -> Response {
    // Schema/workflow definitions are for the admin UI only.
    if !ctx.is_authenticated() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let config = ctx.config();
    let content_types: Vec<serde_json::Value> = config
        .content_types
        .values()
        .map(|ct| {
            serde_json::json!({
                "name": ct.name,
                "label": ct.label,
                "fields": ct.fields.iter().map(|f| serde_json::json!({
                    "name": f.name,
                    "type": format!("{:?}", f.field_type),
                    "required": f.required,
                    "list": f.list,
                    "label": f.label,
                })).collect::<Vec<_>>(),
                "workflow": ct.workflow,
                "has_preview_url": ct.preview_url.is_some(),
            })
        })
        .collect();

    let workflows: serde_json::Value = config
        .workflows
        .iter()
        .map(|(k, w)| (k.clone(), serde_json::json!({ "states": w.states })))
        .collect();

    let mut globals: Vec<serde_json::Value> = config
        .globals
        .values()
        .filter(|g| ctx.can_read_global(g))
        .map(|g| serde_json::json!({ "slug": g.slug(), "label": g.display_label() }))
        .collect();
    globals.sort_by(|a, b| a["slug"].as_str().cmp(&b["slug"].as_str()));

    Json(serde_json::json!({
        "content_types": content_types,
        "workflows": workflows,
        "globals": globals,
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/search",
    tag = "Content",
    params(
        ("q" = String, Query, description = "Full-text search query"),
        ("type" = Option<String>, Query, description = "Restrict search to a content type"),
        ("page" = Option<u32>, Query, description = "Page number (default: 1)"),
    ),
    responses(
        (status = 200, description = "Search results", body = crate::http::openapi::SearchResponse),
        (status = 500, description = "Internal server error", body = crate::http::openapi::ErrorResponse),
    )
)]
pub async fn search_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Query(params): Query<SearchParams>,
) -> Response {
    // Bound the work a single request can ask for.
    if params.q.len() > 256 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Some(ct) = params.content_type.as_deref() {
        if !is_known_type(&ctx, ct) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    match state
        .store
        .search(
            params.content_type.as_deref(),
            &params.q,
            Pagination {
                page: params.page.unwrap_or(1).max(1),
                per_page: 20,
            },
        )
        .await
    {
        Ok(result) => {
            // The index spans every status and type, so filter per item: unknown types
            // and (for callers without read access) non-published items are dropped.
            let mut items: Vec<ContentItem> = result
                .items
                .into_iter()
                .filter(|i| {
                    is_known_type(&ctx, &i.content_type)
                        && (i.status == "published" || may_see_unpublished(&ctx, &i.content_type))
                })
                .collect();
            for item in &mut items {
                let denied = denied_fields(&ctx, &item.content_type);
                strip_denied(item, &denied);
            }
            let privileged = ctx.is_authenticated();
            (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control(privileged))],
                Json(serde_json::json!({
                    "total": items.len(),
                    "items": items,
                })),
            )
                .into_response()
        }
        Err(CmsError::Validation(_)) => StatusCode::BAD_REQUEST.into_response(),
        Err(e) => {
            tracing::error!("search error: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
