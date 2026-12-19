use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum StorageBackend {
    #[default]
    Database,
    Flatfile,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Text,
    RichText,
    /// Markdown source, stored and edited verbatim (no HTML conversion).
    Markdown,
    Slug,
    Number,
    Bool,
    Date,
    Image,
    Relation,
    List,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FieldAccess {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub list: bool,
    pub source: Option<String>,
    // relation fields
    pub target: Option<String>,
    #[serde(default = "default_cardinality")]
    pub cardinality: String,
    pub access: Option<FieldAccess>,
    pub default: Option<serde_json::Value>,
    pub label: Option<String>,
}

fn default_cardinality() -> String {
    "one".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentTypeConfig {
    pub name: String,
    pub label: Option<String>,
    #[serde(default)]
    pub storage: StorageBackend,
    #[serde(default)]
    pub fields: Vec<FieldConfig>,
    pub workflow: Option<String>,
    #[serde(default)]
    pub searchable: bool,
    /// Public URLs, sitemap, RSS and standard SEO fields. Absent = none of those.
    #[serde(default)]
    pub seo: SeoConfig,
    /// Frontend URL for previewing a draft, e.g. `https://example.com/preview/{token}`.
    /// Placeholders: `{token}`, `{id}`, `{slug}`, `{type}`. Absent = previews go to the
    /// API's own `/api/v1/preview/{token}`.
    #[serde(default)]
    pub preview_url: Option<String>,
}

/// How a content type appears on the public site.
///
/// ```yaml
/// seo:
///   url: /blog/{slug}     # relative to [site] url, or absolute
///   fields: true          # add meta_title, meta_description, og_image, canonical_url, noindex
///   feed: true            # serve an RSS feed at /rss/<type>
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeoConfig {
    /// URL pattern for an item on the public site. Placeholders: `{slug}`, `{id}`,
    /// `{year}`, `{month}`, `{day}` (from the creation date) and any text field `{name}`.
    pub url: Option<String>,
    /// Add the standard SEO fields to the type (fields it already defines are kept).
    #[serde(default)]
    pub fields: bool,
    /// List published items in `/sitemap.xml` (needs `url`).
    #[serde(default = "default_true")]
    pub sitemap: bool,
    /// Serve an RSS 2.0 feed of published items at `/rss/<type>` (needs `url`).
    #[serde(default)]
    pub feed: bool,
    /// Items in the feed, newest first.
    #[serde(default = "default_feed_limit")]
    pub feed_limit: u32,
}

impl Default for SeoConfig {
    fn default() -> Self {
        Self {
            url: None,
            fields: false,
            sitemap: true,
            feed: false,
            feed_limit: default_feed_limit(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_feed_limit() -> u32 {
    20
}

/// The fields `seo.fields: true` adds, as `(name, type, label)`.
pub const SEO_FIELDS: &[(&str, FieldType, &str)] = &[
    ("meta_title", FieldType::Text, "Meta title"),
    ("meta_description", FieldType::Text, "Meta description"),
    ("og_image", FieldType::Image, "Social image"),
    ("canonical_url", FieldType::Text, "Canonical URL"),
    ("noindex", FieldType::Bool, "Hide from search engines"),
];

impl ContentTypeConfig {
    /// Append the standard SEO fields that `seo.fields` asks for and the type lacks.
    pub fn apply_seo_fields(&mut self) {
        if !self.seo.fields {
            return;
        }
        for (name, ty, label) in SEO_FIELDS {
            if self.field(name).is_none() {
                self.fields.push(FieldConfig {
                    name: (*name).to_string(),
                    field_type: ty.clone(),
                    required: false,
                    list: false,
                    source: None,
                    target: None,
                    cardinality: default_cardinality(),
                    access: None,
                    default: None,
                    label: Some((*label).to_string()),
                });
            }
        }
    }

    pub fn display_label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    pub fn field(&self, name: &str) -> Option<&FieldConfig> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn restricted_fields(&self) -> HashMap<String, &FieldAccess> {
        self.fields
            .iter()
            .filter_map(|f| f.access.as_ref().map(|a| (f.name.clone(), a)))
            .collect()
    }
}
