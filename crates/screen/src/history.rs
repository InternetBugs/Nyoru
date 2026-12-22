use std::collections::VecDeque;

const LINES: usize = 10_000;
const DELTA_BYTES: usize = 1024 * 1024;
const HISTORY_BYTES: usize = 8 * 1024 * 1024 - DELTA_BYTES;
const FRAMES: usize = 4096;

/// The ordinary scrollback stores text, never raw PTY commands or cell grids.
#[derive(Default)]
pub(super) struct History {
    lines: VecDeque<Box<str>>,
    bytes: usize,
    pub truncated: bool,
}

impl History {
    pub fn process(&mut self, parser: &mut vt100::Parser, token: &str) -> usize {
        // vt100 keeps a scrolled viewport anchored when new rows arrive. Leave
        // a one-row marker and read its displacement. Until the first scroll
        // there is no marker, so the entire scrollback is new. A token can
        // scroll at most PAGE rows and the scratch buffer holds PAGE + 1.
        parser.screen_mut().set_scrollback(1);
        let marker = parser.screen().scrollback();
        parser.process(token.as_bytes());
        let screen = parser.screen_mut();
        if marker == 0 {
            screen.set_scrollback(usize::MAX);
        }
        let count = screen.scrollback() - marker;
        let (rows, cols) = screen.size();
        let mut remaining = count;
        while remaining > 0 {
            screen.set_scrollback(remaining);
            for row in screen.rows(0, cols).take(remaining) {
                self.push(row.into_boxed_str());
            }
            remaining = remaining.saturating_sub(rows.into());
        }
        screen.set_scrollback(0);
        count
    }

    fn push(&mut self, row: Box<str>) {
        self.bytes += row.len() + 2;
        self.lines.push_back(row);
        while self.lines.len() > LINES || self.bytes > HISTORY_BYTES {
            self.bytes -= self.lines.pop_front().unwrap().len() + 2;
            self.truncated = true;
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(|line| line.as_ref())
    }

    pub fn render(&self, rows: u16, state_bytes: usize) -> String {
        let mut ansi = String::with_capacity(self.bytes + 2 * usize::from(rows) + state_bytes);
        if !self.lines.is_empty() {
            for line in &self.lines {
                ansi.push_str(line);
                ansi.push_str("\r\n");
            }
            // Push the last visible history rows into scrollback before
            // state_formatted clears and repaints the visible grid.
            for _ in 1..rows {
                ansi.push_str("\r\n");
            }
        }
        ansi
    }
}

#[derive(Default)]
pub(super) struct Delta {
    data: String,
    lines: usize,
    reset: bool,
    overflow: bool,
}

impl Delta {
    pub fn push(&mut self, ansi: &str, lines: usize) {
        if self.reset || self.overflow {
            return;
        }
        self.lines += lines;
        if self.data.len() + ansi.len() > DELTA_BYTES || self.lines > LINES {
            self.overflow = true;
            self.data.clear();
        } else {
            self.data.push_str(ansi);
        }
    }

    pub fn reset(&mut self) {
        self.reset = true;
        self.data.clear();
    }
}

/// Contiguous revisions ending at seq. A resize requires a full redraw but
/// does not by itself mean the reader has missed terminal output.
#[derive(Default)]
pub(super) struct Replay {
    pub seq: u64,
    frames: VecDeque<(Box<str>, usize)>,
    bytes: usize,
    lines: usize,
    lost_through: u64,
}

impl Replay {
    pub fn reset(&mut self) {
        self.seq += 1;
        self.frames.clear();
        self.bytes = 0;
        self.lines = 0;
    }

    pub fn commit(&mut self, delta: Delta) {
        if delta.reset || delta.overflow {
            self.reset();
            if delta.overflow {
                self.lost_through = self.seq;
            }
        } else if !delta.data.is_empty() {
            self.seq += 1;
            self.bytes += delta.data.len();
            self.lines += delta.lines;
            self.frames
                .push_back((delta.data.into_boxed_str(), delta.lines));
            while self.bytes > DELTA_BYTES || self.lines > LINES || self.frames.len() > FRAMES {
                let (data, lines) = self.frames.pop_front().unwrap();
                self.bytes -= data.len();
                self.lines -= lines;
                self.lost_through = self.seq - self.frames.len() as u64;
            }
        }
    }

    pub fn read(&self, after: Option<u64>) -> (Option<String>, bool) {
        let Some(after) = after else {
            return (None, false);
        };
        let first = self.seq - self.frames.len() as u64;
        if after < first || after > self.seq {
            return (None, after < self.lost_through || after > self.seq);
        }
        let start = (after - first) as usize;
        let ansi = self
            .frames
            .range(start..)
            .map(|(data, _)| data.as_ref())
            .collect();
        (Some(ansi), false)
    }
}
