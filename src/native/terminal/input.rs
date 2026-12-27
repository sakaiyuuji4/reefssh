use super::{Point, Replies, Term, TermMode, ansi};
use iced::keyboard::{Key, Modifiers, key::Named};

/// Bound OSC payloads before the parser's growable buffer. Only shell activity
/// markers and color sequences are useful to this client.
#[derive(Default)]
pub(super) struct OscFilter {
    escape: bool,
    reading: bool,
    payload: Vec<u8>,
    pub(super) executing: bool,
    pub(super) prompt: bool,
    pub(super) line_feed: bool,
}

impl OscFilter {
    const LIMIT: usize = 128;

    pub(super) fn advance(
        &mut self,
        mut bytes: &[u8],
        parser: &mut ansi::Processor,
        term: &mut Term<Replies>,
    ) {
        while let Some((&byte, tail)) = bytes.split_first() {
            if self.reading {
                if self.escape || matches!(byte, 0x07 | 0x18 | 0x1a) {
                    let st = self.escape && byte == b'\\';
                    let bell = !self.escape && byte == 0x07;
                    if (st || bell) && self.payload.len() <= Self::LIMIT {
                        self.finish(st, parser, term);
                    }
                    self.reading = false;
                    self.payload.clear();
                    if st || !self.escape {
                        self.escape = false;
                        bytes = tail;
                    }
                } else {
                    self.escape = byte == 0x1b;
                    if !self.escape && self.payload.len() <= Self::LIMIT {
                        self.payload.push(byte);
                    }
                    bytes = tail;
                }
            } else if self.escape {
                self.escape = false;
                if byte == b']' {
                    self.reading = true;
                    bytes = tail;
                } else {
                    parser.advance(term, b"\x1b");
                }
            } else {
                let at = bytes.iter().position(|b| *b == 0x1b).unwrap_or(bytes.len());
                let (plain, rest) = bytes.split_at(at);
                if !self.line_feed {
                    self.line_feed = plain.contains(&b'\n');
                }
                parser.advance(term, plain);
                if rest.is_empty() {
                    break;
                }
                self.escape = true;
                bytes = &rest[1..];
            }
        }
    }

    fn finish(&mut self, st: bool, parser: &mut ansi::Processor, term: &mut Term<Replies>) {
        let mut fields = self.payload.split(|b| *b == b';');
        match fields.next() {
            Some(b"133") => match fields.next() {
                Some(b"C") => self.executing = true,
                Some(b"A" | b"B" | b"D") => {
                    self.executing = false;
                    self.prompt = true;
                }
                _ => {}
            },
            Some(b"4" | b"10" | b"11" | b"12" | b"104" | b"110" | b"111" | b"112") => {
                parser.advance(term, b"\x1b]");
                parser.advance(term, &self.payload);
                parser.advance(term, if st { b"\x1b\\" } else { b"\x07" });
            }
            _ => {}
        }
    }
}

pub(super) fn encode(key: Key<&str>, text: Option<&str>, mods: Modifiers, app: bool) -> String {
    if mods.logo() {
        return String::new();
    }
    let modifier =
        1 + u8::from(mods.shift()) + u8::from(mods.alt()) * 2 + u8::from(mods.control()) * 4;
    let prefix = if mods.alt() { "\x1b" } else { "" };
    let function = |suffix: char, ss3: bool| {
        if modifier != 1 {
            format!("\x1b[1;{modifier}{suffix}")
        } else if ss3 {
            format!("\x1bO{suffix}")
        } else {
            format!("\x1b[{suffix}")
        }
    };
    let tilde = |number: u8| {
        if modifier == 1 {
            format!("\x1b[{number}~")
        } else {
            format!("\x1b[{number};{modifier}~")
        }
    };
    use Named::*;
    match key {
        Key::Named(Enter) => format!("{prefix}\r"),
        Key::Named(Backspace) if mods.control() => format!("{prefix}\x08"),
        Key::Named(Backspace) => format!("{prefix}\x7f"),
        Key::Named(Escape) => format!("{prefix}\x1b"),
        Key::Named(Tab) if mods.shift() => "\x1b[Z".into(),
        Key::Named(Tab) => format!("{prefix}\t"),
        Key::Named(Space) if mods.control() => format!("{prefix}\0"),
        Key::Named(Space) => format!("{prefix} "),
        Key::Named(ArrowUp) => function('A', app),
        Key::Named(ArrowDown) => function('B', app),
        Key::Named(ArrowRight) => function('C', app),
        Key::Named(ArrowLeft) => function('D', app),
        Key::Named(Home) => function('H', app),
        Key::Named(End) => function('F', app),
        Key::Named(F1) => function('P', true),
        Key::Named(F2) => function('Q', true),
        Key::Named(F3) => function('R', true),
        Key::Named(F4) => function('S', true),
        Key::Named(F5) => tilde(15),
        Key::Named(F6) => tilde(17),
        Key::Named(F7) => tilde(18),
        Key::Named(F8) => tilde(19),
        Key::Named(F9) => tilde(20),
        Key::Named(F10) => tilde(21),
        Key::Named(F11) => tilde(23),
        Key::Named(F12) => tilde(24),
        Key::Named(Insert) => tilde(2),
        Key::Named(Delete) => tilde(3),
        Key::Named(PageUp) => tilde(5),
        Key::Named(PageDown) => tilde(6),
        Key::Character(key) => {
            let printable = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
            if mods.control()
                && mods.alt()
                && let Some(s) = printable
            {
                return s.to_owned(); // AltGr
            }
            if mods.control() {
                let c = match key.as_bytes() {
                    [b'@' | b' ' | b'2'] => '\0',
                    [ch @ (b'a'..=b'z' | b'A'..=b'Z')] => (ch & 31) as char,
                    [b'[' | b'3'] => '\x1b',
                    [b'\\' | b'4'] => '\x1c',
                    [b']' | b'5'] => '\x1d',
                    [b'^' | b'6'] => '\x1e',
                    [b'_' | b'-' | b'7'] => '\x1f',
                    [b'?' | b'8'] => '\x7f',
                    _ => return String::new(),
                };
                format!("{prefix}{c}")
            } else {
                let s = printable.unwrap_or(key);
                if cfg!(target_os = "macos") && !s.is_ascii() {
                    s.to_owned()
                } else {
                    format!("{prefix}{s}")
                }
            }
        }
        _ => String::new(),
    }
}

pub(super) fn mouse(
    mode: TermMode,
    mut code: u8,
    point: Point,
    down: bool,
    mods: Modifiers,
) -> String {
    let x = point.column.0 + 1;
    let y = point.line.0.max(0) as usize + 1;
    let ext = u8::from(mods.alt()) * 8 + u8::from(mods.control()) * 16;
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if down { 'M' } else { 'm' };
        format!("\x1b[<{};{x};{y}{end}", code + ext)
    } else {
        // The IPC input contract is UTF-8. X10 can encode only ASCII positions
        // unless the remote program explicitly negotiated UTF-8 mouse reports.
        let max = if mode.contains(TermMode::UTF8_MOUSE) {
            2015
        } else {
            95
        };
        if x > max || y > max {
            return String::new();
        }
        if !down {
            code = 3;
        }
        let coord = |n: usize| char::from_u32(32 + n as u32).unwrap_or(' ');
        format!(
            "\x1b[M{}{}{}",
            coord((code + ext).into()),
            coord(x),
            coord(y)
        )
    }
}
