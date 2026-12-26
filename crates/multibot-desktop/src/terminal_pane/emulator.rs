use super::*;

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

    pub(super) fn row_links(&self, row: usize) -> Vec<(std::ops::Range<usize>, String)> {
        let wraps = |r| self.cell(r, self.cols - 1).is_some_and(|cell| cell.wrapped);
        let mut first = row;
        while first > 0 && wraps(first - 1) {
            first -= 1;
        }
        let mut last = row;
        while last + 1 < self.rows && wraps(last) {
            last += 1;
        }
        let mut text = String::new();
        let mut row_start = 0;
        let mut row_end = 0;
        for r in first..=last {
            if r == row {
                row_start = text.len();
            }
            for col in 0..self.cols {
                text.push(self.cell(r, col).map_or(' ', |cell| cell.c));
            }
            if r == row {
                row_end = text.len();
            }
        }
        crate::external_url::url_ranges(&text)
            .into_iter()
            .filter_map(|range| {
                let start = range.start.max(row_start);
                let end = range.end.min(row_end);
                (start < end).then(|| {
                    let start_col = text[row_start..start].chars().count();
                    let end_col = start_col + text[start..end].chars().count();
                    (start_col..end_col, text[range].to_string())
                })
            })
            .collect()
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
            };
            cols * rows
        ];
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
            cells[row * cols + col] = render_cell(indexed.cell, &colors);
        }
        TerminalScreen {
            cols,
            rows,
            cells,
            cursor: self.cursor(),
            title: self.title.clone(),
            bracketed_paste: self.bracketed_paste(),
            display_offset: content.display_offset,
        }
    }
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
    }
}
