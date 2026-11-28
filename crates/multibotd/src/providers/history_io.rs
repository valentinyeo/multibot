use super::*;

pub struct LineSlice<'a> {
    pub bytes: &'a [u8],
    pub start_offset: u64,
    pub end_offset: u64,
}

/// Iterates strictly `\n`-terminated JSONL lines, yielding exact file byte offsets and
/// skipping any single record whose raw byte length (including `\n`) exceeds
/// `MAX_HISTORY_LINE_BYTES` (256 KiB).
pub fn iter_complete_lines<'a>(bytes: &'a [u8], base_offset: u64) -> Vec<LineSlice<'a>> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some(rel_nl) = bytes[cursor..].iter().position(|&b| b == b'\n') else {
            // Incomplete trailing line without '\n' — never yield!
            break;
        };
        let line_end_idx = cursor + rel_nl;
        let raw_line_len = (line_end_idx - cursor) + 1;
        let start_offset = base_offset + cursor as u64;
        let end_offset = base_offset + (line_end_idx as u64) + 1;
        let trimmed = if line_end_idx > cursor && bytes[line_end_idx - 1] == b'\r' {
            &bytes[cursor..line_end_idx - 1]
        } else {
            &bytes[cursor..line_end_idx]
        };
        cursor = line_end_idx + 1;
        if raw_line_len > MAX_HISTORY_LINE_BYTES {
            continue;
        }
        out.push(LineSlice {
            bytes: trimmed,
            start_offset,
            end_offset,
        });
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes lowercase 64-hex SHA-256 of the up-to-64 bytes ending at `offset`:
/// `[offset.saturating_sub(64) .. offset]`.
pub fn compute_probe_sha256(file: &mut File, offset: u64) -> std::io::Result<String> {
    if offset == 0 {
        return Ok(sha256_hex(&[]));
    }
    let start = offset.saturating_sub(PROBE_WINDOW_BYTES);
    let len = (offset - start) as usize;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(sha256_hex(&buf))
}

pub(super) fn read_exact_line_trimmed(
    file: &mut File,
    line_start: u64,
    line_end: u64,
) -> std::io::Result<Vec<u8>> {
    let content_end = line_end.saturating_sub(1); // exclude terminating '\n'
    let len = content_end.saturating_sub(line_start) as usize;
    let mut out = vec![0u8; len];
    if len > 0 {
        file.seek(SeekFrom::Start(line_start))?;
        file.read_exact(&mut out)?;
        if out.last() == Some(&b'\r') {
            out.pop();
        }
    }
    Ok(out)
}

pub(super) fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

pub(super) fn tail_looks_like_base64(slice: &[u8]) -> bool {
    // 1. Starts with >= 16 consecutive raw base64 chars (counting `\/` as 1 char),
    //    indicating `raw_start` likely landed inside a base64 run starting earlier.
    let mut lead = 0usize;
    let mut i = 0usize;
    while i < slice.len() {
        if is_raw_b64_body(slice[i]) {
            lead += 1;
            i += 1;
        } else if slice[i] == b'\\' && i + 1 < slice.len() && slice[i + 1] == b'/' {
            lead += 1;
            i += 2;
        } else {
            break;
        }
        if lead >= 16 {
            return true;
        }
    }

    // 2. First 128 bytes contain `;base64,` (split `data:image/...;base64,` header).
    let head = &slice[..slice.len().min(DATA_URI_PREFIX_MAX_LEN)];
    if contains_ascii_ci(head, b";base64,") {
        return true;
    }

    // 3. Contains `data:image/` or `data:image\/` (ASCII case-insensitive).
    if contains_ascii_ci(slice, b"data:image/") || contains_ascii_ci(slice, b"data:image\\/") {
        return true;
    }

    // 4. Contains >= 256 consecutive raw base64 chars (counting `\/` as 1 char).
    let mut run = 0usize;
    let mut idx = 0usize;
    while idx < slice.len() {
        if is_raw_b64_body(slice[idx]) {
            run += 1;
            idx += 1;
            if run >= RAW_BASE64_MIN_LEN {
                return true;
            }
        } else if slice[idx] == b'\\' && idx + 1 < slice.len() && slice[idx + 1] == b'/' {
            run += 1;
            idx += 2;
            if run >= RAW_BASE64_MIN_LEN {
                return true;
            }
        } else {
            run = 0;
            idx += 1;
        }
    }

    false
}

pub(super) fn should_inspect_straddling_line(straddling_tail: &[u8], rem_budget: usize) -> bool {
    if rem_budget == 0 {
        return false;
    }
    if straddling_tail.len() < rem_budget {
        return true;
    }
    tail_looks_like_base64(straddling_tail)
}

pub(super) fn has_line_exceeding(slice: &[u8], max_line_bytes: usize) -> bool {
    let mut cursor = 0usize;
    while cursor < slice.len() {
        let Some(rel_nl) = slice[cursor..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let raw_line_len = rel_nl + 1;
        if raw_line_len > max_line_bytes {
            return true;
        }
        cursor += raw_line_len;
    }
    false
}

pub(super) fn find_line_start_backward(file: &mut File, before_pos: u64) -> std::io::Result<u64> {
    const SCAN_CHUNK: u64 = 64 * 1024;
    let mut cursor = before_pos;
    let mut chunk = Vec::new();
    while cursor > 0 {
        let start = cursor.saturating_sub(SCAN_CHUNK);
        let len = (cursor - start) as usize;
        chunk.resize(len, 0);
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut chunk)?;
        if let Some(pos) = chunk.iter().rposition(|&b| b == b'\n') {
            return Ok(start + (pos as u64) + 1);
        }
        cursor = start;
    }
    Ok(0)
}

/// Scans backward from `before_pos` in bounded 64 KiB chunks up to `max_scan_bytes` to find
/// the start offset of the line spanning `before_pos`. Returns `Ok(None)` if no `\n` (and not
/// offset `0`) is reached within `max_scan_bytes`.
pub(super) fn find_line_start_backward_bounded(
    file: &mut File,
    before_pos: u64,
    max_scan_bytes: u64,
) -> std::io::Result<Option<u64>> {
    const SCAN_CHUNK: u64 = 64 * 1024;
    let mut cursor = before_pos;
    let mut scanned = 0u64;
    let mut chunk = Vec::new();
    while cursor > 0 {
        let remaining_budget = max_scan_bytes.saturating_sub(scanned);
        if remaining_budget == 0 {
            return Ok(None);
        }
        let step = cursor.min(SCAN_CHUNK).min(remaining_budget);
        let start = cursor - step;
        let len = step as usize;
        chunk.resize(len, 0);
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut chunk)?;
        if let Some(pos) = chunk.iter().rposition(|&b| b == b'\n') {
            return Ok(Some(start + (pos as u64) + 1));
        }
        scanned += step;
        cursor = start;
    }
    Ok(Some(0))
}

/// Scans forward from `from_pos` up to `file_size` in bounded 64 KiB chunks to locate the
/// first `\n` byte (the end of a line exceeding `HARD_HISTORY_MAX_BYTES`).
/// Returns `Ok(Some(nl_offset))` for the absolute file offset of that `\n`, or `Ok(None)` if
/// `file_size` is reached without finding `\n`.
pub(super) fn find_line_end_forward(
    file: &mut File,
    from_pos: u64,
    file_size: u64,
) -> std::io::Result<Option<u64>> {
    const SCAN_CHUNK: u64 = 64 * 1024;
    let mut cursor = from_pos;
    let mut chunk = Vec::new();
    while cursor < file_size {
        let len = (file_size - cursor).min(SCAN_CHUNK) as usize;
        chunk.resize(len, 0);
        file.seek(SeekFrom::Start(cursor))?;
        file.read_exact(&mut chunk)?;
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            return Ok(Some(cursor + (pos as u64)));
        }
        cursor += len as u64;
    }
    Ok(None)
}

/// Scans `[from_pos .. end_pos)` in bounded 64 KiB chunks to find the absolute file offset
/// of the **last** `\n` within that window, without allocating a multi-MiB buffer.
pub(super) fn find_last_newline_in_range(
    file: &mut File,
    from_pos: u64,
    end_pos: u64,
) -> std::io::Result<Option<u64>> {
    const SCAN_CHUNK: u64 = 64 * 1024;
    let mut cursor = from_pos;
    let mut last_nl: Option<u64> = None;
    let mut chunk = Vec::new();
    while cursor < end_pos {
        let len = (end_pos - cursor).min(SCAN_CHUNK) as usize;
        chunk.resize(len, 0);
        file.seek(SeekFrom::Start(cursor))?;
        file.read_exact(&mut chunk)?;
        if let Some(pos) = chunk.iter().rposition(|&b| b == b'\n') {
            last_nl = Some(cursor + (pos as u64));
        }
        cursor += len as u64;
    }
    Ok(last_nl)
}
