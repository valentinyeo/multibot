use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_IMPORT: AtomicU64 = AtomicU64::new(0);
const MAX_BYTES: u64 = 512 * 1024;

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

pub fn import_favicon_to_dir(source: &Path, dir: &Path) -> Result<String> {
    ensure!(
        std::fs::metadata(source)?.is_file(),
        "favicon must be a regular file"
    );
    let file = std::fs::File::open(source).context("open favicon")?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "favicon must be a regular file");
    ensure!(metadata.len() <= MAX_BYTES, "favicon exceeds 512 KiB");
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "favicon exceeds 512 KiB");
    let format = image::guess_format(&bytes).context("unrecognized favicon image")?;
    let ext = match format {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Gif => "gif",
        image::ImageFormat::Ico => "ico",
        image::ImageFormat::Bmp => "bmp",
        _ => anyhow::bail!("unsupported favicon format"),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().context("invalid favicon image")?;
    let filename = format!("{}.{ext}", &format!("{:x}", Sha256::digest(&bytes))[..16]);
    std::fs::create_dir_all(dir)?;
    let target = dir.join(&filename);
    if target.is_file() {
        return Ok(filename);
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
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result?;
    Ok(filename)
}
