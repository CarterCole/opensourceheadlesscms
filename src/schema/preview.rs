//! `createPreviewLink(type, id, expiresInHours)`: a shareable link to a draft.
use async_graphql::dynamic::*;

use crate::core::{Action, FieldValue as CmsFieldValue};
use crate::http::preview::{create_token, render_url, DEFAULT_TTL_HOURS};
use crate::schema::context::SchemaContext;
use crate::schema::resolvers::json_to_gql;

pub fn create_preview_link_mutation() -> Field {
    Field::new("createPreviewLink", TypeRef::named_nn("JSON"), |ctx| {
        FieldFuture::new(async move {
            let gql_ctx = ctx.ctx.data::<SchemaContext>()?;
            let ct = ctx.args.try_get("type")?.string()?.to_string();
            if gql_ctx.user_id.is_none() {
                return Err(async_graphql::Error::new("authentication required"));
            }
            // Anyone who can edit an item can share a preview of it.
            if !gql_ctx.can(Action::Read, &ct) || !gql_ctx.can(Action::Update, &ct) {
                return Err(async_graphql::Error::new("forbidden"));
            }
            let Some(ct_cfg) = gql_ctx.config().content_type(&ct) else {
                return Err(async_graphql::Error::new("unknown content type"));
            };
            let id = ctx.args.try_get("id")?.string()?.to_string();
            let item = gql_ctx
                .store
                .get(&ct, &id)
                .await
                .map_err(|e| async_graphql::Error::new(e.to_string()))?;
            let hours = match ctx.args.get("expiresInHours") {
                Some(v) => v.i64()?,
                None => DEFAULT_TTL_HOURS,
            };
            let (token, expires) =
                create_token(&gql_ctx.config().server.jwt_secret, &ct, &id, hours)
                    .map_err(|e| async_graphql::Error::new(e.to_string()))?;
            let slug = match item.fields.get("slug") {
                Some(CmsFieldValue::Text(s)) => s.as_str(),
                _ => "",
            };
            let preview_url = ct_cfg
                .preview_url
                .as_deref()
                .map(|t| render_url(t, &token, &ct, &id, slug));
            let json = serde_json::json!({
                "token": token,
                "apiUrl": format!("/api/v1/preview/{token}"),
                "previewUrl": preview_url,
                "expiresAt": expires.to_rfc3339(),
            });
            Ok(Some(FieldValue::value(json_to_gql(&json))))
        })
    })
    .description(
        "A signed link that shows one item, in any state, to anyone holding it until it expires. \
         Returns { token, apiUrl, previewUrl, expiresAt }; previewUrl uses the type's preview_url.",
    )
    .argument(InputValue::new("type", TypeRef::named_nn(TypeRef::STRING)))
    .argument(InputValue::new("id", TypeRef::named_nn(TypeRef::ID)))
    .argument(InputValue::new(
        "expiresInHours",
        TypeRef::named(TypeRef::INT),
    ))
}
