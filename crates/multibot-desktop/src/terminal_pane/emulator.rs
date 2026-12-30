use super::*;
use alacritty_terminal::term::cell::Hyperlink;
use std::ops::Range;

/// Grid size passed to `alacritty_terminal`, which requires `alacritty_terminal::grid::Dimensions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerminalSize {
    pub cols: usize,
    pub rows: usize,
}

impl TerminalSize {
    /// Converts the measured grid-body area into rows x cols for the monospace cell
    /// metrics. `width`/`height` are the body box, so the header bar is already excluded.
    pub(crate) fn from_pixels(
        width: gpui_kit::Pixels,
        height: gpui_kit::Pixels,
        cell_width: f32,
    ) -> Self {
        let usable_width = (width.as_f32() - TERMINAL_GRID_PADDING_PX).max(1.0);
        let usable_height = (height.as_f32() - TERMINAL_GRID_PADDING_PX).max(1.0);
        let cell_width = if cell_width > 0.5 { cell_width } else { 7.5 };
        let cell_height = TERMINAL_FONT_SIZE_PX * TERMINAL_LINE_HEIGHT_MULT;
        Self::new(
            (usable_width / cell_width).floor() as usize,
            (usable_height / cell_height).floor() as usize,
        )
    }

    pub(crate) fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols: cols.max(MIN_TERMINAL_COLS),
            rows: rows.max(MIN_TERMINAL_ROWS),
        }
    }

    pub(super) fn pty_size(self) -> PtySize {
        PtySize {
            rows: self.rows.min(u16::MAX as usize) as u16,
            cols: self.cols.min(u16::MAX as usize) as u16,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self::new(DEFAULT_TERMINAL_COLS, DEFAULT_TERMINAL_ROWS)
    }
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// One rendered grid cell, resolved to RGB so the renderer stays pure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerminalCell {
    pub c: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wrapped: bool,
    /// Index into [`TerminalScreen::hyperlinks`] for OSC 8 links.
    pub hyperlink: Option<u16>,
}

/// Immutable snapshot of the visible grid, produced under the terminal lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TerminalScreen {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<TerminalCell>,
    pub cursor: Option<(usize, usize)>,
    pub title: Option<String>,
    pub bracketed_paste: bool,
    pub display_offset: usize,
    /// Distinct HTTP(S) targets of the OSC 8 links on screen.
    pub(super) hyperlinks: Vec<String>,
}

/// Rows joined back into the one line the program meant to print.
#[derive(Default)]
struct JoinedLine {
    text: String,
    rows: Vec<JoinedRow>,
}

/// The part of [`JoinedLine::text`] that came from one grid row.
struct JoinedRow {
    row: usize,
    start_col: usize,
    bytes: Range<usize>,
}

impl JoinedLine {
    /// Grid column of a byte inside `row`. Every cell contributes exactly one char.
    fn col(&self, row: &JoinedRow, byte: usize) -> usize {
        row.start_col + self.text[row.bytes.start..byte].chars().count()
    }
}

fn starts_with_scheme(text: &str, schemes: &[&str]) -> bool {
    schemes.iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    })
}

/// Characters that never belong to a URL a TUI wrapped by hand, box borders included.
fn ends_wrapped_url(c: char) -> bool {
    matches!(c, '<' | '>' | '"' | '\'' | '`' | '\u{2500}'..='\u{257F}')
}

impl TerminalScreen {
    pub(crate) fn cell(&self, row: usize, col: usize) -> Option<&TerminalCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells.get(row * self.cols + col)
    }

    /// Text of one row with trailing blanks trimmed, for tests and copy-to-clipboard.
    pub(crate) fn row_text(&self, row: usize) -> String {
        let mut text = String::with_capacity(self.cols);
        for col in 0..self.cols {
            text.push(self.cell(row, col).map_or(' ', |cell| cell.c));
        }
        text.trim_end().to_string()
    }

    /// Clickable column ranges on `row`, each with its full target URL.
    pub(super) fn row_links(&self, row: usize) -> Vec<(Range<usize>, String)> {
        let mut links = self.osc8_links(row);
        let osc8_count = links.len();
        let line = self.joined_line(row);
        let Some(part) = line.rows.iter().find(|part| part.row == row) else {
            return links;
        };
        for url in crate::external_url::url_ranges(&line.text) {
            let start = url.start.max(part.bytes.start);
            let end = url.end.min(part.bytes.end);
            if start >= end {
                continue;
            }
            let cols = line.col(part, start)..line.col(part, end);
            let overlaps_osc8 = links[..osc8_count]
                .iter()
                .any(|(osc8, _)| osc8.start < cols.end && cols.start < osc8.end);
            if !overlaps_osc8 {
                links.push((cols, line.text[url].to_string()));
            }
        }
        links.sort_by_key(|(cols, _)| cols.start);
        links
    }

    fn osc8_links(&self, row: usize) -> Vec<(Range<usize>, String)> {
        let id_at = |col| self.cell(row, col).and_then(|cell| cell.hyperlink);
        let mut links = Vec::new();
        let mut col = 0;
        while col < self.cols {
            let start = col;
            let id = id_at(start);
            col += 1;
            while col < self.cols && id_at(col) == id {
                col += 1;
            }
            if let Some(uri) = id.and_then(|id| self.hyperlinks.get(usize::from(id))) {
                links.push((start..col, uri.clone()));
            }
        }
        links
    }

    fn soft_wraps(&self, row: usize) -> bool {
        self.cell(row, self.cols - 1)
            .is_some_and(|cell| cell.wrapped)
    }

    /// The soft- or hard-wrapped line that contains `row`.
    fn joined_line(&self, row: usize) -> JoinedLine {
        // Whether a hard wrap joins depends on the URL's first row, so start above every
        // row that could be a continuation and decide the joins on the way down.
        let mut first = row;
        while first > 0 && (self.soft_wraps(first - 1) || self.continuation_cols(first).is_some()) {
            first -= 1;
        }
        let mut line = JoinedLine::default();
        let mut start_col = 0;
        for r in first..self.rows {
            let soft_wrapped = self.soft_wraps(r);
            let end_col = if soft_wrapped {
                self.cols
            } else {
                self.content_cols(r).end.max(start_col)
            };
            let start_byte = line.text.len();
            line.text.extend(
                (start_col..end_col).map(|col| self.cell(r, col).map_or(' ', |cell| cell.c)),
            );
            line.rows.push(JoinedRow {
                row: r,
                start_col,
                bytes: start_byte..line.text.len(),
            });
            if soft_wrapped {
                start_col = 0;
            } else if let Some(indent) = self.hard_wrap_indent(&line, r) {
                start_col = indent;
            } else if r < row {
                line = JoinedLine::default();
                start_col = 0;
            } else {
                break;
            }
        }
        line
    }

    /// Columns between the first and last non-blank cell of `row`; `0..0` when blank.
    fn content_cols(&self, row: usize) -> Range<usize> {
        let inked = |col: &usize| {
            self.cell(row, *col)
                .is_some_and(|cell| !cell.c.is_whitespace())
        };
        match ((0..self.cols).find(inked), (0..self.cols).rfind(inked)) {
            (Some(start), Some(last)) => start..last + 1,
            _ => 0..0,
        }
    }

    /// Columns of `row` when it looks like the rest of a URL: one barely indented word.
    fn continuation_cols(&self, row: usize) -> Option<Range<usize>> {
        const SCHEMES: [&str; 8] = [
            "http://", "https://", "file://", "ftp://", "mailto:", "ssh://", "ws://", "wss://",
        ];
        let cols = self.content_cols(row);
        if cols.is_empty() || cols.start > 4 {
            return None;
        }
        let text: String = cols
            .clone()
            .filter_map(|col| self.cell(row, col).map(|cell| cell.c))
            .collect();
        // Prompt glyphs and rulers (`❯`, `---`) are single words too, but not URL text.
        let is_url_text = text.chars().any(char::is_alphanumeric)
            && !text.chars().any(|c| {
                c.is_whitespace() || ends_wrapped_url(c) || !(c.is_ascii() || c.is_alphanumeric())
            });
        (is_url_text && !starts_with_scheme(&text, &SCHEMES)).then_some(cols)
    }

    /// Start column of the next row when `line`, which ends at `row`, is a URL that a TUI
    /// broke with a newline instead of letting the terminal wrap it.
    fn hard_wrap_indent(&self, line: &JoinedLine, row: usize) -> Option<usize> {
        let next = self.continuation_cols(row + 1)?;
        let end_col = self.content_cols(row).end;
        let wide_enough = end_col >= 40 || (self.cols >= 20 && end_col * 3 >= self.cols * 2);
        if !wide_enough {
            return None;
        }
        let url = line.text.rsplit(char::is_whitespace).next()?;
        if !starts_with_scheme(url, &["http://", "https://"]) || url.contains(ends_wrapped_url) {
            return None;
        }
        let url_byte = line.text.len() - url.len();
        let url_row = line
            .rows
            .iter()
            .find(|part| part.bytes.contains(&url_byte))?;
        if next.start > line.col(url_row, url_byte) {
            return None;
        }
        // A short row must be the URL's tail. `remote:` and `user@host:~$` often follow a
        // complete URL, and no real tail ends like they do.
        let label_or_prompt = next.end != end_col
            && self
                .cell(row + 1, next.end - 1)
                .is_some_and(|cell| matches!(cell.c, ':' | '$' | '#' | '%'));
        (!label_or_prompt).then_some(next.start)
    }

    /// Entire visible screen as plain text, one line per row, trailing blanks trimmed.
    pub(crate) fn to_text(&self) -> String {
        (0..self.rows)
            .map(|row| self.row_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(test)]
    pub(crate) fn cursor_row_text(&self) -> String {
        self.cursor
            .map(|(row, _)| self.row_text(row))
            .unwrap_or_default()
    }
}

pub(super) const ANSI_BASE_PALETTE: [Rgb; 16] = [
    Rgb {
        r: 0x1A,
        g: 0x1A,
        b: 0x1A,
    },
    Rgb {
        r: 0xE5,
        g: 0x5B,
        b: 0x5B,
    },
    Rgb {
        r: 0x5F,
        g: 0xC9,
        b: 0x77,
    },
    Rgb {
        r: 0xE5,
        g: 0xB5,
        b: 0x62,
    },
    Rgb {
        r: 0x60,
        g: 0xA5,
        b: 0xFA,
    },
    Rgb {
        r: 0xC0,
        g: 0x8B,
        b: 0xF0,
    },
    Rgb {
        r: 0x4F,
        g: 0xC1,
        b: 0xD1,
    },
    Rgb {
        r: 0xD8,
        g: 0xD8,
        b: 0xD8,
    },
    Rgb {
        r: 0x6E,
        g: 0x6E,
        b: 0x6E,
    },
    Rgb {
        r: 0xFF,
        g: 0x8A,
        b: 0x8A,
    },
    Rgb {
        r: 0x8A,
        g: 0xE8,
        b: 0x9C,
    },
    Rgb {
        r: 0xFF,
        g: 0xD3,
        b: 0x87,
    },
    Rgb {
        r: 0x8A,
        g: 0xC8,
        b: 0xFF,
    },
    Rgb {
        r: 0xD8,
        g: 0xB4,
        b: 0xFF,
    },
    Rgb {
        r: 0x8A,
        g: 0xE6,
        b: 0xF0,
    },
    Rgb {
        r: 0xF2,
        g: 0xF2,
        b: 0xF2,
    },
];

pub(crate) const TERMINAL_BG: Rgb = Rgb {
    r: 0x11,
    g: 0x11,
    b: 0x11,
};
pub(crate) const TERMINAL_FG: Rgb = Rgb {
    r: 0xF2,
    g: 0xF2,
    b: 0xF2,
};
pub(crate) const TERMINAL_CURSOR: Rgb = Rgb {
    r: 0x22,
    g: 0xC5,
    b: 0x5E,
};

/// Resolves an `alacritty_terminal` color to RGB, honouring palette overrides from the PTY.
pub(crate) fn resolve_color(color: Color, colors: &Colors, default: Rgb) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Named(named) => colors[named].unwrap_or_else(|| match named {
            NamedColor::Foreground | NamedColor::BrightForeground => TERMINAL_FG,
            NamedColor::Background => TERMINAL_BG,
            NamedColor::Cursor => TERMINAL_CURSOR,
            other => {
                let index = other as usize;
                if index < ANSI_BASE_PALETTE.len() {
                    ANSI_BASE_PALETTE[index]
                } else if (16..256).contains(&index) {
                    indexed_palette_color(index as u8)
                } else {
                    default
                }
            }
        }),
        Color::Indexed(index) => {
            colors[index as usize].unwrap_or_else(|| indexed_palette_color(index))
        }
    }
}

/// Standard xterm 256-color cube + grayscale ramp.
pub(crate) fn indexed_palette_color(index: u8) -> Rgb {
    if index < 16 {
        return ANSI_BASE_PALETTE[index as usize];
    }
    if index >= 232 {
        let level = 8 + (index as u32 - 232) * 10;
        let level = level.min(255) as u8;
        return Rgb {
            r: level,
            g: level,
            b: level,
        };
    }
    let index = index as u32 - 16;
    let steps = [0u8, 95, 135, 175, 215, 255];
    Rgb {
        r: steps[(index / 36) as usize % 6],
        g: steps[((index / 6) % 6) as usize],
        b: steps[(index % 6) as usize],
    }
}

/// Collects the replies the emulator owes the PTY (cursor position, device attributes).
///
/// Windows ConPTY sends `ESC[6n` on startup and prints nothing until it gets the answer,
/// so dropping these events leaves the pane blank.
#[derive(Clone, Default)]
struct PtyReplies(Arc<Mutex<Vec<String>>>);

impl PtyReplies {
    fn take(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|mut replies| std::mem::take(&mut *replies))
            .unwrap_or_default()
    }
}

impl EventListener for PtyReplies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event
            && let Ok(mut replies) = self.0.lock()
        {
            replies.push(text);
        }
    }
}

/// Shared terminal emulation state, written by the PTY reader thread and read by render.
pub(crate) struct TerminalEmulator {
    term: Term<PtyReplies>,
    replies: PtyReplies,
    processor: Processor,
    size: TerminalSize,
    title: Option<String>,
}

impl TerminalEmulator {
    pub(crate) fn new(size: TerminalSize) -> Self {
        let config = alacritty_terminal::term::Config {
            scrolling_history: TERMINAL_SCROLLBACK_LINES,
            ..Default::default()
        };
        let replies = PtyReplies::default();
        let term = Term::new(config, &size, replies.clone());
        Self {
            term,
            replies,
            processor: Processor::new(),
            size,
            title: None,
        }
    }

    /// Feeds raw PTY bytes through the ANSI parser into the grid and returns the replies
    /// those bytes asked for. The caller must write them back to the PTY.
    pub(crate) fn advance(&mut self, bytes: &[u8]) -> Vec<String> {
        self.processor.advance(&mut self.term, bytes);
        self.replies.take()
    }

    pub(crate) fn resize(&mut self, size: TerminalSize) -> bool {
        if size == self.size {
            return false;
        }
        self.term.resize(size);
        self.size = size;
        true
    }

    pub(crate) fn clear(&mut self) {
        self.term
            .scroll_display(alacritty_terminal::grid::Scroll::Top);
        self.term.grid_mut().reset();
    }

    pub(crate) fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Moves the display offset through scrollback. Positive values go toward older output.
    pub(crate) fn scroll(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.term
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
    }

    pub(crate) fn cursor(&self) -> Option<(usize, usize)> {
        let content = self.term.renderable_content();
        if !content.mode.contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let line = content.cursor.point.line.0;
        if line < 0 {
            return None;
        }
        Some((line as usize, content.cursor.point.column.0))
    }

    /// Flattens the visible grid into an owned snapshot (cheap to render, no lock held).
    pub(crate) fn snapshot(&self) -> TerminalScreen {
        let colors = *self.term.colors();
        let content = self.term.renderable_content();
        let cols = self.size.cols;
        let rows = self.size.rows;
        let mut cells = vec![
            TerminalCell {
                c: ' ',
                fg: TERMINAL_FG,
                bg: TERMINAL_BG,
                bold: false,
                italic: false,
                underline: false,
                inverse: false,
                wrapped: false,
                hyperlink: None,
            };
            cols * rows
        ];
        let mut hyperlinks = Vec::new();
        let mut last_link: Option<(Hyperlink, Option<u16>)> = None;
        for indexed in content.display_iter {
            let line = indexed.point.line.0;
            if line < 0 {
                continue;
            }
            let row = line as usize;
            let col = indexed.point.column.0;
            if row >= rows || col >= cols {
                continue;
            }
            let mut cell = render_cell(indexed.cell, &colors);
            if let Some(link) = indexed.cell.hyperlink() {
                cell.hyperlink = match &last_link {
                    Some((last, id)) if *last == link => *id,
                    _ => {
                        let id = intern_hyperlink(&mut hyperlinks, link.uri());
                        last_link = Some((link, id));
                        id
                    }
                };
            }
            cells[row * cols + col] = cell;
        }
        TerminalScreen {
            cols,
            rows,
            cells,
            cursor: self.cursor(),
            title: self.title.clone(),
            bracketed_paste: self.bracketed_paste(),
            display_offset: content.display_offset,
            hyperlinks,
        }
    }
}

/// Index of `uri` in `hyperlinks`, adding it when new. Only HTTP(S) targets are kept.
fn intern_hyperlink(hyperlinks: &mut Vec<String>, uri: &str) -> Option<u16> {
    if let Some(known) = hyperlinks.iter().position(|known| known == uri) {
        return u16::try_from(known).ok();
    }
    if !crate::external_url::is_http_url(uri) {
        return None;
    }
    let id = u16::try_from(hyperlinks.len()).ok()?;
    hyperlinks.push(uri.to_string());
    Some(id)
}

fn render_cell(cell: &Cell, colors: &Colors) -> TerminalCell {
    let inverse = cell.flags.contains(Flags::INVERSE);
    let mut fg = resolve_color(cell.fg, colors, TERMINAL_FG);
    let mut bg = resolve_color(cell.bg, colors, TERMINAL_BG);
    if cell.flags.contains(Flags::BOLD) && cell.fg == Color::Named(NamedColor::Foreground) {
        fg = TERMINAL_FG;
    }
    if cell.flags.contains(Flags::DIM) {
        fg = Rgb {
            r: (fg.r as u16 * 3 / 4) as u8,
            g: (fg.g as u16 * 3 / 4) as u8,
            b: (fg.b as u16 * 3 / 4) as u8,
        };
    }
    if cell.flags.contains(Flags::HIDDEN) {
        fg = bg;
    }
    if inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    TerminalCell {
        c: if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            ' '
        } else {
            cell.c
        },
        fg,
        bg,
        bold: cell.flags.contains(Flags::BOLD),
        italic: cell.flags.intersects(Flags::ITALIC | Flags::BOLD_ITALIC),
        underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
        inverse,
        wrapped: cell.flags.contains(Flags::WRAPLINE),
        hyperlink: None,
    }
}
