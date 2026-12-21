//! Emit complete, display-only tokens. Never feed an OSC to vt100: its vte
//! parser would otherwise retain an arbitrarily large unterminated payload.

// A text byte can scroll at most one row. CSI S is capped separately.
pub(super) const PAGE: usize = crate::MAX_ROWS as usize;
const MAX_PARAMS: usize = 128;
const MAX_OSC: usize = 1024;

#[derive(Default)]
pub(super) struct Decoder {
    state: State,
    utf8: [u8; 4],
    pending: usize,
    params: String,
    osc: String,
    text: String,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Text,
    Escape,
    Intermediate,
    Csi,
    IgnoreCsi,
    Osc {
        esc: bool,
    },
    Discard {
        osc: bool,
        esc: bool,
    },
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(&str)) {
        for &byte in bytes {
            let Some(ch) = self.decode(byte) else {
                continue;
            };
            if matches!(self.state, State::Text)
                && (!ch.is_control() || matches!(ch, '\x08'..='\r'))
            {
                // vt100 ignores replacement characters, so don't forward them either.
                if ch != '\u{fffd}' {
                    if self.text.len() + ch.len_utf8() > PAGE {
                        emit(&self.text);
                        self.text.clear();
                    }
                    self.text.push(ch);
                }
                continue;
            }
            if !self.text.is_empty() {
                emit(&self.text);
                self.text.clear();
            }
            self.control(ch, &mut emit);
        }
        if !self.text.is_empty() {
            emit(&self.text);
            self.text.clear();
        }
    }

    // Recognize C1 controls both as standalone bytes and as UTF-8. A continuation
    // byte inside a valid multibyte character must never start an OSC or CSI.
    fn decode(&mut self, byte: u8) -> Option<char> {
        if self.pending > 0 && (0x80..=0xbf).contains(&byte) {
            self.utf8[self.pending] = byte;
            self.pending += 1;
            match str::from_utf8(&self.utf8[..self.pending]) {
                Ok(s) => {
                    self.pending = 0;
                    return s.chars().next();
                }
                Err(e) if e.error_len().is_none() => return None,
                Err(_) => self.pending = 0,
            }
        }
        self.pending = 0;
        match byte {
            0..=0x9f => Some(char::from(byte)),
            0xc2..=0xf4 => {
                self.utf8[0] = byte;
                self.pending = 1;
                None
            }
            _ => None,
        }
    }

    fn control(&mut self, ch: char, emit: &mut impl FnMut(&str)) {
        use State::*;
        if matches!(ch, '\x18' | '\x1a' | '\u{9c}') {
            self.state = Text;
            return;
        }
        if let Osc { esc } = self.state {
            if ch == '\x07' || (esc && ch == '\\') {
                if esc && self.osc.ends_with('\x1b') {
                    self.osc.pop();
                }
                let raw = std::mem::take(&mut self.osc);
                self.state = Text;
                if let Some((code, body)) = raw.split_once(';') {
                    match code {
                        "0" | "2" => {
                            let clean: String = body
                                .chars()
                                .filter(|c| !c.is_control())
                                .take(256)
                                .collect();
                            if !clean.is_empty() {
                                emit(&format!("\x1b]2;{clean}\x07"));
                            }
                        }
                        "7" => {
                            let clean: String = body
                                .chars()
                                .filter(|c| !c.is_control())
                                .take(512)
                                .collect();
                            if !clean.is_empty() {
                                emit(&format!("\x1b]7;{clean}\x07"));
                            }
                        }
                        _ => {}
                    }
                }
            } else if ch == '\x1b' && !esc {
                self.state = Osc { esc: true };
            } else if self.osc.len() + ch.len_utf8() <= MAX_OSC {
                self.osc.push(ch);
                self.state = Osc { esc: false };
            } else {
                self.osc.clear();
                self.state = Discard {
                    osc: true,
                    esc: ch == '\x1b',
                };
            }
            return;
        }
        if let Discard { osc, esc } = self.state {
            self.state = if (osc && ch == '\x07') || (esc && ch == '\\') {
                Text
            } else {
                Discard {
                    osc,
                    esc: ch == '\x1b',
                }
            };
            return;
        }
        self.state = match (self.state, ch) {
            (Text, '\x07') => {
                emit("\x07");
                Text
            }
            (_, '\x1b') => Escape,
            (Escape, ']') | (_, '\u{9d}') => {
                self.osc.clear();
                Osc { esc: false }
            }
            (Escape, 'P' | 'X' | '^' | '_') | (_, '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}') => {
                Discard {
                    osc: false,
                    esc: false,
                }
            }
            (Escape, '[') | (_, '\u{9b}') => {
                self.params.clear();
                Csi
            }
            (Escape | Intermediate, ' '..='/') => Intermediate,
            (Escape, '7' | '8' | '=' | '>' | 'M' | 'c') => {
                emit(&format!("\x1b{ch}"));
                Text
            }
            (Escape, 'D') => {
                emit("\n");
                Text
            }
            (Escape, 'E') => {
                emit("\r\n");
                Text
            }
            (Csi | IgnoreCsi, '@'..='~') => {
                if matches!(self.state, Csi) {
                    csi(&self.params, ch, emit);
                }
                Text
            }
            (Csi, '0'..='9' | ':' | ';' | '?') if self.params.len() < MAX_PARAMS => {
                self.params.push(ch);
                Csi
            }
            (Csi | IgnoreCsi, _) => IgnoreCsi,
            _ => Text,
        };
    }
}

fn csi(params: &str, action: char, emit: &mut impl FnMut(&str)) {
    if let Some(modes) = params.strip_prefix('?') {
        if matches!(action, 'h' | 'l') {
            for mode in modes.split(';') {
                let mode = match mode {
                    "47" | "1047" | "1049" => "1049",
                    "1" | "9" | "25" | "1000" | "1002" | "1003" | "1005" | "1006" | "2004" => mode,
                    _ => continue,
                };
                emit(&format!("\x1b[?{mode}{action}"));
            }
        }
        return;
    }
    if params.contains('?') || (action != 'm' && params.contains(':')) {
        return;
    }
    match action {
        // Bound row/column creation even for extremely large numeric parameters.
        '@' | 'L' | 'S' | 'T' => {
            let max = if action == '@' {
                usize::from(crate::MAX_COLS)
            } else {
                PAGE
            };
            let count = params.split(';').next().unwrap_or_default();
            let count = if count.is_empty() {
                1
            } else {
                count.parse().unwrap_or(max)
            };
            emit(&format!("\x1b[{}{action}", count.clamp(1, max)));
        }
        's' if params.is_empty() => emit("\x1b7"),
        'u' if params.is_empty() => emit("\x1b8"),
        'f' => emit(&format!("\x1b[{params}H")),
        'A'..='H' | 'J' | 'K' | 'M' | 'P' | 'X' | 'd' | 'm' | 'r' => {
            emit(&format!("\x1b[{params}{action}"));
        }
        _ => {}
    }
}
