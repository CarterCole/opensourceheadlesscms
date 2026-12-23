//! Media library API: `POST /api/admin/media` (multipart upload), `GET /api/admin/media`,
//! `DELETE /api/admin/media/{id}`. Needs the `media` RBAC resource. Files are served from
//! `/media/...` when `[media] storage = "local"`; with `s3` or `r2` they live in the bucket.
use axum::{
    extract::{Extension, Multipart, Path, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::Deserialize;
use serde_json::json;

use crate::core::{Action, CmsError, Pagination};
use crate::http::rest::RestState;
use crate::media::{delete_files, store_upload, MediaStore};
use crate::schema::SchemaContext;

pub const MEDIA_RESOURCE: &str = "media";

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn check(ctx: &SchemaContext, action: Action) -> Result<(), Box<Response>> {
    if !ctx.is_authenticated() {
        return Err(Box::new(error(StatusCode::UNAUTHORIZED, "sign in first")));
    }
    if !ctx.can(action, MEDIA_RESOURCE) {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "your role can't manage media",
        )));
    }
    Ok(())
}

fn media_store(ctx: &SchemaContext) -> Result<MediaStore, Box<Response>> {
    MediaStore::from_config(&ctx.config().server.media).map_err(|e| {
        tracing::error!("media storage misconfigured: {e}");
        Box::new(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "media storage is not configured correctly; see the server log",
        ))
    })
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn internal(e: CmsError) -> Response {
    tracing::error!("media: {e}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// POST /api/admin/media — multipart form with `file` and optional `alt`.
pub async fn upload_media_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    mut multipart: Multipart,
) -> Response {
    if let Err(r) = check(&ctx, Action::Create) {
        return *r;
    }
    let store = match media_store(&ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let mut file: Option<(String, Vec<u8>)> = None;
    let mut alt: Option<String> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                let status = if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::BAD_REQUEST
                };
                return error(status, &format!("upload: {}", e.body_text()));
            }
        };
        match field.name() {
            Some("file") => {
                let name = field.file_name().unwrap_or("upload").to_string();
                match field.bytes().await {
                    Ok(b) => file = Some((name, b.to_vec())),
                    Err(e) => {
                        return error(e.status(), &format!("upload: {}", e.body_text()));
                    }
                }
            }
            Some("alt") => alt = field.text().await.ok().filter(|a| !a.trim().is_empty()),
            _ => {}
        }
    }
    let Some((name, bytes)) = file else {
        return error(
            StatusCode::BAD_REQUEST,
            "send the file in a form field named 'file'",
        );
    };
    if bytes.is_empty() {
        return error(StatusCode::BAD_REQUEST, "the file is empty");
    }
    let user = ctx.user_id.clone().unwrap_or_default();
    let item =
        match store_upload(&store, &ctx.config().server.media, &name, bytes, &user, alt).await {
            Ok(i) => i,
            Err(CmsError::Validation(m)) => return error(StatusCode::UNPROCESSABLE_ENTITY, &m),
            Err(e) => return internal(e),
        };
    if let Err(e) = state.store.create_media(&item).await {
        delete_files(&store, &item).await;
        return internal(e);
    }
    no_store((StatusCode::CREATED, Json(item)).into_response())
}

#[derive(Deserialize)]
pub struct MediaListParams {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// GET /api/admin/media — newest first.
pub async fn list_media_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Query(p): Query<MediaListParams>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Read) {
        return *r;
    }
    let page = p.page.unwrap_or(1).max(1);
    let per_page = p.per_page.unwrap_or(40).clamp(1, 100);
    let items = match state.store.list_media(Pagination { page, per_page }).await {
        Ok(i) => i,
        Err(e) => return internal(e),
    };
    let total = match state.store.count_media().await {
        Ok(n) => n,
        Err(e) => return internal(e),
    };
    no_store(
        Json(json!({ "items": items, "total": total, "page": page, "per_page": per_page }))
            .into_response(),
    )
}

/// DELETE /api/admin/media/{id} — removes the record and its files. Content that still
/// links to it will show a broken image.
pub async fn delete_media_handler(
    State(state): State<RestState>,
    Extension(ctx): Extension<SchemaContext>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = check(&ctx, Action::Delete) {
        return *r;
    }
    let store = match media_store(&ctx) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let item = match state.store.get_media(&id).await {
        Ok(i) => i,
        Err(CmsError::NotFound(_)) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return internal(e),
    };
    if let Err(e) = state.store.delete_media(&id).await {
        return internal(e);
    }
    delete_files(&store, &item).await;
    StatusCode::NO_CONTENT.into_response()
}
