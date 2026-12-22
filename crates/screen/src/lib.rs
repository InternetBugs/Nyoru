#![doc = include_str!("../README.md")]

mod decoder;
mod history;

use decoder::Decoder;
use history::{History, Replay};
use serde_json::{Value, json};

const MAX_ROWS: u16 = 200;
const MAX_COLS: u16 = 400;

// Wide glyphs need two cells. vt100 also needs a previous row on soft wrap.
fn size(cols: u16, rows: u16) -> (u16, u16) {
    (rows.clamp(2, MAX_ROWS), cols.clamp(2, MAX_COLS))
}

/// A bounded terminal snapshot and an independent window of recent changes.
pub struct Screen {
    decoder: Decoder,
    terminal: Terminal,
    replay: Replay,
}

impl Screen {
    /// Dimensions are in columns, then rows, as in xterm.js.
    pub fn new(cols: u16, rows: u16) -> Self {
        let (rows, cols) = size(cols, rows);
        Self {
            decoder: Decoder::default(),
            terminal: Terminal {
                parser: vt100::Parser::new(rows, cols, decoder::PAGE + 1),
                history: History::default(),
                margins: [String::new(), String::new()],
                title: None,
                cwd: None,
                bell: 0,
            },
            replay: Replay::default(),
        }
    }

    /// A size change invalidates ANSI offsets computed for the old grid.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (rows, cols) = size(cols, rows);
        if self.terminal.parser.screen().size() == (rows, cols) {
            return;
        }
        self.terminal.resize(rows, cols);
        self.replay.reset();
    }

    /// Consume arbitrary PTY chunks, including incomplete UTF-8 and escapes.
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut delta = history::Delta::default();
        self.decoder
            .feed(bytes, |token| self.terminal.apply(token, &mut delta));
        self.replay.commit(delta);
    }

    /// Last published revision. Incomplete or filtered sequences do not advance it.
    pub fn seq(&self) -> u64 {
        self.replay.seq
    }

    /// A fresh reader supplies None. Each subsequent read supplies its last seq.
    /// Resize xterm to the reported dimensions, reset if requested, then write ansi.
    pub fn view(&self, after: Option<u64>) -> Value {
        let screen = self.terminal.parser.screen();
        let (rows, cols) = screen.size();
        let (delta, missed) = self.replay.read(after);
        let reset = delta.is_none();
        let gap = missed || (reset && self.terminal.history.truncated);
        let ansi = delta.unwrap_or_else(|| self.terminal.snapshot());
        let mut view = json!({
            "seq": self.seq(), "cols": cols, "rows": rows,
            "reset": reset, "gap": gap, "alt": screen.alternate_screen(),
            "bell": self.terminal.bell,
        });
        if let Some(title) = &self.terminal.title {
            view["title"] = Value::String(title.clone());
        }
        if let Some(cwd) = &self.terminal.cwd {
            view["cwd"] = Value::String(cwd.clone());
        }
        // Move large buffers into the response without serializing them again.
        view["screen"] = Value::String(screen.contents());
        view["ansi"] = Value::String(ansi);
        view
    }

    /// Plain-text lines: scrollback followed by the visible screen, trailing
    /// blank rows trimmed. Alternate-screen content replaces scrollback.
    fn text_lines(&self) -> Vec<String> {
        let screen = self.terminal.parser.screen();
        let mut lines: Vec<String> = Vec::new();
        if !screen.alternate_screen() {
            lines.extend(self.terminal.history.lines().map(str::to_owned));
        }
        lines.extend(screen.contents().lines().map(str::to_owned));
        while lines.last().is_some_and(|line| line.trim_end().is_empty()) {
            lines.pop();
        }
        lines
    }

    /// Last `count` lines of scrollback plus screen.
    pub fn tail(&self, count: usize) -> Value {
        let lines = self.text_lines();
        let total = lines.len();
        let start = total.saturating_sub(count);
        json!({
            "seq": self.seq(),
            "lines": &lines[start..],
            "total_lines": total,
            "truncated": self.terminal.history.truncated,
        })
    }

    /// Case-insensitive substring matches, newest last, capped at `max`.
    pub fn search(&self, query: &str, max: usize) -> Value {
        let needle = query.to_lowercase();
        let lines = self.text_lines();
        let mut total = 0usize;
        let mut matches: Vec<Value> = Vec::new();
        for (index, line) in lines.iter().enumerate().rev() {
            if line.to_lowercase().contains(&needle) {
                total += 1;
                if matches.len() < max {
                    matches.push(json!({"line": index + 1, "text": line}));
                }
            }
        }
        matches.reverse();
        json!({
            "seq": self.seq(),
            "query": query,
            "matches": matches,
            "total_matches": total,
            "truncated": total > max,
        })
    }
}

struct Terminal {
    parser: vt100::Parser,
    history: History,
    // DECSTBM isn't included in vt100's state_formatted().
    margins: [String; 2],
    title: Option<String>,
    cwd: Option<String>,
    bell: u64,
}

impl Terminal {
    fn snapshot(&self) -> String {
        let screen = self.parser.screen();
        let alt = screen.alternate_screen();
        let state = screen.state_formatted();
        let mut ansi = if alt {
            String::from("\x1b[?1049h")
        } else {
            self.history.render(screen.size().0, state.len())
        };
        ansi.push_str(&formatted(state));
        let margins = &self.margins[usize::from(alt)];
        if !margins.is_empty() {
            ansi.push_str(margins);
            ansi.push_str(&self.cursor());
        }
        if let Some(title) = &self.title {
            ansi.push_str("\x1b]2;");
            ansi.push_str(title);
            ansi.push('\x07');
        }
        ansi
    }

    fn cursor(&self) -> String {
        let screen = self.parser.screen();
        let mut bytes = screen.cursor_state_formatted();
        bytes.extend(screen.attributes_formatted());
        formatted(bytes)
    }

    fn apply(&mut self, token: &str, delta: &mut history::Delta) {
        let alt = self.parser.screen().alternate_screen();
        match token {
            "\x1b[?1049h" if !alt => {
                self.margins[1].clear();
                self.parser.process(token.as_bytes());
                // xterm may carry the normal cursor into the new buffer.
                delta.push("\x1b[?1049h\x1b[H", 0);
            }
            "\x1b[?1049l" if alt => {
                self.parser.process(token.as_bytes());
                // Late readers have only seen the alternate buffer.
                delta.reset();
            }
            "\x1b[?1049l" | "\x1b[?1049h" => {}
            "\x1bc" => {
                self.parser.process(token.as_bytes());
                self.margins = Default::default();
                self.history = History::default();
                delta.reset();
            }
            "\x1b[3J" => {
                if !alt {
                    self.history = History::default();
                    delta.reset();
                }
            }
            "\x1b8" => {
                // The caller might have attached after the corresponding ESC 7.
                self.parser.process(token.as_bytes());
                delta.push(&self.cursor(), 0);
            }
            _ if token.starts_with("\x1b[") && token.ends_with('r') => {
                token.clone_into(&mut self.margins[usize::from(alt)]);
                self.parser.process(token.as_bytes());
                // vt100 moves to the margin, xterm may move to row zero.
                delta.push(token, 0);
                delta.push(&self.cursor(), 0);
            }
            "\x07" => {
                self.bell = self.bell.wrapping_add(1);
                delta.push("\x07", 0);
            }
            _ if token.starts_with("\x1b]2;") && token.ends_with('\x07') => {
                let title = &token[4..token.len() - 1];
                self.title = Some(title.to_owned());
                delta.push(token, 0);
            }
            _ if token.starts_with("\x1b]7;") && token.ends_with('\x07') => {
                let raw = &token[4..token.len() - 1];
                if let Some(path) = parse_osc7_cwd(raw) {
                    self.cwd = Some(path);
                }
            }
            _ => {
                let lines = if alt {
                    self.parser.process(token.as_bytes());
                    0
                } else {
                    self.history.process(&mut self.parser, token)
                };
                delta.push(token, lines);
            }
        }
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        let alt = self.parser.screen().alternate_screen();
        if cols < self.parser.screen().size().1 {
            self.clear_split_glyphs(cols);
            if alt {
                // Switch without saving, clearing or restoring either cursor.
                self.parser.process(b"\x1b[?47l");
                self.clear_split_glyphs(cols);
                self.parser.process(b"\x1b[?47h");
            }
        }
        self.parser.screen_mut().set_size(rows, cols);
    }

    // vt100 0.16's set_size truncates cells without removing a stranded wide
    // lead cell. A subsequent overwrite would access the missing second cell.
    fn clear_split_glyphs(&mut self, cols: u16) {
        let (y, x) = self.parser.screen().cursor_position();
        let mut changed = false;
        for row in 0..self.parser.screen().size().0 {
            if self
                .parser
                .screen()
                .cell(row, cols - 1)
                .is_some_and(vt100::Cell::is_wide)
            {
                self.parser
                    .process(format!("\x1b[{};{cols}H\x1b[X", row + 1).as_bytes());
                changed = true;
            }
        }
        if changed {
            self.parser
                .process(format!("\x1b[{};{}H", y + 1, x + 1).as_bytes());
        }
    }
}

fn parse_osc7_cwd(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix("file://")?;
    let (_, path) = rest.split_once('/')?;
    let raw_path = format!("/{path}");
    let mut bytes = Vec::with_capacity(raw_path.len());
    let src = raw_path.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(src[i + 1]), hex_nibble(src[i + 2])) {
                bytes.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        bytes.push(src[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    if decoded.starts_with('/') && !decoded.contains('\0') && !decoded.split('/').any(|s| s == "..")
    {
        Some(decoded)
    } else {
        None
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn formatted(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("vt100 emits UTF-8 and ASCII escape codes")
}
