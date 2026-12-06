use crate::core::{CmsError, ContentItem, ContentVersion, FieldValue, MediaItem, User};
use chrono::{DateTime, Utc};
use std::collections::HashMap;

pub fn new_id() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string()
}

pub fn now_str() -> String {
    Utc::now().to_rfc3339()
}

pub fn parse_dt(s: &str) -> Result<DateTime<Utc>, CmsError> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| CmsError::Internal(format!("date parse error: {e}")))
}

#[allow(clippy::too_many_arguments)]
pub fn row_to_content_item(
    id: &str,
    content_type: &str,
    status: &str,
    fields_json: &str,
    version: i64,
    created_at: &str,
    updated_at: &str,
    created_by: &str,
    updated_by: &str,
    scheduled_at: Option<&str>,
) -> Result<ContentItem, CmsError> {
    let fields: HashMap<String, FieldValue> = serde_json::from_str(fields_json)
        .map_err(|e| CmsError::Storage(format!("fields deserialize: {e}")))?;

    Ok(ContentItem {
        id: id.to_string(),
        content_type: content_type.to_string(),
        status: status.to_string(),
        fields,
        version: version as u32,
        created_at: parse_dt(created_at)?,
        updated_at: parse_dt(updated_at)?,
        created_by: created_by.to_string(),
        updated_by: updated_by.to_string(),
        scheduled_at: scheduled_at.map(parse_dt).transpose()?,
    })
}

pub fn row_to_user(
    id: &str,
    email: &str,
    display_name: &str,
    bio: Option<&str>,
    avatar_url: Option<&str>,
    roles_json: &str,
    created_at: &str,
) -> Result<User, CmsError> {
    let roles: Vec<String> = serde_json::from_str(roles_json)
        .map_err(|e| CmsError::Storage(format!("roles deserialize: {e}")))?;
    Ok(User {
        id: id.to_string(),
        email: email.to_string(),
        display_name: display_name.to_string(),
        bio: bio.map(|s| s.to_string()),
        avatar_url: avatar_url.map(|s| s.to_string()),
        roles,
        created_at: parse_dt(created_at)?,
    })
}

/// Columns of `_cms_media` in the order `MEDIA_COLUMNS` lists them.
pub type MediaRow = (
    String,
    String,
    String,
    i64,
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<i64>,
    String,
    Option<String>,
);

pub const MEDIA_COLUMNS: &str =
    "id, filename, content_type, size, url, uploaded_by, created_at, path, width, height, sizes, alt";

pub fn row_to_media(r: MediaRow) -> Result<MediaItem, CmsError> {
    let (
        id,
        filename,
        content_type,
        size,
        url,
        uploaded_by,
        created_at,
        path,
        width,
        height,
        sizes,
        alt,
    ) = r;
    Ok(MediaItem {
        id,
        filename,
        content_type,
        size,
        url,
        uploaded_by,
        created_at: parse_dt(&created_at)?,
        path,
        width: width.map(|w| w as i32),
        height: height.map(|h| h as i32),
        sizes: serde_json::from_str(&sizes).unwrap_or_default(),
        alt,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn row_to_version(
    id: &str,
    content_id: &str,
    content_type: &str,
    version: i64,
    fields_json: &str,
    status: &str,
    created_by: &str,
    created_at: &str,
) -> Result<ContentVersion, CmsError> {
    let fields: HashMap<String, FieldValue> = serde_json::from_str(fields_json)
        .map_err(|e| CmsError::Storage(format!("version fields deserialize: {e}")))?;
    Ok(ContentVersion {
        id: id.to_string(),
        content_id: content_id.to_string(),
        content_type: content_type.to_string(),
        version: version as u32,
        fields,
        status: status.to_string(),
        created_by: created_by.to_string(),
        created_at: parse_dt(created_at)?,
    })
}

/// Turn free-form user text into a safe FTS5 `MATCH` expression.
///
/// FTS5 has its own query language (`AND`/`OR`/`NOT`, `NEAR(...)`, column filters, `*`,
/// parentheses). Passing raw input would let callers run that language against the index
/// and turns stray punctuation into 500 errors. Instead each whitespace-separated word
/// becomes a quoted literal term (internal quotes doubled); terms are ANDed implicitly.
/// Returns `None` when there is nothing to search for.
pub fn fts5_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

#[cfg(test)]
mod fts_tests {
    use super::fts5_query;

    #[test]
    fn quotes_each_term_and_neutralises_operators() {
        assert_eq!(
            fts5_query("hello world").as_deref(),
            Some("\"hello\" \"world\"")
        );
        assert_eq!(fts5_query("a OR b").as_deref(), Some("\"a\" \"OR\" \"b\""));
        assert_eq!(
            fts5_query("say \"hi\"").as_deref(),
            Some("\"say\" \"\"\"hi\"\"\"")
        );
        assert_eq!(fts5_query("NEAR(").as_deref(), Some("\"NEAR(\""));
        assert_eq!(fts5_query("   "), None);
    }
}
