//! Revision history (Ghost's "post history"): list an item's earlier versions and restore one.
//!
//! Every update snapshots the item as it was, so `_cms_content_versions` holds each earlier
//! version. Restoring copies a version's *fields* into a new version; the workflow state
//! is left alone (restoring never publishes or unpublishes), and fields the caller may not
//! read or write keep their current values.
use async_graphql::dynamic::*;
use async_graphql::Value;
use std::collections::HashMap;

use crate::core::{Action, AllowedFields, ContentData, ContentEvent, ContentVersion, MutationType};
use crate::schema::builder::{
    enforce_write_policy, get_denied, gql_err, preserve_restricted_fields,
};
use crate::schema::context::SchemaContext;
use crate::schema::resolvers::{content_item_to_json, field_value_to_json, json_to_gql, to_camel};

/// Most versions returned by one `contentVersions` query.
const MAX_VERSIONS: usize = 200;

pub fn version_type() -> Object {
    let field = |name: &'static str, ty: TypeRef| {
        Field::new(name, ty, move |ctx| {
            FieldFuture::new(async move {
                if let Some(Value::Object(obj)) = ctx.parent_value.as_value() {
                    return Ok(obj.get(name).cloned().map(FieldValue::value));
                }
                Ok(None)
            })
        })
    };
    Object::new("ContentVersion")
        .description("An earlier version of a content item")
        .field(field("version", TypeRef::named_nn(TypeRef::INT)))
        .field(field("status", TypeRef::named_nn(TypeRef::STRING)))
        .field(field("createdBy", TypeRef::named_nn(TypeRef::STRING)))
        .field(field("createdAt", TypeRef::named_nn("DateTime")))
        .field(field("fields", TypeRef::named_nn("JSON")))
}

fn version_to_json(v: &ContentVersion, denied: &[String]) -> serde_json::Value {
    let fields: serde_json::Map<String, serde_json::Value> = v
        .fields
        .iter()
        .filter(|(k, _)| !denied.contains(k))
        .map(|(k, val)| (to_camel(k), field_value_to_json(val)))
        .collect();
    serde_json::json!({
        "version": v.version,
        "status": v.status,
        "createdBy": v.created_by,
        "createdAt": v.created_at.to_rfc3339(),
        "fields": fields,
    })
}

/// History is for people who can edit the item.
fn require_editor(ctx: &SchemaContext, ct: &str) -> Result<(), async_graphql::Error> {
    if ctx.user_id.is_none() {
        return Err(async_graphql::Error::new("authentication required"));
    }
    if !ctx.can(Action::Read, ct) || !ctx.can(Action::Update, ct) {
        return Err(async_graphql::Error::new("forbidden"));
    }
    Ok(())
}

/// Query `contentVersions(type, id)`: earlier versions, newest first.
pub fn versions_query() -> Field {
    Field::new(
        "contentVersions",
        TypeRef::named_nn_list_nn("ContentVersion"),
        |ctx| {
            FieldFuture::new(async move {
                let gql_ctx = ctx.ctx.data::<SchemaContext>()?;
                let ct = ctx.args.try_get("type")?.string()?.to_string();
                require_editor(gql_ctx, &ct)?;
                let id = ctx.args.try_get("id")?.string()?.to_string();
                // 404 for an item that doesn't exist rather than an empty history.
                gql_ctx.store.get(&ct, &id).await.map_err(gql_err)?;
                let denied = get_denied(gql_ctx, &ct);
                let versions = gql_ctx
                    .store
                    .list_versions(&ct, &id)
                    .await
                    .map_err(gql_err)?;
                let out = versions
                    .iter()
                    .take(MAX_VERSIONS)
                    .map(|v| FieldValue::value(json_to_gql(&version_to_json(v, &denied))))
                    .collect::<Vec<_>>();
                Ok(Some(FieldValue::list(out)))
            })
        },
    )
    .description("Earlier versions of an item, newest first (needs read and update on the type)")
    .argument(InputValue::new("type", TypeRef::named_nn(TypeRef::STRING)))
    .argument(InputValue::new("id", TypeRef::named_nn(TypeRef::ID)))
}

/// Mutation `restoreContentVersion(type, id, version)`: copy that version's fields into a
/// new version. Returns the updated item.
pub fn restore_mutation() -> Field {
    Field::new(
        "restoreContentVersion",
        TypeRef::named_nn("ContentItem"),
        |ctx| {
            FieldFuture::new(async move {
                let gql_ctx = ctx.ctx.data::<SchemaContext>()?;
                let ct = ctx.args.try_get("type")?.string()?.to_string();
                require_editor(gql_ctx, &ct)?;
                let user_id = gql_ctx.user_id.clone().unwrap_or_default();
                let id = ctx.args.try_get("id")?.string()?.to_string();
                let wanted = ctx.args.try_get("version")?.u64()?;

                let existing = gql_ctx.store.get(&ct, &id).await.map_err(gql_err)?;
                let version = gql_ctx
                    .store
                    .list_versions(&ct, &id)
                    .await
                    .map_err(gql_err)?
                    .into_iter()
                    .find(|v| u64::from(v.version) == wanted)
                    .ok_or_else(|| async_graphql::Error::new("no such version"))?;

                // Drop what the caller may not write, validate, then put the current values back.
                let mut fields: HashMap<_, _> = version.fields;
                if let AllowedFields::Except(denied) =
                    gql_ctx
                        .rbac
                        .allowed_fields(&gql_ctx.user_roles, &ct, Action::Update)
                {
                    fields.retain(|k, _| !denied.contains(k));
                }
                let mut status = None;
                enforce_write_policy(
                    gql_ctx,
                    &ct,
                    Action::Update,
                    &fields,
                    &mut status,
                    Some(&existing.fields),
                )?;
                preserve_restricted_fields(gql_ctx, &ct, &existing.fields, &mut fields);

                let item = gql_ctx
                    .store
                    .update(
                        &ct,
                        &id,
                        ContentData {
                            fields,
                            status: None,
                            scheduled_at: None,
                        },
                        &user_id,
                    )
                    .await
                    .map_err(gql_err)?;
                gql_ctx.cache.invalidate_prefix(&ct).await;
                let json = content_item_to_json(&item, &get_denied(gql_ctx, &ct));
                gql_ctx.events.publish(ContentEvent {
                    content_type: ct.clone(),
                    id: item.id.clone(),
                    mutation_type: MutationType::Updated,
                    item: Some(json.clone()),
                    // A restore never changes the workflow state.
                    previous_status: Some(item.status.clone()),
                });
                Ok(Some(FieldValue::value(json_to_gql(&json))))
            })
        },
    )
    .description("Restore an earlier version's fields as a new version; the workflow state is kept")
    .argument(InputValue::new("type", TypeRef::named_nn(TypeRef::STRING)))
    .argument(InputValue::new("id", TypeRef::named_nn(TypeRef::ID)))
    .argument(InputValue::new("version", TypeRef::named_nn(TypeRef::INT)))
}
