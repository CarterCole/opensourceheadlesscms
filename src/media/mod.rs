//! Media uploads (Ghost's image uploads with responsive sizes).
//!
//! An upload is sniffed from its bytes (the client's content type is ignored), stored under
//! `<yyyy>/<mm>/<id>-<safe name>.<ext>`, and, for JPEG, PNG and WebP images, resized to
//! each configured width smaller than the original (`<stem>-w<width>.<ext>`). SVG and other
//! scriptable formats are refused: uploads are served from the API's own origin.
mod s3;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

use chrono::{Datelike, Utc};
use image::{ImageFormat, ImageReader, Limits};

use crate::config::MediaConfig;
use crate::core::{CmsError, MediaItem};

/// Most pixels on a side we will decode (decompression-bomb guard).
const MAX_SIDE: u32 = 12_000;
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
    Gif,
    Webp,
    Avif,
    Pdf,
}

impl Kind {
    pub fn mime(self) -> &'static str {
        match self {
            Kind::Jpeg => "image/jpeg",
            Kind::Png => "image/png",
            Kind::Gif => "image/gif",
            Kind::Webp => "image/webp",
            Kind::Avif => "image/avif",
            Kind::Pdf => "application/pdf",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Jpeg => "jpg",
            Kind::Png => "png",
            Kind::Gif => "gif",
            Kind::Webp => "webp",
            Kind::Avif => "avif",
            Kind::Pdf => "pdf",
        }
    }
    fn image_format(self) -> Option<ImageFormat> {
        match self {
            Kind::Jpeg => Some(ImageFormat::Jpeg),
            Kind::Png => Some(ImageFormat::Png),
            Kind::Webp => Some(ImageFormat::WebP),
            // GIFs may be animated (resizing would drop frames); AVIF isn't decoded here.
            _ => None,
        }
    }
}

/// What the bytes are, by magic number.
pub fn sniff(bytes: &[u8]) -> Option<Kind> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(Kind::Gif)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(Kind::Webp)
    } else if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
    {
        Some(Kind::Avif)
    } else if bytes.starts_with(b"%PDF-") {
        Some(Kind::Pdf)
    } else {
        None
    }
}

/// A filesystem- and URL-safe stem from an uploaded name: `My Photo (1).JPG` → `my-photo-1`.
pub fn safe_stem(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let mut out = String::new();
    for c in stem.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 60 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "file".into()
    } else {
        out
    }
}

/// Where uploads live and how they are addressed.
pub struct LocalStore {
    root: PathBuf,
    public_url: String,
}

impl LocalStore {
    pub fn new(cfg: &MediaConfig) -> Self {
        Self {
            root: PathBuf::from(&cfg.local_dir),
            public_url: cfg.public_url.trim_end_matches('/').to_string(),
        }
    }

    /// Resolve a storage key under the root, refusing anything that could escape it.
    fn resolve(&self, key: &str) -> Result<PathBuf, CmsError> {
        let rel = Path::new(key);
        if key.is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(CmsError::Validation(format!("bad media path {key:?}")));
        }
        Ok(self.root.join(rel))
    }

    pub fn url(&self, key: &str) -> String {
        format!("{}/{key}", self.public_url)
    }

    pub async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), CmsError> {
        let path = self.resolve(key)?;
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| CmsError::Storage(format!("media dir: {e}")))?;
        }
        // Write then rename, so a half-written file is never served.
        let tmp = path.with_extension("part");
        tokio::fs::write(&tmp, bytes)
            .await
            .map_err(|e| CmsError::Storage(format!("media write: {e}")))?;
        tokio::fs::rename(&tmp, &path)
            .await
            .map_err(|e| CmsError::Storage(format!("media rename: {e}")))
    }

    pub async fn delete(&self, key: &str) {
        if let Ok(path) = self.resolve(key) {
            if let Err(e) = tokio::fs::remove_file(&path).await {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("media delete {key}: {e}");
                }
            }
        }
    }
}

/// Where uploads go: the local disk or an S3-compatible bucket (S3, R2, MinIO, ...).
pub enum MediaStore {
    Local(LocalStore),
    S3(s3::S3Store),
}

impl MediaStore {
    /// Build the store `[media] storage` asks for.
    pub fn from_config(cfg: &MediaConfig) -> Result<Self, CmsError> {
        match cfg.storage.as_str() {
            "local" => Ok(Self::Local(LocalStore::new(cfg))),
            "s3" | "r2" => Ok(Self::S3(s3::S3Store::new(cfg)?)),
            other => Err(CmsError::Validation(format!(
                "[media] storage must be \"local\", \"s3\" or \"r2\", not {other:?}"
            ))),
        }
    }

    pub fn url(&self, key: &str) -> String {
        match self {
            Self::Local(s) => s.url(key),
            Self::S3(s) => s.url(key),
        }
    }

    fn key_from_url(&self, url: &str) -> Option<String> {
        match self {
            Self::Local(s) => url
                .strip_prefix(&format!("{}/", s.public_url))
                .map(str::to_string),
            Self::S3(s) => s.key_from_url(url),
        }
    }

    pub async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), CmsError> {
        match self {
            Self::Local(s) => s.put(key, bytes).await,
            Self::S3(s) => s.put(key, bytes, mime_for_key(key)).await,
        }
    }

    pub async fn delete(&self, key: &str) {
        match self {
            Self::Local(s) => s.delete(key).await,
            Self::S3(s) => s.delete(key).await,
        }
    }
}

fn mime_for_key(key: &str) -> &'static str {
    match key.rsplit('.').next() {
        Some("jpg") => Kind::Jpeg.mime(),
        Some("png") => Kind::Png.mime(),
        Some("gif") => Kind::Gif.mime(),
        Some("webp") => Kind::Webp.mime(),
        Some("avif") => Kind::Avif.mime(),
        Some("pdf") => Kind::Pdf.mime(),
        _ => "application/octet-stream",
    }
}

/// Result of decoding and resizing an image.
struct Processed {
    width: u32,
    height: u32,
    variants: Vec<(u32, Vec<u8>)>,
}

fn process_image(bytes: &[u8], format: ImageFormat, widths: &[u32]) -> Result<Processed, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| format!("can't read image: {e}"))?;
    let (width, height) = (img.width(), img.height());
    let mut variants = vec![];
    for &w in widths.iter().filter(|w| **w < width) {
        let h = ((u64::from(height) * u64::from(w)) / u64::from(width)).max(1) as u32;
        let resized = img.resize(w, h, image::imageops::FilterType::Lanczos3);
        let mut out = Cursor::new(Vec::new());
        // Lossless WebP is large; resized WebP originals become JPEG/PNG by alpha.
        let fmt = match format {
            ImageFormat::WebP if resized.color().has_alpha() => ImageFormat::Png,
            ImageFormat::WebP => ImageFormat::Jpeg,
            f => f,
        };
        let resized = if fmt == ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(resized.to_rgb8())
        } else {
            resized
        };
        resized
            .write_to(&mut out, fmt)
            .map_err(|e| format!("resize: {e}"))?;
        variants.push((w, out.into_inner()));
    }
    Ok(Processed {
        width,
        height,
        variants,
    })
}

fn variant_ext(kind: Kind, bytes: &[u8]) -> &'static str {
    match (kind, sniff(bytes)) {
        (_, Some(k)) => k.ext(),
        (k, None) => k.ext(),
    }
}

/// Store an upload and its variants; returns the record to save (not yet saved).
pub async fn store_upload(
    store: &MediaStore,
    cfg: &MediaConfig,
    original_name: &str,
    bytes: Vec<u8>,
    uploaded_by: &str,
    alt: Option<String>,
) -> Result<MediaItem, CmsError> {
    let kind = sniff(&bytes).ok_or_else(|| {
        CmsError::Validation("unsupported file type (JPEG, PNG, GIF, WebP, AVIF or PDF)".into())
    })?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now();
    let stem = format!(
        "{:04}/{:02}/{}-{}",
        now.year(),
        now.month(),
        &id[..8],
        safe_stem(original_name)
    );
    let key = format!("{stem}.{}", kind.ext());

    let mut width = None;
    let mut height = None;
    let mut sizes = BTreeMap::new();
    let mut written = vec![];
    if let Some(format) = kind.image_format() {
        let widths = cfg.image_sizes.clone();
        let data = bytes.clone();
        let processed = tokio::task::spawn_blocking(move || process_image(&data, format, &widths))
            .await
            .map_err(|e| CmsError::Internal(format!("resize task: {e}")))?
            .map_err(CmsError::Validation)?;
        width = Some(processed.width as i32);
        height = Some(processed.height as i32);
        for (w, data) in processed.variants {
            let vkey = format!("{stem}-w{w}.{}", variant_ext(kind, &data));
            store.put(&vkey, &data).await?;
            sizes.insert(w.to_string(), store.url(&vkey));
            written.push(vkey);
        }
    }
    if let Err(e) = store.put(&key, &bytes).await {
        for k in &written {
            store.delete(k).await;
        }
        return Err(e);
    }

    Ok(MediaItem {
        id,
        filename: original_name.chars().take(200).collect(),
        content_type: kind.mime().into(),
        size: bytes.len() as i64,
        url: store.url(&key),
        uploaded_by: uploaded_by.into(),
        created_at: now,
        path: key,
        width,
        height,
        sizes,
        alt: alt.map(|a| a.chars().take(500).collect()),
    })
}

/// Remove an item's original and variants from storage.
pub async fn delete_files(store: &MediaStore, item: &MediaItem) {
    store.delete(&item.path).await;
    for url in item.sizes.values() {
        if let Some(key) = store.key_from_url(url) {
            store.delete(&key).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffing() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Kind::Jpeg));
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some(Kind::Png));
        assert_eq!(sniff(b"GIF89a..."), Some(Kind::Gif));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(Kind::Webp));
        assert_eq!(sniff(b"\0\0\0\x1cftypavif"), Some(Kind::Avif));
        assert_eq!(sniff(b"%PDF-1.7"), Some(Kind::Pdf));
        assert_eq!(sniff(b"<svg xmlns="), None);
        assert_eq!(sniff(b"<html>"), None);
    }

    #[test]
    fn stems_are_safe() {
        assert_eq!(safe_stem("My Photo (1).JPG"), "my-photo-1");
        assert_eq!(safe_stem("../../etc/passwd"), "passwd");
        assert_eq!(safe_stem("..."), "file");
        assert_eq!(safe_stem("日本.png"), "file");
    }

    #[test]
    fn paths_cannot_escape_the_root() {
        let store = LocalStore::new(&MediaConfig::default());
        assert!(store.resolve("2026/01/x.jpg").is_ok());
        assert!(store.resolve("../x").is_err());
        assert!(store.resolve("/etc/passwd").is_err());
        assert!(store.resolve("").is_err());
    }

    #[test]
    fn resizes_only_down() {
        let img = image::RgbImage::from_pixel(800, 400, image::Rgb([200, 10, 10]));
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let p = process_image(png.get_ref(), ImageFormat::Png, &[300, 600, 1000]).unwrap();
        assert_eq!((p.width, p.height), (800, 400));
        let widths: Vec<u32> = p.variants.iter().map(|v| v.0).collect();
        assert_eq!(widths, vec![300, 600]);
        let small = image::load_from_memory(&p.variants[0].1).unwrap();
        assert_eq!((small.width(), small.height()), (300, 150));
    }
}
