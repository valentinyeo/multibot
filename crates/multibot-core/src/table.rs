use multibot_proto::{ChatMessage, MessageBlock};

pub const MAX_TABLE_COLUMNS: usize = 16;
pub const ESTIMATED_ROW_HEIGHT: i32 = 34;
const ESTIMATED_CHAR_WIDTH: i32 = 8;
pub const MIN_COL_WIDTH: i32 = 96;
const MAX_COL_WIDTH: i32 = 340;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableSource {
    Pipe,
    Box,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColumnAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTable {
    pub source: TableSource,
    pub columns: usize,
    pub alignments: Vec<ColumnAlign>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub raw_markdown: String,
}

impl ParsedTable {
    pub fn column_widths(&self) -> Vec<i32> {
        let mut widths = vec![MIN_COL_WIDTH; self.columns];
        for (c, h) in self.headers.iter().enumerate().take(self.columns) {
            let est = (h.chars().count() as i32) * ESTIMATED_CHAR_WIDTH + 32;
            widths[c] = widths[c].max(est).min(MAX_COL_WIDTH);
        }
        for row in &self.rows {
            for (c, cell) in row.iter().enumerate().take(self.columns) {
                let est = (cell.chars().count() as i32) * ESTIMATED_CHAR_WIDTH + 28;
                widths[c] = widths[c].max(est).min(MAX_COL_WIDTH);
            }
        }
        widths
    }

    pub fn estimated_content_size(&self) -> (i32, i32) {
        let widths = self.column_widths();
        let content_w: i32 = widths.into_iter().sum::<i32>().max(MIN_COL_WIDTH);
        let total_rows = (self.rows.len() + 1) as i32;
        let content_h = (total_rows * ESTIMATED_ROW_HEIGHT).max(ESTIMATED_ROW_HEIGHT);
        (content_w, content_h)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedTable {
    pub byte_start: usize,
    pub byte_end: usize,
    pub table: ParsedTable,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableViewportCandidate {
    pub index: usize,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TableScroll {
    pub x: i32,
    pub y: i32,
}

impl TableScroll {
    /// Clamps scroll offsets into `[0, max(0, content - view)]` using `i64` arithmetic.
    /// Returns `true` iff `x` or `y` actually changed.
    pub fn scroll_by(
        &mut self,
        content_w: i32,
        content_h: i32,
        view_w: i32,
        view_h: i32,
        dx: i32,
        dy: i32,
    ) -> bool {
        let max_x = (content_w as i64 - view_w as i64).max(0);
        let max_y = (content_h as i64 - view_h as i64).max(0);
        let next_x = (self.x as i64 + dx as i64).clamp(0, max_x) as i32;
        let next_y = (self.y as i64 + dy as i64).clamp(0, max_y) as i32;
        let moved = next_x != self.x || next_y != self.y;
        self.x = next_x;
        self.y = next_y;
        moved
    }
}
/// Detects a CommonMark opening/closing code fence (3+ `` ` `` or `~` after up to 3 spaces).
fn detect_fence(line: &str) -> Option<(char, usize, &str)> {
    let trimmed_cr = line.strip_suffix('\r').unwrap_or(line);
    let leading_spaces = trimmed_cr.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &trimmed_cr[leading_spaces..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let info = &rest[count..];
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, count, info))
}

fn next_line_span(text: &str, start: usize) -> (usize, usize) {
    match text[start..].find('\n') {
        Some(rel) => (start + rel, start + rel + 1),
        None => (text.len(), text.len()),
    }
}

/// Extracts all GFM pipe tables and Unicode box-drawing tables from `text`,
/// strictly ignoring tables inside `` ``` `` or `~~~` fenced code blocks.
pub fn extract_tables_from_markdown(text: &str) -> Vec<ExtractedTable> {
    let mut results = Vec::new();
    let mut pos = 0usize;
    let mut fence: Option<(char, usize)> = None;

    while pos < text.len() {
        let (line_end, next_pos) = next_line_span(text, pos);
        let line = &text[pos..line_end];

        if let Some((fch, flen)) = fence {
            if let Some((ch, count, info)) = detect_fence(line)
                && ch == fch
                && count >= flen
                && info.trim().is_empty()
            {
                fence = None;
            }
            pos = next_pos;
            continue;
        }

        if let Some((ch, count, _)) = detect_fence(line) {
            fence = Some((ch, count));
            pos = next_pos;
            continue;
        }

        if let Some((table, consumed)) = parse_table_prefix(&text[pos..]) {
            let byte_end = pos + consumed;
            results.push(ExtractedTable {
                byte_start: pos,
                byte_end,
                table,
            });
            pos = if byte_end < text.len() && text.as_bytes()[byte_end] == b'\n' {
                byte_end + 1
            } else if byte_end > pos {
                byte_end
            } else {
                next_pos
            };
        } else {
            pos = next_pos;
        }
    }

    results
}

/// Parses a standalone GFM pipe or Unicode box-drawing table.
pub fn parse_table(text: &str) -> Option<ParsedTable> {
    let trimmed_start = text.trim_start_matches(['\r', '\n']);
    let (table, consumed) = parse_table_prefix(trimmed_start)?;
    if !trimmed_start[consumed..].trim().is_empty() {
        return None;
    }
    Some(table)
}

pub fn parse_table_prefix(slice: &str) -> Option<(ParsedTable, usize)> {
    parse_box_table_prefix(slice).or_else(|| parse_pipe_table_prefix(slice))
}

fn trim_cell_ws(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\r'])
}

/// Returns `true` if `pos` sits immediately after an unescaped `|` plus optional
/// horizontal ASCII whitespace (`' '` / `'\t'`), i.e., at the start of a subsequent
/// pipe-table cell.
fn is_at_pipe_cell_start(bytes: &[u8], pos: usize) -> bool {
    let mut k = pos;
    while k > 0 && matches!(bytes[k - 1], b' ' | b'\t') {
        k -= 1;
    }
    if k == 0 || bytes[k - 1] != b'|' {
        return false;
    }
    let pipe_idx = k - 1;
    let mut backslashes = 0usize;
    let mut idx = pipe_idx;
    while idx > 0 && bytes[idx - 1] == b'\\' {
        backslashes += 1;
        idx -= 1;
    }
    backslashes % 2 == 0
}

/// Returns `true` if `byte` can immediately follow a closing inline code span backtick
/// run (ASCII whitespace, `|`, closing/separator/Markdown wrapper punctuation, or
/// non-ASCII UTF-8 bytes), distinguishing a real closing run like `` `|` operator ``,
/// `` (`|`) ``, `` **`|`** ``, or `` `|`—or `` from a new cell's opening run like
/// `` | `b `` or `` | `b` ``.
fn is_code_span_close_follower(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t'
            | b'|'
            | b','
            | b'.'
            | b';'
            | b':'
            | b')'
            | b']'
            | b'}'
            | b'>'
            | b'!'
            | b'?'
            | b'*'
            | b'_'
            | b'~'
            | b'"'
            | b'\''
            | b'/'
            | b'-'
    ) || !byte.is_ascii()
}

/// Returns `true` iff `bytes[after_open..]` contains a contiguous closing run of backticks
/// of exact length `run` (per CommonMark inline code span rules), rejecting any candidate
/// matching-length run that sits at the start of a later pipe-table cell (e.g. `| `b`).
fn has_closing_backtick_run(bytes: &[u8], after_open: usize, run: usize) -> bool {
    let mut j = after_open;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let start = j;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            if j - start == run {
                if is_at_pipe_cell_start(bytes, start)
                    && j < bytes.len()
                    && !is_code_span_close_follower(bytes[j])
                {
                    return false;
                }
                return true;
            }
        } else {
            j += 1;
        }
    }
    false
}

fn has_closing_backtick_run_chars(chars: &[char], after_open: usize, run: usize) -> bool {
    let mut j = after_open;
    while j < chars.len() {
        if chars[j] == '`' {
            let start = j;
            while j < chars.len() && chars[j] == '`' {
                j += 1;
            }
            if j - start == run {
                return true;
            }
        } else {
            j += 1;
        }
    }
    false
}

/// Splits a GFM pipe table row into cells, respecting escaped `\|` and inline
/// backtick code spans (e.g. `` `a|b` `` or ``` ``a|b`` ```). Unclosed backtick runs
/// are emitted literally per CommonMark so they never swallow subsequent column pipes.
fn split_pipe_cells(line: &str) -> Vec<String> {
    let trimmed = trim_cell_ws(line);
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Strip optional leading `|`
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);

    // Strip optional trailing unescaped `|` that is not inside a closed backtick span
    let bytes = inner.as_bytes();
    let mut end_limit = bytes.len();
    if bytes.last() == Some(&b'|') {
        let mut backslashes = 0usize;
        let mut idx = bytes.len().saturating_sub(1);
        while idx > 0 && bytes[idx - 1] == b'\\' {
            backslashes += 1;
            idx -= 1;
        }
        if backslashes % 2 == 0 {
            let prefix = &bytes[..bytes.len() - 1];
            let mut in_ticks: Option<usize> = None;
            let mut i = 0usize;
            while i < prefix.len() {
                if in_ticks.is_none() && prefix[i] == b'\\' && i + 1 < prefix.len() {
                    i += 2;
                    continue;
                }
                if prefix[i] == b'`' {
                    let start_t = i;
                    while i < prefix.len() && prefix[i] == b'`' {
                        i += 1;
                    }
                    let run = i - start_t;
                    match in_ticks {
                        None => {
                            if has_closing_backtick_run(prefix, i, run) {
                                in_ticks = Some(run);
                            }
                        }
                        Some(open) if open == run => in_ticks = None,
                        _ => {}
                    }
                    continue;
                }
                i += 1;
            }
            if in_ticks.is_none() {
                end_limit = bytes.len() - 1;
            }
        }
    }

    let body = &inner[..end_limit];
    let b = body.as_bytes();
    let mut cells = Vec::new();
    let mut cell_start = 0usize;
    let mut i = 0usize;
    let mut in_ticks: Option<usize> = None;

    while i < b.len() {
        if in_ticks.is_none() && b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            continue;
        }
        if b[i] == b'`' {
            let start_t = i;
            while i < b.len() && b[i] == b'`' {
                i += 1;
            }
            let run = i - start_t;
            match in_ticks {
                None => {
                    if has_closing_backtick_run(b, i, run) {
                        in_ticks = Some(run);
                    }
                }
                Some(open) if open == run => in_ticks = None,
                _ => {}
            }
            continue;
        }
        if in_ticks.is_none() && b[i] == b'|' {
            cells.push(unescape_pipe_cell(trim_cell_ws(&body[cell_start..i])));
            cell_start = i + 1;
        }
        i += 1;
    }
    cells.push(unescape_pipe_cell(trim_cell_ws(&body[cell_start..])));
    cells
}

fn unescape_pipe_cell(cell: &str) -> String {
    if !cell.contains("\\|") {
        return cell.to_string();
    }
    let mut out = String::with_capacity(cell.len());
    let chars: Vec<char> = cell.chars().collect();
    let mut i = 0usize;
    let mut in_ticks: Option<usize> = None;
    while i < chars.len() {
        if chars[i] == '`' {
            let start = i;
            while i < chars.len() && chars[i] == '`' {
                out.push('`');
                i += 1;
            }
            let run = i - start;
            match in_ticks {
                None => {
                    if has_closing_backtick_run_chars(&chars, i, run) {
                        in_ticks = Some(run);
                    }
                }
                Some(open) if open == run => in_ticks = None,
                _ => {}
            }
            continue;
        }
        if in_ticks.is_none() && chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == '|' {
            out.push('|');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn parse_delimiter_cell(cell: &str) -> Option<ColumnAlign> {
    let trimmed = trim_cell_ws(cell);
    let left_colon = trimmed.starts_with(':');
    let right_colon = trimmed.ends_with(':');
    let inner = trimmed.strip_prefix(':').unwrap_or(trimmed);
    let inner = inner.strip_suffix(':').unwrap_or(inner);
    if inner.len() < 3 || !inner.bytes().all(|b| b == b'-') {
        return None;
    }
    let align = match (left_colon, right_colon) {
        (true, true) => ColumnAlign::Center,
        (false, true) => ColumnAlign::Right,
        _ => ColumnAlign::Left,
    };
    Some(align)
}

/// Parses a GFM pipe table at the start of `slice`.
pub fn parse_pipe_table_prefix(slice: &str) -> Option<(ParsedTable, usize)> {
    let (h_end, l1_start) = next_line_span(slice, 0);
    if l1_start >= slice.len() {
        return None;
    }
    let header_line = trim_cell_ws(&slice[..h_end]);
    if header_line.is_empty() || !header_line.contains('|') {
        return None;
    }

    let (d_end, mut pos) = next_line_span(slice, l1_start);
    let delim_line = trim_cell_ws(&slice[l1_start..d_end]);
    if delim_line.is_empty() || !delim_line.contains('|') {
        return None;
    }
    let delim_cells = split_pipe_cells(delim_line);
    let columns = delim_cells.len();
    if columns == 0 || columns > MAX_TABLE_COLUMNS {
        return None;
    }
    let mut alignments = Vec::with_capacity(columns);
    for cell in &delim_cells {
        alignments.push(parse_delimiter_cell(cell)?);
    }

    let headers = split_pipe_cells(header_line);
    if headers.len() != columns {
        return None;
    }

    // Reject a delimiter-only first line with no real header (e.g. `|---|---|` alone).
    if headers.iter().all(|h| parse_delimiter_cell(h).is_some()) {
        return None;
    }

    let mut rows = Vec::new();
    let mut consumed_end = d_end;

    while pos < slice.len() {
        let (row_end, next_pos) = next_line_span(slice, pos);
        let row_line = trim_cell_ws(&slice[pos..row_end]);
        if row_line.is_empty() || !row_line.contains('|') {
            break;
        }
        let mut cells = split_pipe_cells(row_line);
        cells.truncate(columns);
        while cells.len() < columns {
            cells.push(String::new());
        }
        rows.push(cells);
        consumed_end = row_end;
        pos = next_pos;
    }

    if headers.iter().all(|h| h.is_empty()) && rows.is_empty() {
        return None;
    }

    let raw_markdown = slice[..consumed_end].to_string();
    Some((
        ParsedTable {
            source: TableSource::Pipe,
            columns,
            alignments,
            headers,
            rows,
            raw_markdown,
        },
        consumed_end,
    ))
}

fn box_border_columns(line: &str, left: char, joint: char, right: char) -> usize {
    let trimmed = trim_cell_ws(line);
    let mut chars = trimmed.chars();
    if chars.next() != Some(left) {
        return 0;
    }
    let rest: Vec<char> = chars.collect();
    if rest.len() < 2 || *rest.last().unwrap() != right {
        return 0;
    }
    let inner = &rest[..rest.len() - 1];
    let mut columns = 1usize;
    let mut dashes = 0usize;
    for &ch in inner {
        if ch == '─' {
            dashes += 1;
        } else if ch == joint {
            if dashes == 0 {
                return 0;
            }
            columns += 1;
            dashes = 0;
        } else {
            return 0;
        }
    }
    if dashes == 0 || columns > MAX_TABLE_COLUMNS {
        return 0;
    }
    columns
}

fn split_box_cells(line: &str, expected_columns: usize) -> Option<Vec<String>> {
    let trimmed = trim_cell_ws(line);
    if !trimmed.starts_with('│') || !trimmed.ends_with('│') {
        return None;
    }
    let bar_count = trimmed.chars().filter(|&c| c == '│').count();
    if bar_count != expected_columns + 1 {
        return None;
    }
    let inner = &trimmed['│'.len_utf8()..trimmed.len() - '│'.len_utf8()];
    let cells: Vec<String> = inner
        .split('│')
        .map(|s| trim_cell_ws(s).to_string())
        .collect();
    if cells.len() != expected_columns {
        return None;
    }
    Some(cells)
}

/// Parses a Unicode box-drawing table (`┌─┬─┐` / `│` / `├─┼─┤` / `└─┴─┘`) at the start of `slice`.
pub fn parse_box_table_prefix(slice: &str) -> Option<(ParsedTable, usize)> {
    let (top_end, mut pos) = next_line_span(slice, 0);
    let columns = box_border_columns(&slice[..top_end], '┌', '┬', '┐');
    if columns == 0 || columns > MAX_TABLE_COLUMNS {
        return None;
    }

    enum BoxLine {
        Separator,
        Data(Vec<String>),
    }

    let mut lines: Vec<BoxLine> = Vec::new();
    let mut separators = 0usize;
    let mut data_in_group = 0usize;
    let mut consumed_end = 0usize;
    let mut closed = false;

    while pos < slice.len() {
        let (line_end, next_pos) = next_line_span(slice, pos);
        let line = &slice[pos..line_end];

        if box_border_columns(line, '└', '┴', '┘') == columns {
            if data_in_group == 0 {
                return None;
            }
            consumed_end = line_end;
            closed = true;
            break;
        } else if box_border_columns(line, '├', '┼', '┤') == columns {
            if data_in_group == 0 {
                return None;
            }
            separators += 1;
            data_in_group = 0;
            lines.push(BoxLine::Separator);
        } else if let Some(cells) = split_box_cells(line, columns) {
            data_in_group += 1;
            lines.push(BoxLine::Data(cells));
        } else {
            return None;
        }

        pos = next_pos;
    }

    if !closed || lines.is_empty() {
        return None;
    }

    let mut all_rows: Vec<Vec<String>> = Vec::new();
    let mut group = 0usize;
    let mut new_row = true;

    for item in lines {
        match item {
            BoxLine::Separator => {
                group += 1;
                new_row = true;
            }
            BoxLine::Data(cells) => {
                if new_row || (separators <= 1 && group > 0) || all_rows.is_empty() {
                    all_rows.push(cells);
                } else if let Some(last) = all_rows.last_mut() {
                    for (col, frag) in cells.into_iter().enumerate() {
                        if !frag.is_empty() {
                            if !last[col].is_empty() {
                                last[col].push(' ');
                            }
                            last[col].push_str(&frag);
                        }
                    }
                }
                new_row = false;
            }
        }
    }

    if all_rows.is_empty() {
        return None;
    }

    let headers = all_rows.remove(0);
    let raw_markdown = slice[..consumed_end].to_string();
    Some((
        ParsedTable {
            source: TableSource::Box,
            columns,
            alignments: vec![ColumnAlign::Left; columns],
            headers,
            rows: all_rows,
            raw_markdown,
        },
        consumed_end,
    ))
}

/// Picks the most visible table in `[view_top, view_bottom]`, else the nearest
/// off-screen table, else `None` when `candidates` is empty.
/// Ties break in favor of the later candidate.
#[allow(dead_code)]
pub fn select_table_for_expand(
    view_top: f32,
    view_bottom: f32,
    candidates: &[TableViewportCandidate],
) -> Option<usize> {
    let mut best_index: Option<usize> = None;
    let mut best_shown: f32 = 0.0;
    let mut best_gap: f32 = f32::INFINITY;

    for c in candidates {
        let shown = c.bottom.min(view_bottom) - c.top.max(view_top);
        if shown > 0.0 {
            if shown >= best_shown {
                best_index = Some(c.index);
                best_shown = shown;
            }
            continue;
        }
        if best_shown > 0.0 {
            continue;
        }
        let gap = if c.bottom <= view_top {
            view_top - c.bottom
        } else {
            c.top - view_bottom
        };
        if gap <= best_gap {
            best_index = Some(c.index);
            best_gap = gap;
        }
    }
    best_index
}

/// Scans `messages` from newest to oldest and returns the latest parsed table.
#[allow(dead_code)]
pub fn find_latest_table_in_messages(messages: &[ChatMessage]) -> Option<ParsedTable> {
    for msg in messages.iter().rev() {
        if !msg.blocks.is_empty() {
            for block in msg.blocks.iter().rev() {
                if let MessageBlock::Text { text } = block {
                    let tables = extract_tables_from_markdown(text);
                    if let Some(last) = tables.into_iter().last() {
                        return Some(last.table);
                    }
                }
            }
        }
        let tables = extract_tables_from_markdown(&msg.text);
        if let Some(last) = tables.into_iter().last() {
            return Some(last.table);
        }
    }
    None
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
