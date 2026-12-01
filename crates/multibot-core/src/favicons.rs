use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_IMPORT: AtomicU64 = AtomicU64::new(0);

/// Largest favicon source we are willing to read from disk (photos and screenshots fit).
const MAX_SOURCE_BYTES: u64 = 20 * 1024 * 1024;
/// Stored favicons are square PNGs at most this wide, which stays crisp at sidebar sizes.
const MAX_FAVICON_PX: u32 = 128;
/// Already-small square PNGs keep their exact bytes so existing icons never change.
const PASSTHROUGH_PNG_MAX_BYTES: usize = 64 * 1024;
/// Decoder guard rails: reject decompression bombs without breaking real photos.
const MAX_DECODE_EDGE: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

pub(crate) fn valid_favicon_basename(filename: &str) -> bool {
    !filename.is_empty()
        && !filename.contains(['/', '\\', ':'])
        && !filename.contains("..")
        && filename
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

pub(crate) fn deserialize_favicon<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    use serde::Deserialize;
    Ok(Option::<String>::deserialize(deserializer)?.filter(|name| valid_favicon_basename(name)))
}

pub fn resolve_cached_favicon_path(dir: &Path, filename: &str) -> Option<PathBuf> {
    if !valid_favicon_basename(filename) {
        return None;
    }
    let path = dir.join(filename);
    path.is_file().then_some(path)
}

pub fn favicon_sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Hash readable, bounded regular files only; never follow symlinks out of the icon cache.
pub fn list_favicon_hashes(dir: &Path) -> BTreeMap<String, String> {
    let mut hashes = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return hashes;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_favicon_basename(&name) {
            continue;
        }
        if let Ok(bytes) = read_source_bytes(&entry.path()) {
            hashes.insert(name, favicon_sha256_hex(&bytes));
        }
    }
    hashes
}

pub fn import_favicon_to_dir(source: &Path, dir: &Path) -> Result<String> {
    let bytes = read_source_bytes(source)?;
    let png = normalized_favicon_png(&bytes)?;
    let filename = format!("{}.png", &format!("{:x}", Sha256::digest(&png))[..16]);
    store_favicon_png(&png, dir, &filename)?;
    Ok(filename)
}

pub fn repo_favicon_filename(hash: &str) -> Option<String> {
    (hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then(|| format!("repo-{hash}.png"))
}

/// Server icons use the same bounded decoder and atomic PNG cache as manual uploads.
pub fn import_repo_favicon_to_dir(
    hash: &str,
    ext: &str,
    data_base64: &str,
    dir: &Path,
) -> Result<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let filename = repo_favicon_filename(hash).context("invalid repo favicon hash")?;
    ensure!(
        matches!(ext, "svg" | "png" | "ico"),
        "invalid repo favicon extension"
    );
    ensure!(
        data_base64.len() <= (64 * 1024_usize).div_ceil(3) * 4,
        "repo favicon exceeds 64 KiB"
    );
    let bytes = STANDARD
        .decode(data_base64)
        .context("invalid repo favicon base64")?;
    ensure!(bytes.len() <= 64 * 1024, "repo favicon exceeds 64 KiB");
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == hash,
        "repo favicon hash mismatch"
    );
    let png = normalized_favicon_png(&bytes)?;
    store_favicon_png(&png, dir, &filename)?;
    Ok(filename)
}

/// Validate a content-addressed sync blob without changing its bytes.
pub fn validate_synced_favicon(hash: &str, png: &[u8]) -> Result<()> {
    ensure!(
        repo_favicon_filename(hash).is_some(),
        "invalid favicon hash"
    );
    ensure!(png.len() <= 64 * 1024, "favicon exceeds 64 KiB");
    ensure!(favicon_sha256_hex(png) == hash, "favicon hash mismatch");
    ensure!(
        image::guess_format(png).ok() == Some(image::ImageFormat::Png),
        "sync favicon must be PNG"
    );
    ensure!(
        normalized_favicon_png(png)? == png,
        "sync favicon must be a square PNG at most 128px"
    );
    Ok(())
}

/// Cache only a verified PNG, using a safe manifest name and an atomic write.
pub fn import_synced_favicon_to_dir(
    filename: &str,
    hash: &str,
    png: &[u8],
    dir: &Path,
) -> Result<()> {
    ensure!(valid_favicon_basename(filename), "invalid favicon filename");
    validate_synced_favicon(hash, png)?;
    let target = dir.join(filename);
    if let Ok(metadata) = std::fs::symlink_metadata(&target) {
        ensure!(
            metadata.file_type().is_file(),
            "favicon cache entry is not a regular file"
        );
        if read_source_bytes(&target).is_ok_and(|bytes| bytes == png) {
            return Ok(());
        }
        // A corrupt cache entry must not prevent a verified download from repairing it.
        std::fs::remove_file(&target)?;
    }
    store_favicon_png(png, dir, filename)
}

fn store_favicon_png(png: &[u8], dir: &Path, filename: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let target = dir.join(filename);
    if target.is_file() {
        return Ok(());
    }
    let temporary = dir.join(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT_IMPORT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(png)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// True when a cached favicon is light ink on a transparent or near-white canvas, so it would
/// vanish on the Alabaster Paper day theme without a darker backing tile.
pub fn favicon_needs_dark_backing(path: &Path) -> bool {
    let Ok(bytes) = read_source_bytes(path) else {
        return false;
    };
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return false;
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    reader
        .decode()
        .is_ok_and(|image| is_light_on_light_surface(&image.to_rgba8()))
}

/// Alpha-weighted Rec. 709 luminance of the visible ink, plus how much of the icon is see-through.
fn is_light_on_light_surface(image: &image::RgbaImage) -> bool {
    let total = u64::from(image.width()) * u64::from(image.height());
    if total == 0 {
        return false;
    }
    let mut transparent = 0u64;
    let mut ink_weight = 0.0f64;
    let mut ink_luma = 0.0f64;
    for pixel in image.pixels() {
        let [r, g, b, a] = pixel.0;
        if a < 16 {
            transparent += 1;
            continue;
        }
        let weight = f64::from(a) / 255.0;
        let luma =
            (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;
        ink_weight += weight;
        ink_luma += luma * weight;
    }
    if ink_weight == 0.0 {
        return false;
    }
    let mean_luma = ink_luma / ink_weight;
    let see_through = transparent as f64 / total as f64;
    (see_through >= 0.15 && mean_luma >= 0.75) || mean_luma >= 0.92
}

fn read_source_bytes(source: &Path) -> Result<Vec<u8>> {
    ensure!(
        std::fs::metadata(source)?.is_file(),
        "favicon must be a regular file"
    );
    let file = std::fs::File::open(source).context("open favicon")?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "favicon must be a regular file");
    ensure!(metadata.len() <= MAX_SOURCE_BYTES, "favicon exceeds 20 MiB");
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_SOURCE_BYTES,
        "favicon exceeds 20 MiB"
    );
    Ok(bytes)
}

fn normalized_favicon_png(bytes: &[u8]) -> Result<Vec<u8>> {
    if let Some(format) = image::guess_format(bytes)
        .ok()
        .filter(|format| is_supported_raster(*format))
    {
        return raster_png(bytes, format);
    }
    if looks_like_svg(bytes) {
        return svg_png(bytes);
    }
    anyhow::bail!("unsupported or invalid favicon image")
}

fn is_supported_raster(format: image::ImageFormat) -> bool {
    matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
            | image::ImageFormat::Ico
            | image::ImageFormat::Bmp
            | image::ImageFormat::Tiff
    )
}

fn raster_png(bytes: &[u8], format: image::ImageFormat) -> Result<Vec<u8>> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let image = reader.decode().context("invalid favicon image")?;
    if format == image::ImageFormat::Png
        && image.width() == image.height()
        && image.width() <= MAX_FAVICON_PX
        && bytes.len() <= PASSTHROUGH_PNG_MAX_BYTES
    {
        return Ok(bytes.to_vec());
    }
    let image = if image.width() > MAX_FAVICON_PX || image.height() > MAX_FAVICON_PX {
        image.resize(
            MAX_FAVICON_PX,
            MAX_FAVICON_PX,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        image
    };
    let square = square_with_transparent_padding(image.to_rgba8());
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(square)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .context("encode favicon png")?;
    Ok(out)
}

/// Centre a non-square image on a transparent canvas so it never gets squished or cropped.
fn square_with_transparent_padding(image: image::RgbaImage) -> image::RgbaImage {
    let (width, height) = image.dimensions();
    if width == height {
        return image;
    }
    let side = width.max(height).min(MAX_FAVICON_PX);
    let mut canvas = image::RgbaImage::new(side, side);
    let x = ((side - width) / 2) as i64;
    let y = ((side - height) / 2) as i64;
    image::imageops::overlay(&mut canvas, &image, x, y);
    canvas
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let head = text.trim_start();
    let head = &head[..head.len().min(4096)];
    head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))
}

fn svg_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default())
        .map_err(|err| anyhow::anyhow!("invalid SVG favicon: {err:?}"))?;
    let size = tree.size();
    ensure!(
        size.width() > 0.0 && size.height() > 0.0,
        "SVG favicon has no size"
    );
    let canvas = MAX_FAVICON_PX as f32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(MAX_FAVICON_PX, MAX_FAVICON_PX)
        .context("allocate favicon pixmap")?;
    let scale = (canvas / size.width()).min(canvas / size.height());
    let transform = resvg::tiny_skia::Transform::from_row(
        scale,
        0.0,
        0.0,
        scale,
        (canvas - size.width() * scale) / 2.0,
        (canvas - size.height() * scale) / 2.0,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().context("encode SVG favicon")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(ink: [u8; 4], background: [u8; 4]) -> image::RgbaImage {
        image::RgbaImage::from_fn(16, 16, |x, y| {
            let on_glyph = (4..12).contains(&x) && (4..12).contains(&y);
            image::Rgba(if on_glyph { ink } else { background })
        })
    }

    #[test]
    fn light_favicons_get_a_dark_backing_and_colorful_or_dark_ones_do_not() {
        let clear = [0, 0, 0, 0];
        assert!(is_light_on_light_surface(&icon([255, 255, 255, 255], clear)));
        assert!(is_light_on_light_surface(&icon([226, 232, 240, 255], clear)));
        assert!(is_light_on_light_surface(&icon([250, 250, 250, 255], [255, 255, 255, 255])));
        assert!(!is_light_on_light_surface(&icon([24, 24, 27, 255], clear)));
        assert!(!is_light_on_light_surface(&icon([217, 119, 87, 255], clear)));
        assert!(!is_light_on_light_surface(&icon([24, 24, 27, 255], [255, 255, 255, 255])));
        assert!(!is_light_on_light_surface(&image::RgbaImage::new(16, 16)));
    }

    #[test]
    fn favicon_backing_check_reads_cached_png_files() {
        let dir = std::env::temp_dir().join(format!("multibot-favicon-luma-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let light = dir.join("light.png");
        let dark = dir.join("dark.png");
        icon([255, 255, 255, 255], [0, 0, 0, 0]).save(&light).unwrap();
        icon([24, 24, 27, 255], [0, 0, 0, 0]).save(&dark).unwrap();
        assert!(favicon_needs_dark_backing(&light));
        assert!(!favicon_needs_dark_backing(&dark));
        assert!(!favicon_needs_dark_backing(&dir.join("missing.png")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
