use super::*;

/// Backward-compatible Slice 1 helper delegating to the unified rich parser.
#[cfg(test)]
pub fn read_messages_from_file(
    agent: AgentKind,
    path: &Path,
    start_offset: u64,
    tail: Option<usize>,
) -> Result<(Vec<ChatMessage>, u64)> {
    if start_offset == 0 {
        let page = read_history_page(agent, path, None, None, tail, None)?;
        return Ok((page.messages, page.latest_offset));
    }
    match read_history_delta(agent, path, start_offset, None)? {
        DeltaRead::Unchanged { offset, .. } => Ok((Vec::new(), offset)),
        DeltaRead::Appended {
            mut messages,
            latest_offset,
            ..
        } => {
            if let Some(max_tail) = tail
                && messages.len() > max_tail
            {
                let drop = messages.len() - max_tail;
                messages.drain(0..drop);
            }
            Ok((messages, latest_offset))
        }
        DeltaRead::ResetRequired { .. } => {
            let page = read_history_page(agent, path, None, None, tail, None)?;
            Ok((page.messages, page.latest_offset))
        }
    }
}

pub(super) struct CollectedLine {
    arena_start: usize,
    arena_end: usize,
    raw_start: u64,
    raw_end: u64,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_history_page(
    file: &mut File,
    mut parsed: ParsedSlice,
    aligned_start: u64,
    aligned_end: u64,
    effective_before: Option<u64>,
    tail: Option<usize>,
    file_size: u64,
    file_mtime_ms: i64,
) -> std::io::Result<HistoryPage> {
    let mut oldest_offset = aligned_start;
    if effective_before.is_none()
        && let Some(max_tail) = tail
        && parsed.messages.len() > max_tail
    {
        let drop_count = parsed.messages.len() - max_tail;
        parsed.messages.drain(0..drop_count);
        if let Some((first_start, _)) = parsed.messages.first().and_then(|m| m.source_byte_range) {
            oldest_offset = first_start;
        }
    }

    let probe_sha256 = compute_probe_sha256(file, aligned_end)?;
    let has_more = oldest_offset > 0;

    Ok(HistoryPage {
        messages: parsed.messages,
        oldest_offset,
        latest_offset: aligned_end,
        has_more,
        file_size,
        file_mtime_ms,
        probe_sha256,
        todos: parsed.todos,
        tail_activity: parsed.tail_activity,
        has_pending_question: parsed.has_pending_question,
        model: parsed.model,
        pending_stop_hook_block: parsed.pending_stop_hook_block,
    })
}

/// Unified bounded history reader for `ClientRequest::ReadHistory` and `WatchSession`.
pub fn read_history_page(
    agent: AgentKind,
    path: &Path,
    before_offset: Option<u64>,
    max_bytes: Option<usize>,
    tail: Option<usize>,
    known_probe: Option<&str>,
) -> Result<HistoryPage> {
    let provider = provider_for(agent);
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HistoryPage {
                messages: Vec::new(),
                oldest_offset: 0,
                latest_offset: 0,
                has_more: false,
                file_size: 0,
                file_mtime_ms: 0,
                probe_sha256: sha256_hex(&[]),
                todos: Vec::new(),
                tail_activity: TailActivity::Unknown,
                has_pending_question: false,
                model: None,
                pending_stop_hook_block: false,
            });
        }
        Err(err) => return Err(err.into()),
    };
    let meta = file.metadata()?;
    let file_size = meta.len();
    let file_mtime_ms = meta.modified().map(system_time_ms).unwrap_or(0);
    // The adapters share the 256 KiB live-delta budget, including duplicated text/block output.
    let page_ceiling = if matches!(agent, AgentKind::Pi | AgentKind::Cursor) {
        MAX_HISTORY_LINE_BYTES
    } else {
        HARD_HISTORY_MAX_BYTES
    };
    let budget = max_bytes
        .unwrap_or(DEFAULT_HISTORY_MAX_BYTES)
        .clamp(1, page_ceiling) as u64;

    if before_offset == Some(0) {
        return Ok(HistoryPage {
            messages: Vec::new(),
            oldest_offset: 0,
            latest_offset: 0,
            has_more: false,
            file_size,
            file_mtime_ms,
            probe_sha256: sha256_hex(&[]),
            todos: Vec::new(),
            tail_activity: TailActivity::Unknown,
            has_pending_question: false,
            model: None,
            pending_stop_hook_block: false,
        });
    }

    // Validate `before_offset` and `known_probe`. If stale/mismatched, fall back
    // safely to a fresh tail window from EOF.
    let (effective_before, end_bound) = match before_offset {
        Some(b) => {
            let stale = if b > file_size {
                true
            } else if let Some(kp) = known_probe {
                compute_probe_sha256(&mut file, b).ok().as_deref() != Some(kp)
            } else {
                false
            };
            if stale {
                (None, file_size)
            } else {
                (Some(b), b)
            }
        }
        None => (None, file_size),
    };

    if end_bound == 0 {
        return Ok(HistoryPage {
            messages: Vec::new(),
            oldest_offset: 0,
            latest_offset: 0,
            has_more: false,
            file_size,
            file_mtime_ms,
            probe_sha256: sha256_hex(&[]),
            todos: Vec::new(),
            tail_activity: TailActivity::Unknown,
            has_pending_question: false,
            model: None,
            pending_stop_hook_block: false,
        });
    }

    // Backward newline-aligned reader with zero-overhead fast path and bounded streaming
    // base64 scrubbing slow path. Every normal and scrubbed line preserves exact on-disk
    // `(raw_start, raw_end)` offsets and raw-file `probe_sha256`.
    let mut scan_end = end_bound;
    let mut oldest_offset = end_bound;
    let mut latest_offset: Option<u64> = None;
    let mut scrubbed_budget_left = budget as usize;
    let mut raw_bytes_scanned = 0u64;
    let arena_cap = (budget as usize).max(MAX_HISTORY_LINE_BYTES);
    let mut arena: Vec<u8> = Vec::new();
    let mut segments: Vec<CollectedLine> = Vec::new();
    let mut buf = Vec::new();

    let push_segment = |arena: &mut Vec<u8>,
                        segments: &mut Vec<CollectedLine>,
                        bytes: &[u8],
                        raw_start: u64,
                        raw_end: u64|
     -> bool {
        let arena_start = arena.len();
        if !extend_capped(arena, bytes, arena_cap) {
            return false;
        }
        let arena_end = arena.len();
        segments.push(CollectedLine {
            arena_start,
            arena_end,
            raw_start,
            raw_end,
        });
        true
    };

    loop {
        if scan_end == 0 || scrubbed_budget_left == 0 {
            break;
        }
        if latest_offset.is_some() && raw_bytes_scanned >= MAX_RAW_SCAN_BYTES_PER_PAGE {
            break;
        }

        let window = (scrubbed_budget_left as u64).min(scan_end);
        let raw_start = scan_end.saturating_sub(window);
        let read_len = (scan_end - raw_start) as usize;
        buf.resize(read_len, 0);
        file.seek(SeekFrom::Start(raw_start))?;
        file.read_exact(&mut buf)?;
        raw_bytes_scanned += window;

        let first_nl = buf.iter().position(|&b| b == b'\n');
        let (start_in_buf, cand_start) = if raw_start == 0 {
            (0usize, 0u64)
        } else if let Some(pos) = first_nl {
            (pos + 1, raw_start + (pos as u64) + 1)
        } else {
            (buf.len(), scan_end)
        };

        let tail_slice = &buf[start_in_buf..];
        let (end_in_buf, cand_end) = match tail_slice.iter().rposition(|&b| b == b'\n') {
            Some(pos) => (start_in_buf + pos + 1, cand_start + (pos as u64) + 1),
            None => (start_in_buf, cand_start),
        };

        let has_complete_bytes = end_in_buf > start_in_buf;
        if has_complete_bytes {
            latest_offset.get_or_insert(cand_end);
            let complete_slice = &buf[start_in_buf..end_in_buf];
            let has_oversized_inline = has_line_exceeding(complete_slice, MAX_HISTORY_LINE_BYTES);
            let rem_after_raw = scrubbed_budget_left.saturating_sub(complete_slice.len());
            let inspect_straddling_fast = raw_start > 0
                && first_nl
                    .is_some_and(|p| should_inspect_straddling_line(&buf[..=p], rem_after_raw));

            // ZERO-OVERHEAD FAST PATH (normal non-base64 pages: zero extra seeks or copies)
            if segments.is_empty() && !has_oversized_inline && !inspect_straddling_fast {
                let parsed = provider.parse_slice(complete_slice, cand_start);
                drop(buf);
                return Ok(finalize_history_page(
                    &mut file,
                    parsed,
                    cand_start,
                    cand_end,
                    effective_before,
                    tail,
                    file_size,
                    file_mtime_ms,
                )?);
            }

            // SLOW PATH: collect line spans in `complete_slice`, then iterate newest-to-oldest
            // so `segments` stays in reverse chronological order.
            let mut spans: Vec<(usize, usize, usize)> = Vec::new();
            let mut cursor = 0usize;
            while cursor < complete_slice.len() {
                let Some(rel_nl) = complete_slice[cursor..].iter().position(|&b| b == b'\n') else {
                    break;
                };
                let line_end_idx = cursor + rel_nl;
                let trimmed_end =
                    if line_end_idx > cursor && complete_slice[line_end_idx - 1] == b'\r' {
                        line_end_idx - 1
                    } else {
                        line_end_idx
                    };
                spans.push((cursor, trimmed_end, line_end_idx + 1));
                cursor = line_end_idx + 1;
            }

            for &(rel_start, trimmed_end, rel_end) in spans.iter().rev() {
                let raw_line_len = rel_end - rel_start;
                let line_raw_start = cand_start + rel_start as u64;
                let line_raw_end = cand_start + rel_end as u64;
                let trimmed = &complete_slice[rel_start..trimmed_end];
                if raw_line_len <= MAX_HISTORY_LINE_BYTES {
                    if push_segment(
                        &mut arena,
                        &mut segments,
                        trimmed,
                        line_raw_start,
                        line_raw_end,
                    ) {
                        scrubbed_budget_left = scrubbed_budget_left.saturating_sub(raw_line_len);
                        oldest_offset = line_raw_start;
                    } else {
                        break;
                    }
                } else {
                    if let Some(scrubbed) = scrub_line_bytes(trimmed, MAX_HISTORY_LINE_BYTES - 1)
                        && push_segment(
                            &mut arena,
                            &mut segments,
                            &scrubbed,
                            line_raw_start,
                            line_raw_end,
                        )
                    {
                        scrubbed_budget_left =
                            scrubbed_budget_left.saturating_sub(scrubbed.len() + 1);
                    }
                    // Inline oversized non-base64 lines are skipped cleanly without charging budget.
                    oldest_offset = line_raw_start;
                }
            }

            let inspect_straddling = raw_start > 0
                && scrubbed_budget_left > 0
                && raw_bytes_scanned < MAX_RAW_SCAN_BYTES_PER_PAGE
                && first_nl.is_some_and(|p| {
                    should_inspect_straddling_line(&buf[..=p], scrubbed_budget_left)
                });
            if !inspect_straddling {
                break;
            }

            // Release `buf` BEFORE backward scan + streaming scrub to keep peak heap minimal.
            buf.clear();
            buf.shrink_to(0);
            let line_start = find_line_start_backward(&mut file, raw_start)?;
            raw_bytes_scanned += raw_start - line_start;
            let line_len = cand_start - line_start;

            let candidate = if line_len <= MAX_HISTORY_LINE_BYTES as u64
                && line_len <= scrubbed_budget_left as u64
            {
                Some(read_exact_line_trimmed(&mut file, line_start, cand_start)?)
            } else {
                scrub_line_range_from_file(
                    &mut file,
                    line_start,
                    cand_start,
                    MAX_HISTORY_LINE_BYTES - 1,
                )?
            };

            if let Some(bytes) = candidate
                && bytes.len() < scrubbed_budget_left
                && push_segment(&mut arena, &mut segments, &bytes, line_start, cand_start)
            {
                scrubbed_budget_left -= bytes.len() + 1;
                oldest_offset = line_start;
                scan_end = line_start;
                continue;
            }
            break;
        }

        if raw_start == 0 {
            if latest_offset.is_none() {
                oldest_offset = 0;
                latest_offset = Some(0);
            }
            break;
        }

        // `raw_start > 0` and no complete line lay inside `[raw_start .. scan_end)`.
        // Release `buf` BEFORE backward scan + streaming scrub.
        buf.clear();
        buf.shrink_to(0);
        let line_start = find_line_start_backward(&mut file, raw_start)?;
        raw_bytes_scanned += raw_start - line_start;

        if let Some(pos) = first_nl {
            // Single complete line `[line_start .. line_end)` longer than `window`.
            let line_end = raw_start + (pos as u64) + 1;
            latest_offset.get_or_insert(line_end);
            let line_len = line_end - line_start;

            if line_len <= MAX_HISTORY_LINE_BYTES as u64
                && (line_len <= scrubbed_budget_left as u64 || segments.is_empty())
            {
                let bytes = read_exact_line_trimmed(&mut file, line_start, line_end)?;
                if push_segment(&mut arena, &mut segments, &bytes, line_start, line_end) {
                    oldest_offset = line_start;
                    scrubbed_budget_left = scrubbed_budget_left.saturating_sub(line_len as usize);
                    scan_end = line_start;
                    if scrubbed_budget_left == 0 {
                        break;
                    }
                    continue;
                }
                break;
            }

            match scrub_line_range_from_file(
                &mut file,
                line_start,
                line_end,
                MAX_HISTORY_LINE_BYTES - 1,
            )? {
                Some(scrubbed)
                    if scrubbed.len() < scrubbed_budget_left || segments.is_empty() =>
                {
                    if push_segment(&mut arena, &mut segments, &scrubbed, line_start, line_end) {
                        oldest_offset = line_start;
                        scrubbed_budget_left =
                            scrubbed_budget_left.saturating_sub(scrubbed.len() + 1);
                        scan_end = line_start;
                        if scrubbed_budget_left == 0 {
                            break;
                        }
                        continue;
                    }
                    break;
                }
                Some(_) => {
                    // Valid scrubbed line won't fit remaining budget; next page will read it.
                    break;
                }
                None => {
                    // Irreducible giant non-base64 line: if no lines collected yet, skip cleanly
                    // so `oldest_offset` strictly decreases; otherwise stop before it.
                    if segments.is_empty() {
                        oldest_offset = line_start;
                    }
                    break;
                }
            }
        } else {
            // Zero '\n' bytes in `[raw_start .. scan_end)`: incomplete trailing line at EOF
            // (or mid-line `before_offset`). When `line_start > 0`, byte `line_start - 1` is
            // '\n', so advancing `scan_end = line_start` lands the next iteration on the
            // preceding complete line while keeping `latest_offset == None` (so a >16 MiB
            // incomplete tail still allows reading the preceding page without exceeding O(1)
            // chunk memory).
            if line_start == 0 {
                if latest_offset.is_none() {
                    oldest_offset = 0;
                    latest_offset = Some(0);
                }
                break;
            }
            scan_end = line_start;
        }
    }

    drop(buf);
    segments.reverse();
    let line_slices: Vec<LineSlice<'_>> = segments
        .iter()
        .map(|s| LineSlice {
            bytes: &arena[s.arena_start..s.arena_end],
            start_offset: s.raw_start,
            end_offset: s.raw_end,
        })
        .collect();
    let parsed = provider.parse_lines(&line_slices);
    drop(line_slices);
    drop(segments);
    drop(arena);

    Ok(finalize_history_page(
        &mut file,
        parsed,
        oldest_offset,
        latest_offset.unwrap_or(0),
        effective_before,
        tail,
        file_size,
        file_mtime_ms,
    )?)
}

/// Scans backward from `before_pos` in bounded 64 KiB chunks to find the start offset of
/// the line spanning `before_pos` (i.e. byte immediately after the nearest preceding `\n`,
/// or `0` if this is the first line in the file).
/// Incremental delta reader used by `watcher.rs` for live `inotify` streaming.
///
/// Strictly caps any buffered read at `MAX_HISTORY_LINE_BYTES` (`256 KiB`): normal appends
/// `<= 64 KiB` are read directly, larger bursts are scanned in 64 KiB chunks and batched up to
/// `256 KiB`, and any single complete line exceeding `MAX_HISTORY_LINE_BYTES` is stream-scrubbed
/// in 64 KiB chunks (parsing base64 image records while skipping irreducible non-base64 giants
/// cleanly with zero large allocation).
pub fn read_history_delta(
    agent: AgentKind,
    path: &Path,
    prev_offset: u64,
    prev_probe: Option<&str>,
) -> Result<DeltaRead> {
    const FAST_READ_MAX_BYTES: u64 = 64 * 1024;
    const DELTA_BATCH_MAX_BYTES: u64 = MAX_HISTORY_LINE_BYTES as u64;

    let provider = provider_for(agent);
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();

    if file_size < prev_offset {
        return Ok(DeltaRead::ResetRequired { file_size });
    }

    if prev_offset > 0
        && let Some(expected_probe) = prev_probe
    {
        let actual = compute_probe_sha256(&mut file, prev_offset)?;
        if actual != expected_probe {
            return Ok(DeltaRead::ResetRequired { file_size });
        }
    }

    if file_size == prev_offset {
        let probe = match prev_probe {
            Some(p) => p.to_string(),
            None => compute_probe_sha256(&mut file, prev_offset)?,
        };
        return Ok(DeltaRead::Unchanged {
            offset: prev_offset,
            probe_sha256: probe,
        });
    }

    let remaining = file_size - prev_offset;
    if remaining <= FAST_READ_MAX_BYTES {
        let read_len = remaining as usize;
        file.seek(SeekFrom::Start(prev_offset))?;
        let mut buf = vec![0u8; read_len];
        file.read_exact(&mut buf)?;

        let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
            let probe = match prev_probe {
                Some(p) => p.to_string(),
                None => compute_probe_sha256(&mut file, prev_offset)?,
            };
            return Ok(DeltaRead::Unchanged {
                offset: prev_offset,
                probe_sha256: probe,
            });
        };

        let complete_len = last_nl + 1;
        let parsed = provider.parse_slice(&buf[..complete_len], prev_offset);
        if parsed.suppressed_stop_hook_draft {
            return Ok(DeltaRead::ResetRequired { file_size });
        }
        let latest_offset = prev_offset + complete_len as u64;
        let probe_sha256 = compute_probe_sha256(&mut file, latest_offset)?;
        return Ok(DeltaRead::Appended {
            messages: parsed.messages,
            latest_offset,
            probe_sha256,
            todos: parsed.todos,
            tail_activity: parsed.tail_activity,
            has_pending_question: parsed.has_pending_question,
            pending_stop_hook_block: parsed.pending_stop_hook_block,
            first_turn_outcome: parsed.first_turn_outcome,
        });
    }

    // Large pending delta (`> 64 KiB`): locate complete line boundaries using only 64 KiB chunks
    // before allocating a parse buffer (capped strictly at `MAX_HISTORY_LINE_BYTES = 256 KiB`).
    let batch_end = prev_offset
        .saturating_add(DELTA_BATCH_MAX_BYTES)
        .min(file_size);
    let complete_end =
        if let Some(last_nl) = find_last_newline_in_range(&mut file, prev_offset, batch_end)? {
            last_nl + 1
        } else if batch_end == file_size {
            // Incomplete trailing line `<= 256 KiB` with no '\n' yet.
            let probe = match prev_probe {
                Some(p) => p.to_string(),
                None => compute_probe_sha256(&mut file, prev_offset)?,
            };
            return Ok(DeltaRead::Unchanged {
                offset: prev_offset,
                probe_sha256: probe,
            });
        } else {
            // Single line starting at `prev_offset` already exceeds `MAX_HISTORY_LINE_BYTES` (256 KiB).
            // Scan forward strictly in 64 KiB chunks to find its terminating '\n'.
            let Some(nl_pos) = find_line_end_forward(&mut file, batch_end, file_size)? else {
                // Partial trailing JSONL line (> 256 KiB) without '\n' — do not advance offset!
                let probe = match prev_probe {
                    Some(p) => p.to_string(),
                    None => compute_probe_sha256(&mut file, prev_offset)?,
                };
                return Ok(DeltaRead::Unchanged {
                    offset: prev_offset,
                    probe_sha256: probe,
                });
            };

            // Single complete JSONL record exceeds MAX_HISTORY_LINE_BYTES: attempt bounded streaming
            // base64 scrubbing before falling back to skipping cleanly past `\n`.
            let line_end = nl_pos + 1;
            let probe_sha256 = compute_probe_sha256(&mut file, line_end)?;
            if let Some(scrubbed) = scrub_line_range_from_file(
                &mut file,
                prev_offset,
                line_end,
                MAX_HISTORY_LINE_BYTES - 1,
            )? {
                let line = LineSlice {
                    bytes: &scrubbed,
                    start_offset: prev_offset,
                    end_offset: line_end,
                };
                let parsed = provider.parse_lines(&[line]);
                if parsed.suppressed_stop_hook_draft {
                    return Ok(DeltaRead::ResetRequired { file_size });
                }
                return Ok(DeltaRead::Appended {
                    messages: parsed.messages,
                    latest_offset: line_end,
                    probe_sha256,
                    todos: parsed.todos,
                    tail_activity: parsed.tail_activity,
                    has_pending_question: parsed.has_pending_question,
                    pending_stop_hook_block: parsed.pending_stop_hook_block,
                    first_turn_outcome: parsed.first_turn_outcome,
                });
            }
            return Ok(DeltaRead::Appended {
                messages: Vec::new(),
                latest_offset: line_end,
                probe_sha256,
                todos: Vec::new(),
                tail_activity: TailActivity::Unknown,
                has_pending_question: false,
                pending_stop_hook_block: false,
                first_turn_outcome: FirstTurnOutcome::None,
            });
        };

    let complete_len = (complete_end - prev_offset) as usize;
    file.seek(SeekFrom::Start(prev_offset))?;
    let mut buf = vec![0u8; complete_len];
    file.read_exact(&mut buf)?;

    let parsed = provider.parse_slice(&buf, prev_offset);
    drop(buf);
    if parsed.suppressed_stop_hook_draft {
        return Ok(DeltaRead::ResetRequired { file_size });
    }
    let probe_sha256 = compute_probe_sha256(&mut file, complete_end)?;

    Ok(DeltaRead::Appended {
        messages: parsed.messages,
        latest_offset: complete_end,
        probe_sha256,
        todos: parsed.todos,
        tail_activity: parsed.tail_activity,
        has_pending_question: parsed.has_pending_question,
        pending_stop_hook_block: parsed.pending_stop_hook_block,
        first_turn_outcome: parsed.first_turn_outcome,
    })
}
