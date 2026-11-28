use super::*;

pub(super) fn extend_capped(out: &mut Vec<u8>, slice: &[u8], max_bytes: usize) -> bool {
    let needed = out.len().saturating_add(slice.len());
    if needed > max_bytes {
        return false;
    }
    if needed > out.capacity() {
        let target = out
            .capacity()
            .saturating_mul(2)
            .max(needed)
            .max(4096)
            .min(max_bytes);
        out.reserve_exact(target - out.len());
    }
    out.extend_from_slice(slice);
    true
}

#[inline]
pub(super) fn is_raw_b64_body(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'/'
}

#[inline]
pub(super) fn is_data_uri_b64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-')
}

/// Matches `[^;\s"'<>)]` from `BASE64_RE`, excluding `\` (handled as JSON escape).
#[inline]
pub(super) fn is_data_uri_subtype_byte(b: u8) -> bool {
    (0x21..0x7F).contains(&b) && !matches!(b, b';' | b'"' | b'\'' | b'<' | b'>' | b')' | b'\\')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JsonStringState {
    /// Outside any JSON string literal; bytes pass through verbatim.
    Outside,
    /// Inside `"..."`; feeds bytes to Layer 2 scrubber.
    InString,
    /// Immediately after `\` inside `"..."`.
    InEscape,
    /// Inside `\uXXXX` inside `"..."`; `rem` in `1..=4`. Prevents the 4 hex digits from
    /// ever being merged into a following base64 run (which would produce invalid `\u[image omitted]`).
    InUnicodeEscape { rem: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DataUriStage {
    /// Matching `image/` case-insensitively (`pos` in `0..6`, accepting `\/` for `/`).
    ImagePrefix(u8),
    /// Matching `<subtype>` (`[^;\s"'<>)]+`). `has_any` requires >= 1 byte before `;`.
    Subtype { has_any: bool },
    /// Matching `base64,` case-insensitively (`pos` in `0..7`).
    Base64Suffix(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScrubState {
    Idle,
    /// Buffering `< 256` consecutive `[A-Za-z0-9+/]` (or `\/`) chars in `pending`.
    RawCandidate {
        char_count: usize,
    },
    /// Saw `data:` (case-insensitive); matching `image/<subtype>;base64,`.
    DataUriHeader(DataUriStage),
    /// Matched `data:image/<subtype>;base64,`; consuming `[A-Za-z0-9+/=_-]+`.
    DataUriPayload {
        seen_payload: bool,
    },
    /// Matched `>= 256` raw base64 chars; consuming remaining body chars and up to 2 `=` padding bytes.
    ConsumingRaw {
        eq_seen: u8,
    },
}

/// Bounded-memory two-layer byte-level FSM that scrubs `data:image/...;base64,...` URIs and
/// `>= 256`-char raw base64 runs strictly inside JSON string literals while preserving JSON
/// escape validity and multi-byte UTF-8 across arbitrary chunk boundaries.
pub(crate) struct StreamingBase64Scrubber {
    out: Vec<u8>,
    max_out: usize,
    pending: Vec<u8>,
    json: JsonStringState,
    scrub: ScrubState,
    overflowed: bool,
}

impl StreamingBase64Scrubber {
    pub(crate) fn new(max_out: usize) -> Self {
        Self {
            out: Vec::new(),
            max_out,
            pending: Vec::with_capacity(RAW_BASE64_MIN_LEN),
            json: JsonStringState::Outside,
            scrub: ScrubState::Idle,
            overflowed: false,
        }
    }

    pub(crate) fn feed_chunk(&mut self, chunk: &[u8]) -> bool {
        if self.overflowed {
            return false;
        }
        for &b in chunk {
            if !self.feed_byte(b) {
                self.overflowed = true;
                return false;
            }
        }
        true
    }

    #[inline]
    fn emit(&mut self, bytes: &[u8]) -> bool {
        extend_capped(&mut self.out, bytes, self.max_out)
    }

    fn flush_pending(&mut self) -> bool {
        if self.pending.is_empty() {
            return true;
        }
        if !extend_capped(&mut self.out, &self.pending, self.max_out) {
            return false;
        }
        self.pending.clear();
        true
    }

    fn flush_scrub_state(&mut self) -> bool {
        let state = self.scrub;
        self.scrub = ScrubState::Idle;
        match state {
            ScrubState::Idle => true,
            ScrubState::RawCandidate { .. }
            | ScrubState::DataUriHeader(_)
            | ScrubState::DataUriPayload {
                seen_payload: false,
            } => self.flush_pending(),
            ScrubState::DataUriPayload { seen_payload: true } | ScrubState::ConsumingRaw { .. } => {
                self.pending.clear();
                self.emit(OMITTED_MARKER)
            }
        }
    }

    fn feed_byte(&mut self, b: u8) -> bool {
        match self.json {
            JsonStringState::Outside => {
                if b == b'"' {
                    self.json = JsonStringState::InString;
                }
                self.emit(&[b])
            }
            JsonStringState::InString => {
                if b == b'"' {
                    if !self.flush_scrub_state() {
                        return false;
                    }
                    self.json = JsonStringState::Outside;
                    self.emit(b"\"")
                } else if b == b'\\' {
                    self.json = JsonStringState::InEscape;
                    true
                } else {
                    self.feed_in_string(b, &[b])
                }
            }
            JsonStringState::InEscape => {
                if b == b'/' {
                    self.json = JsonStringState::InString;
                    self.feed_in_string(b'/', b"\\/")
                } else if b == b'u' {
                    if !self.flush_scrub_state() {
                        return false;
                    }
                    self.json = JsonStringState::InUnicodeEscape { rem: 4 };
                    self.emit(b"\\u")
                } else {
                    if !self.flush_scrub_state() {
                        return false;
                    }
                    self.json = JsonStringState::InString;
                    self.emit(&[b'\\', b])
                }
            }
            JsonStringState::InUnicodeEscape { rem } => {
                if b == b'"' {
                    self.json = JsonStringState::Outside;
                    self.emit(b"\"")
                } else if b == b'\\' {
                    self.json = JsonStringState::InEscape;
                    true
                } else {
                    self.json = if rem > 1 {
                        JsonStringState::InUnicodeEscape { rem: rem - 1 }
                    } else {
                        JsonStringState::InString
                    };
                    self.emit(&[b])
                }
            }
        }
    }

    fn feed_in_string(&mut self, logical: u8, raw: &[u8]) -> bool {
        loop {
            match self.scrub {
                ScrubState::Idle => {
                    if is_raw_b64_body(logical) {
                        self.pending.clear();
                        self.pending.extend_from_slice(raw);
                        self.scrub = ScrubState::RawCandidate { char_count: 1 };
                        return true;
                    }
                    return self.emit(raw);
                }
                ScrubState::RawCandidate { char_count } => {
                    if is_raw_b64_body(logical) {
                        let next = char_count + 1;
                        if next >= RAW_BASE64_MIN_LEN {
                            self.pending.clear();
                            self.scrub = ScrubState::ConsumingRaw { eq_seen: 0 };
                        } else {
                            self.pending.extend_from_slice(raw);
                            self.scrub = ScrubState::RawCandidate { char_count: next };
                        }
                        return true;
                    }
                    if logical == b':'
                        && self.pending.len() >= 4
                        && self.pending[self.pending.len() - 4..].eq_ignore_ascii_case(b"data")
                    {
                        let split = self.pending.len() - 4;
                        if split > 0
                            && !extend_capped(&mut self.out, &self.pending[..split], self.max_out)
                        {
                            return false;
                        }
                        self.pending.drain(..split);
                        self.pending.extend_from_slice(raw);
                        self.scrub = ScrubState::DataUriHeader(DataUriStage::ImagePrefix(0));
                        return true;
                    }
                    if !self.flush_pending() {
                        return false;
                    }
                    self.scrub = ScrubState::Idle;
                    return self.emit(raw);
                }
                ScrubState::DataUriHeader(stage) => {
                    let next_stage = if self.pending.len() + raw.len() > DATA_URI_PREFIX_MAX_LEN {
                        None
                    } else {
                        match stage {
                            DataUriStage::ImagePrefix(pos) => {
                                if logical.to_ascii_lowercase() == b"image/"[pos as usize] {
                                    if pos + 1 == 6 {
                                        Some(ScrubState::DataUriHeader(DataUriStage::Subtype {
                                            has_any: false,
                                        }))
                                    } else {
                                        Some(ScrubState::DataUriHeader(DataUriStage::ImagePrefix(
                                            pos + 1,
                                        )))
                                    }
                                } else {
                                    None
                                }
                            }
                            DataUriStage::Subtype { has_any } => {
                                if logical == b';' && has_any {
                                    Some(ScrubState::DataUriHeader(DataUriStage::Base64Suffix(0)))
                                } else if is_data_uri_subtype_byte(logical) {
                                    Some(ScrubState::DataUriHeader(DataUriStage::Subtype {
                                        has_any: true,
                                    }))
                                } else {
                                    None
                                }
                            }
                            DataUriStage::Base64Suffix(pos) => {
                                if logical.to_ascii_lowercase() == b"base64,"[pos as usize] {
                                    if pos + 1 == 7 {
                                        Some(ScrubState::DataUriPayload {
                                            seen_payload: false,
                                        })
                                    } else {
                                        Some(ScrubState::DataUriHeader(DataUriStage::Base64Suffix(
                                            pos + 1,
                                        )))
                                    }
                                } else {
                                    None
                                }
                            }
                        }
                    };

                    if let Some(next) = next_stage {
                        self.pending.extend_from_slice(raw);
                        self.scrub = next;
                        return true;
                    }
                    // Header mismatch: flush pending verbatim, return to Idle, and re-dispatch.
                    if !self.flush_pending() {
                        return false;
                    }
                    self.scrub = ScrubState::Idle;
                }
                ScrubState::DataUriPayload { seen_payload } => {
                    if is_data_uri_b64_char(logical) {
                        if !seen_payload {
                            self.pending.clear();
                            self.scrub = ScrubState::DataUriPayload { seen_payload: true };
                        }
                        return true;
                    }
                    if seen_payload {
                        if !self.emit(OMITTED_MARKER) {
                            return false;
                        }
                    } else if !self.flush_pending() {
                        return false;
                    }
                    self.scrub = ScrubState::Idle;
                    return self.emit(raw);
                }
                ScrubState::ConsumingRaw { eq_seen } => {
                    if eq_seen == 0 && is_raw_b64_body(logical) {
                        return true;
                    }
                    if logical == b'=' && eq_seen < 2 {
                        self.scrub = ScrubState::ConsumingRaw {
                            eq_seen: eq_seen + 1,
                        };
                        return true;
                    }
                    if !self.emit(OMITTED_MARKER) {
                        return false;
                    }
                    self.scrub = ScrubState::Idle;
                    // Re-dispatch `(logical, raw)` in `Idle` (e.g., fresh run or `data:` after `=`).
                }
            }
        }
    }

    pub(crate) fn finish(mut self) -> Option<Vec<u8>> {
        if self.overflowed {
            return None;
        }
        if !self.flush_scrub_state() {
            return None;
        }
        if self.json == JsonStringState::InEscape && !self.emit(b"\\") {
            return None;
        }
        if self.out.last() == Some(&b'\r') {
            self.out.pop();
        }
        Some(self.out)
    }
}

/// Streams raw file range `[line_start .. line_end)` (where `line_end` is immediately after `\n`)
/// in fixed 64 KiB chunks through `StreamingBase64Scrubber`.
/// Returns `Ok(None)` immediately without reading if the raw line exceeds `MAX_SCRUB_RAW_LINE_BYTES`
/// (16 MiB) or if scrubbed output exceeds `max_scrubbed_bytes`.
pub(crate) fn scrub_line_range_from_file(
    file: &mut File,
    line_start: u64,
    line_end: u64,
    max_scrubbed_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    if line_end.saturating_sub(line_start) > MAX_SCRUB_RAW_LINE_BYTES {
        return Ok(None);
    }
    let content_end = line_end.saturating_sub(1); // exclude terminating '\n'
    if content_end <= line_start {
        return Ok(Some(Vec::new()));
    }
    let chunk_cap = (content_end - line_start).min(SCRUB_CHUNK_BYTES as u64) as usize;
    let mut chunk = vec![0u8; chunk_cap];
    let mut scrubber = StreamingBase64Scrubber::new(max_scrubbed_bytes);
    let mut cursor = line_start;
    file.seek(SeekFrom::Start(line_start))?;
    while cursor < content_end {
        let to_read = (content_end - cursor).min(chunk_cap as u64) as usize;
        file.read_exact(&mut chunk[..to_read])?;
        if !scrubber.feed_chunk(&chunk[..to_read]) {
            return Ok(None);
        }
        cursor += to_read as u64;
    }
    Ok(scrubber.finish())
}

pub(crate) fn scrub_line_bytes(trimmed: &[u8], max_scrubbed_bytes: usize) -> Option<Vec<u8>> {
    if trimmed.len() as u64 > MAX_SCRUB_RAW_LINE_BYTES {
        return None;
    }
    let mut scrubber = StreamingBase64Scrubber::new(max_scrubbed_bytes);
    if !scrubber.feed_chunk(trimmed) {
        return None;
    }
    scrubber.finish()
}
