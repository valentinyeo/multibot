use std::sync::LazyLock;

use anyhow::Result;
use collections::FxHashMap;
use itertools::Itertools;
use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL},
    Graphics::Gdi::{BI_BITFIELDS, BI_RGB},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
            GetClipboardData, GetClipboardFormatNameW, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
    },
    UI::Shell::{DragQueryFileW, HDROP},
};
use windows::core::{Owned, PCWSTR};

use gpui::{
    ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat, hash,
};

const DRAGDROP_GET_FILES_COUNT: u32 = 0xFFFFFFFF;

static CLIPBOARD_HASH_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal text hash")));
static CLIPBOARD_METADATA_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GPUI internal metadata")));
static CLIPBOARD_SVG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("image/svg+xml")));
static CLIPBOARD_GIF_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("GIF")));
static CLIPBOARD_PNG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("PNG")));
static CLIPBOARD_JPG_FORMAT: LazyLock<u32> =
    LazyLock::new(|| register_clipboard_format(windows::core::w!("JFIF")));

static IMAGE_FORMATS_MAP: LazyLock<FxHashMap<u32, ImageFormat>> = LazyLock::new(|| {
    let mut map = FxHashMap::default();
    map.insert(*CLIPBOARD_PNG_FORMAT, ImageFormat::Png);
    map.insert(*CLIPBOARD_GIF_FORMAT, ImageFormat::Gif);
    map.insert(*CLIPBOARD_JPG_FORMAT, ImageFormat::Jpeg);
    map.insert(*CLIPBOARD_SVG_FORMAT, ImageFormat::Svg);
    map
});

fn register_clipboard_format(format: PCWSTR) -> u32 {
    let ret = unsafe { RegisterClipboardFormatW(format) };
    if ret == 0 {
        panic!(
            "Error when registering clipboard format: {}",
            std::io::Error::last_os_error()
        );
    }
    log::debug!(
        "Registered clipboard format {} as {}",
        unsafe { format.display() },
        ret
    );
    ret
}

fn get_clipboard_data(format: u32) -> Option<LockedGlobal> {
    let global = HGLOBAL(unsafe { GetClipboardData(format).ok() }?.0);
    LockedGlobal::lock(global)
}

pub(crate) fn write_to_clipboard(item: ClipboardItem) {
    let Some(_clip) = ClipboardGuard::open() else {
        return;
    };

    let result: Result<()> = (|| {
        unsafe { EmptyClipboard()? };
        for entry in item.entries() {
            match entry {
                ClipboardEntry::String(string) => write_string(string)?,
                ClipboardEntry::Image(image) => write_image(image)?,
                ClipboardEntry::ExternalPaths(_) => {}
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        log::error!("Failed to write to clipboard: {e}");
    }
}

pub(crate) fn read_from_clipboard() -> Option<ClipboardItem> {
    let _clip = ClipboardGuard::open()?;

    let mut entries = Vec::new();
    let mut have_text = false;
    let mut image_formats = Vec::new();
    let mut have_files = false;

    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };

        if !have_text && format == CF_UNICODETEXT.0 as u32 {
            if let Some(entry) = read_string() {
                entries.push(entry);
                have_text = true;
            }
        } else if let Some(rank) = image_format_rank(format) {
            image_formats.push((rank, format));
        } else if !have_files && format == CF_HDROP.0 as u32 {
            if let Some(entry) = read_files() {
                entries.push(entry);
                have_files = true;
            }
        }
    }

    // Excel and Word put a preview bitmap next to copied text. Nobody pastes that bitmap, so do
    // not spend a PNG encode on it.
    let have_nonempty_text = entries
        .iter()
        .any(|entry| matches!(entry, ClipboardEntry::String(string) if !string.text.is_empty()));
    image_formats.retain(|&(_, format)| !(have_nonempty_text && is_dib_format(format)));
    image_formats.sort_by_key(|&(rank, _)| rank);
    entries.extend(
        image_formats
            .into_iter()
            .find_map(|(_, format)| read_image(format)),
    );

    if entries.is_empty() {
        log_unsupported_clipboard_formats();
        return None;
    }
    Some(ClipboardItem { entries })
}

pub(crate) fn with_file_names<F>(hdrop: HDROP, mut f: F)
where
    F: FnMut(String),
{
    let file_count = unsafe { DragQueryFileW(hdrop, DRAGDROP_GET_FILES_COUNT, None) };
    for file_index in 0..file_count {
        let filename_length = unsafe { DragQueryFileW(hdrop, file_index, None) } as usize;
        let mut buffer = vec![0u16; filename_length + 1];
        let ret = unsafe { DragQueryFileW(hdrop, file_index, Some(buffer.as_mut_slice())) };
        if ret == 0 {
            log::error!("unable to read file name of dragged file");
            continue;
        }
        match String::from_utf16(&buffer[0..filename_length]) {
            Ok(file_name) => f(file_name),
            Err(e) => log::error!("dragged file name is not UTF-16: {}", e),
        }
    }
}

fn set_clipboard_bytes<T>(data: &[T], format: u32) -> Result<()> {
    unsafe {
        let global = Owned::new(GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data))?);
        let ptr = GlobalLock(*global);
        anyhow::ensure!(!ptr.is_null(), "GlobalLock returned null");
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as _, data.len());
        GlobalUnlock(*global).ok();
        SetClipboardData(format, Some(HANDLE(global.0)))?;
        // SetClipboardData succeeded — the system now owns the memory.
        std::mem::forget(global);
    }
    Ok(())
}

fn get_clipboard_string(format: u32) -> Option<String> {
    let locked = get_clipboard_data(format)?;
    let bytes = locked.as_bytes();
    let words_len = bytes.len() / std::mem::size_of::<u16>();
    if words_len == 0 {
        return Some(String::new());
    }
    let slice = unsafe { std::slice::from_raw_parts(bytes.as_ptr() as *const u16, words_len) };
    let actual_len = slice.iter().position(|&c| c == 0).unwrap_or(words_len);
    Some(String::from_utf16_lossy(&slice[..actual_len]))
}

fn is_dib_format(format: u32) -> bool {
    format == CF_DIB.0 as u32 || format == CF_DIBV5.0 as u32
}

/// Read order for image formats, lowest first; `None` for anything else. Apps list them in any
/// order, and a DIB is the large copy that has usually lost its transparency.
fn image_format_rank(format: u32) -> Option<u8> {
    match IMAGE_FORMATS_MAP.get(&format) {
        Some(ImageFormat::Svg) => Some(1),
        Some(_) => Some(0),
        None if format == CF_DIB.0 as u32 => Some(2),
        None if format == CF_DIBV5.0 as u32 => Some(3),
        None => None,
    }
}

fn write_string(item: &ClipboardString) -> Result<()> {
    // CF_UNICODETEXT is null-terminated, so replace embedded NUL characters with spaces.
    let text = item.text.replace('\0', " ").replace("\r\n", "\n");
    // Windows applications expect CRLF line endings in CF_UNICODETEXT.
    let wide: Vec<u16> = text
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain(Some(0))
        .collect_vec();
    set_clipboard_bytes(&wide, CF_UNICODETEXT.0 as u32)?;

    if let Some(metadata) = item.metadata.as_ref() {
        let hash_bytes = ClipboardString::text_hash(&text).to_ne_bytes();
        set_clipboard_bytes(&hash_bytes, *CLIPBOARD_HASH_FORMAT)?;

        let wide: Vec<u16> = metadata.encode_utf16().chain(Some(0)).collect_vec();
        set_clipboard_bytes(&wide, *CLIPBOARD_METADATA_FORMAT)?;
    }
    Ok(())
}

fn write_image(item: &Image) -> Result<()> {
    let native_format = match item.format {
        ImageFormat::Svg => Some(*CLIPBOARD_SVG_FORMAT),
        ImageFormat::Gif => Some(*CLIPBOARD_GIF_FORMAT),
        ImageFormat::Png => Some(*CLIPBOARD_PNG_FORMAT),
        ImageFormat::Jpeg => Some(*CLIPBOARD_JPG_FORMAT),
        _ => None,
    };
    if let Some(format) = native_format {
        set_clipboard_bytes(item.bytes(), format)?;
    }

    // Also provide PNG and CF_DIB copies for broad compatibility. They are best effort: the
    // native format above is already on the clipboard. PNG goes first because readers take the
    // first format they know, and CF_DIB has no transparency.
    // SVG can't be rasterized by the image crate, so skip it.
    if item.format == ImageFormat::Svg {
        return Ok(());
    }
    let Some(image) = decode_image(item.bytes(), item.format) else {
        return Ok(());
    };
    if native_format != Some(*CLIPBOARD_PNG_FORMAT)
        && let Some(png) = convert_to_png(&image)
    {
        set_converted_bytes(&png, *CLIPBOARD_PNG_FORMAT);
    }
    if let Some(dib) = convert_to_dib(&image) {
        set_converted_bytes(&dib, CF_DIB.0 as u32);
    }
    Ok(())
}

fn set_converted_bytes(bytes: &[u8], format: u32) {
    if let Err(e) = set_clipboard_bytes(bytes, format) {
        log::warn!("Failed to write converted image as clipboard format {format}: {e}");
    }
}

fn decode_image(bytes: &[u8], format: ImageFormat) -> Option<image::DynamicImage> {
    image::load_from_memory_with_format(bytes, gpui_to_image_format(format)?)
        .map_err(|e| log::warn!("Failed to decode image for clipboard conversion: {e}"))
        .ok()
}

/// Encodes a 24-bit `CF_DIB`: a BMP without its 14-byte BITMAPFILEHEADER.
///
/// Transparency is blended onto white. A 32-bit BMP would get a BITMAPV4HEADER with bit masks,
/// which many apps misread.
fn convert_to_dib(image: &image::DynamicImage) -> Option<Vec<u8>> {
    const BITMAP_FILE_HEADER_LEN: usize = 14;
    let rgba = image.to_rgba8();
    let rgb = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let on_white = |channel: u8| {
            let alpha = u32::from(a);
            ((u32::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8
        };
        image::Rgb([on_white(r), on_white(g), on_white(b)])
    });
    let mut bmp = Vec::new();
    rgb.write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
        .map_err(|e| log::warn!("Failed to encode CF_DIB: {e}"))
        .ok()?;
    bmp.drain(..BITMAP_FILE_HEADER_LEN);
    Some(bmp)
}

fn convert_to_png(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| log::warn!("Failed to encode PNG: {e}"))
        .ok()?;
    Some(buf)
}

fn read_string() -> Option<ClipboardEntry> {
    // Normalize to LF so that apps the same line endings on every platform.
    let text = get_clipboard_string(CF_UNICODETEXT.0 as u32)?.replace("\r\n", "\n");
    let metadata = read_clipboard_metadata(&text);
    Some(ClipboardEntry::String(ClipboardString { text, metadata }))
}

fn read_clipboard_metadata(text: &str) -> Option<String> {
    let locked = get_clipboard_data(*CLIPBOARD_HASH_FORMAT)?;
    let hash_bytes: [u8; 8] = locked.as_bytes().get(..8)?.try_into().ok()?;
    let hash = u64::from_ne_bytes(hash_bytes);
    if hash != ClipboardString::text_hash(text) {
        return None;
    }
    get_clipboard_string(*CLIPBOARD_METADATA_FORMAT)
}

fn read_image(format: u32) -> Option<ClipboardEntry> {
    let locked = get_clipboard_data(format)?;
    let (bytes, image_format) = if is_dib_format(format) {
        convert_dib_to_image(locked.as_bytes())?
    } else {
        let image_format = *IMAGE_FORMATS_MAP.get(&format)?;
        (locked.as_bytes().to_vec(), image_format)
    };
    let id = hash(&bytes);
    Some(ClipboardEntry::Image(Image {
        format: image_format,
        bytes,
        id,
    }))
}

fn read_files() -> Option<ClipboardEntry> {
    let locked = get_clipboard_data(CF_HDROP.0 as u32)?;
    let hdrop = HDROP(locked.ptr as *mut _);
    let mut filenames = Vec::new();
    with_file_names(hdrop, |name| filenames.push(std::path::PathBuf::from(name)));
    Some(ClipboardEntry::ExternalPaths(ExternalPaths(
        filenames.into(),
    )))
}

/// Turns a DIB into a compact PNG, or into a BMP when the image crate cannot convert it.
fn convert_dib_to_image(dib: &[u8]) -> Option<(Vec<u8>, ImageFormat)> {
    let bmp = convert_dib_to_bmp(dib)?;
    let png = decode_image(&bmp, ImageFormat::Bmp).and_then(|image| {
        // In a 32-bit BI_RGB DIB the fourth byte is padding, not alpha.
        let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
        if compression == BI_RGB.0 {
            convert_to_png(&image.to_rgb8().into())
        } else {
            convert_to_png(&image)
        }
    });
    Some(match png {
        Some(png) => (png, ImageFormat::Png),
        None => (bmp, ImageFormat::Bmp),
    })
}

/// DIB is BMP without the 14-byte BITMAPFILEHEADER. Prepend one.
fn convert_dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    const INFO_HEADER_LEN: u32 = 40;
    if dib.len() < INFO_HEADER_LEN as usize {
        return None;
    }

    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    if header_size < INFO_HEADER_LEN {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);

    let color_table_size = if bit_count <= 8 {
        let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
        (if colors_used == 0 {
            1u32 << bit_count
        } else {
            colors_used
        })
        .checked_mul(4)?
    } else if compression == BI_BITFIELDS.0 && header_size == INFO_HEADER_LEN {
        12 // Larger headers already contain the masks.
    } else {
        0
    };

    let pixel_start = header_size.checked_add(color_table_size)?;
    if pixel_start as usize > dib.len() {
        return None;
    }
    let pixel_offset = pixel_start.checked_add(14)?;
    let file_size = u32::try_from(dib.len()).ok()?.checked_add(14)?;

    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]); // reserved
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

fn log_unsupported_clipboard_formats() {
    let count = unsafe { CountClipboardFormats() };
    let mut format = 0;
    for _ in 0..count {
        format = unsafe { EnumClipboardFormats(format) };
        let mut buffer = [0u16; 64];
        unsafe { GetClipboardFormatNameW(format, &mut buffer) };
        let format_name = String::from_utf16_lossy(&buffer);
        log::warn!(
            "Try to paste with unsupported clipboard format: {}, {}.",
            format,
            format_name
        );
    }
}

fn gpui_to_image_format(value: ImageFormat) -> Option<image::ImageFormat> {
    match value {
        ImageFormat::Png => Some(image::ImageFormat::Png),
        ImageFormat::Jpeg => Some(image::ImageFormat::Jpeg),
        ImageFormat::Webp => Some(image::ImageFormat::WebP),
        ImageFormat::Gif => Some(image::ImageFormat::Gif),
        ImageFormat::Bmp => Some(image::ImageFormat::Bmp),
        ImageFormat::Tiff => Some(image::ImageFormat::Tiff),
        other => {
            log::warn!("No image crate equivalent for format: {other:?}");
            None
        }
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        match unsafe { OpenClipboard(None) } {
            Ok(()) => Some(Self),
            Err(e) => {
                log::error!("Failed to open clipboard: {e}");
                None
            }
        }
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        if let Err(e) = unsafe { CloseClipboard() } {
            log::error!("Failed to close clipboard: {e}");
        }
    }
}

struct LockedGlobal {
    global: HGLOBAL,
    ptr: *const u8,
    size: usize,
}

impl LockedGlobal {
    fn lock(global: HGLOBAL) -> Option<Self> {
        let size = unsafe { GlobalSize(global) };
        let ptr = unsafe { GlobalLock(global) };
        if ptr.is_null() {
            return None;
        }
        Some(Self {
            global,
            ptr: ptr as *const u8,
            size,
        })
    }

    fn as_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.size) }
    }
}

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.global).ok() };
    }
}

#[cfg(test)]
pub(crate) fn read_raw_clipboard_text() -> Option<String> {
    let _clip = ClipboardGuard::open()?;
    get_clipboard_string(CF_UNICODETEXT.0 as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Top row red, green; bottom row blue, white.
    const PIXELS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];

    /// A 2x2 bottom-up DIB whose fourth byte per 32-bit pixel is `fourth`.
    fn dib(header_size: u32, bit_count: u16, compression: u32, fourth: u8) -> Vec<u8> {
        let mut dib = vec![0u8; header_size as usize];
        dib[0..4].copy_from_slice(&header_size.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&bit_count.to_le_bytes());
        dib[16..20].copy_from_slice(&compression.to_le_bytes());
        if compression == BI_BITFIELDS.0 {
            let masks = [0x00ff_0000u32, 0x0000_ff00, 0x0000_00ff].map(u32::to_le_bytes);
            if header_size == 40 {
                dib.extend_from_slice(masks.as_flattened());
            } else {
                dib[40..52].copy_from_slice(masks.as_flattened());
                dib[52..56].copy_from_slice(&0xff00_0000u32.to_le_bytes());
            }
        }
        for row in [&PIXELS[2..], &PIXELS[..2]] {
            for &[r, g, b] in row {
                dib.extend_from_slice(&[b, g, r]);
                if bit_count == 32 {
                    dib.push(fourth);
                }
            }
            if bit_count == 24 {
                dib.extend_from_slice(&[0; 2]); // rows are padded to four bytes
            }
        }
        dib
    }

    #[test]
    fn clipboard_dib_to_bmp_points_at_the_pixels() {
        for (header_size, bit_count, compression, pixel_offset) in [
            (40, 32, BI_RGB.0, 54u32),
            (40, 24, BI_RGB.0, 54),
            (40, 32, BI_BITFIELDS.0, 66),
            (124, 32, BI_RGB.0, 138),
            (124, 32, BI_BITFIELDS.0, 138),
        ] {
            let dib = dib(header_size, bit_count, compression, 0xff);
            let bmp = convert_dib_to_bmp(&dib).unwrap();
            let case = format!("{header_size} {bit_count} {compression}");
            assert!(bmp.starts_with(b"BM"), "{case}");
            assert_eq!(bmp[2..6], (bmp.len() as u32).to_le_bytes(), "{case}");
            assert_eq!(bmp[10..14], pixel_offset.to_le_bytes(), "{case}");
            assert_eq!(bmp[14..], dib, "{case}");
            let image = decode_image(&bmp, ImageFormat::Bmp).unwrap().to_rgb8();
            assert_eq!(image.as_raw(), PIXELS.as_flattened(), "{case}");
        }
    }

    #[test]
    fn clipboard_dib_with_zero_padding_becomes_an_opaque_png() {
        for header_size in [40, 124] {
            let (png, format) = convert_dib_to_image(&dib(header_size, 32, BI_RGB.0, 0)).unwrap();
            assert_eq!(format, ImageFormat::Png);
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            let image = decode_image(&png, ImageFormat::Png).unwrap().to_rgba8();
            let opaque: Vec<u8> = PIXELS
                .iter()
                .flat_map(|&[r, g, b]| [r, g, b, 255])
                .collect();
            assert_eq!(image.dimensions(), (2, 2));
            assert_eq!(image.into_raw(), opaque);
        }
    }

    #[test]
    fn clipboard_rejects_malformed_dibs() {
        let valid = dib(40, 32, BI_RGB.0, 0);
        assert!(convert_dib_to_bmp(&valid[..39]).is_none());
        for header_size in [12, 1_000, u32::MAX] {
            let mut dib = valid.clone();
            dib[0..4].copy_from_slice(&header_size.to_le_bytes());
            assert!(convert_dib_to_bmp(&dib).is_none(), "{header_size}");
        }
        let mut palette = valid;
        palette[14..16].copy_from_slice(&8u16.to_le_bytes());
        palette[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(convert_dib_to_bmp(&palette).is_none());
    }

    #[test]
    fn clipboard_prefers_encoded_images_over_dibs() {
        let mut formats = [
            CF_DIBV5.0 as u32,
            CF_DIB.0 as u32,
            *CLIPBOARD_SVG_FORMAT,
            *CLIPBOARD_PNG_FORMAT,
        ];
        formats.sort_by_key(|&format| image_format_rank(format));
        assert_eq!(
            formats,
            [
                *CLIPBOARD_PNG_FORMAT,
                *CLIPBOARD_SVG_FORMAT,
                CF_DIB.0 as u32,
                CF_DIBV5.0 as u32,
            ]
        );
        assert_eq!(image_format_rank(CF_UNICODETEXT.0 as u32), None);
    }
}
