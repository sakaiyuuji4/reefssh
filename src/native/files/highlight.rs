//! Color configuration files without changing the editor's text or font.
use iced::advanced::text::{Highlighter, highlighter::Format};
use iced::{Font, Theme, color};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Language {
    Plain,
    Json,
    Jsonc,
    Yaml,
    Properties,
    Ini,
    Toml,
    Env,
}

pub(super) fn language(path: &str) -> Language {
    use Language::*;
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let Some((_, ext)) = name.rsplit_once('.') else {
        return Plain;
    };
    match ext.to_ascii_lowercase().as_str() {
        "json" => Json,
        "jsonc" => Jsonc,
        "yml" | "yaml" => Yaml,
        "properties" => Properties,
        "ini" => Ini,
        "toml" => Toml,
        "env" => Env,
        _ if name
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case(".env.")) =>
        {
            Env
        }
        _ => Plain,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Token {
    Key,
    String,
    Number,
    Literal,
    Comment,
}

pub(super) fn format(token: &Token, _: &Theme) -> Format<Font> {
    let color = match token {
        Token::Key => color!(0x1059af),
        Token::String => color!(0x08734f),
        Token::Number => color!(0xad490b),
        Token::Literal => color!(0x7840ac),
        Token::Comment => color!(0x64758a),
    };
    Format {
        color: Some(color),
        font: None,
    }
}

type Span = (Range<usize>, Token);

#[derive(Clone, Copy, Default)]
enum Continuation {
    #[default]
    None,
    JsonComment,
    YamlBlock(u32),
    Property,
}

pub(super) struct Syntax {
    language: Language,
    // Only keep the state at the end of each line. Reuse one buffer for spans.
    endings: Vec<Continuation>,
    spans: Vec<Span>,
}

impl Highlighter for Syntax {
    type Settings = Language;
    type Highlight = Token;
    type Iterator<'a> = std::vec::Drain<'a, Span>;

    fn new(language: &Language) -> Self {
        Self {
            language: *language,
            endings: Vec::new(),
            spans: Vec::new(),
        }
    }

    fn update(&mut self, language: &Language) {
        self.language = *language;
        self.endings.clear();
    }

    fn change_line(&mut self, line: usize) {
        self.endings.truncate(line);
    }

    fn current_line(&self) -> usize {
        if self.language == Language::Plain {
            usize::MAX
        } else {
            self.endings.len()
        }
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let previous = self.endings.last().copied().unwrap_or_default();
        let next = scan(self.language, line, previous, &mut self.spans);
        self.endings.push(next);
        self.spans.drain(..)
    }
}

fn scalar(value: &str) -> Token {
    if ["true", "false", "null", "yes", "no", "on", "off", "~"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
    {
        Token::Literal
    } else if value.parse::<f64>().is_ok() {
        Token::Number
    } else {
        Token::String
    }
}

// A backslash can escape any separator in a Java properties key.
fn properties(
    line: &str,
    mut at: usize,
    previous: Continuation,
    spans: &mut Vec<Span>,
) -> Continuation {
    if !matches!(previous, Continuation::Property) {
        if line[at..].starts_with(['#', '!']) {
            spans.push((at..line.len(), Token::Comment));
            return Continuation::None;
        }
        let start = at;
        let mut escaped = false;
        for byte in line[at..].bytes() {
            if !escaped && (byte.is_ascii_whitespace() || matches!(byte, b'=' | b':')) {
                break;
            }
            escaped = !escaped && byte == b'\\';
            at += 1;
        }
        if start < at {
            spans.push((start..at, Token::Key));
        }
        let rest = line[at..].trim_start();
        let value = rest.strip_prefix(['=', ':']).unwrap_or(rest).trim_start();
        at = line.len() - value.len();
    }
    if at < line.len() {
        spans.push((at..line.len(), scalar(line[at..].trim_end())));
    }
    if line.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
        Continuation::Property
    } else {
        Continuation::None
    }
}

// Offsets are UTF-8 byte indices. Scan through non-ASCII bytes and only
// return at an ASCII quote or the end, even for incomplete input.
fn quoted_end(bytes: &[u8], start: usize, language: Language) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if quote == b'\'' && language == Language::Yaml && bytes.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        if bytes[i] == b'\\' && quote == b'"' {
            i += 1;
        }
        i += 1;
    }
    bytes.len()
}

fn scan(
    language: Language,
    line: &str,
    previous: Continuation,
    spans: &mut Vec<Span>,
) -> Continuation {
    use Language::*;
    let bytes = line.as_bytes();
    let indent = line.len() - line.trim_start().len();
    let mut i = indent;
    let mut next = Continuation::None;
    if language == Plain {
        return next;
    }
    if language == Properties {
        return properties(line, i, previous, spans);
    }
    match previous {
        Continuation::JsonComment => {
            let end = line.find("*/").map(|n| n + 2);
            i = end.unwrap_or(line.len());
            if i > 0 {
                spans.push((0..i, Token::Comment));
            }
            if end.is_none() {
                return previous;
            }
        }
        Continuation::YamlBlock(base) if indent > base as usize || i == line.len() => {
            if i < line.len() {
                spans.push((i..line.len(), Token::String));
            }
            return previous;
        }
        _ => {}
    }
    if matches!(language, Ini | Toml)
        && line[i..].starts_with('[')
        && let Some(end) = line.rfind(']')
    {
        spans.push((i..end + 1, Token::Key));
        i = end + 1;
    }
    if language == Env && line[i..].starts_with("export ") {
        i += 7;
    }
    let json = matches!(language, Json | Jsonc);
    let mut assigned = false;
    while i < line.len() {
        let start = i;
        let b = bytes[i];
        if b.is_ascii_whitespace()
            || (language == Yaml
                && b == b'-'
                && bytes.get(i + 1).is_some_and(u8::is_ascii_whitespace))
        {
            i += 1;
            continue;
        }
        if (!json && b == b'#')
            || (language == Ini && b == b';')
            || (language == Jsonc && line[i..].starts_with("//"))
        {
            spans.push((i..line.len(), Token::Comment));
            break;
        }
        if language == Jsonc && line[i..].starts_with("/*") {
            let Some(end) = line[i + 2..].find("*/") else {
                spans.push((i..line.len(), Token::Comment));
                return Continuation::JsonComment;
            };
            i += end + 4;
            spans.push((start..i, Token::Comment));
            continue;
        }
        let quoted = b == b'"' || (!json && b == b'\'');
        if quoted {
            i = quoted_end(bytes, start, language);
        } else {
            while i < line.len() {
                let ch = bytes[i];
                let separated = i == 0 || bytes[i - 1].is_ascii_whitespace();
                let delimiter = match language {
                    Json | Jsonc => b"{}[],:\"/".contains(&ch) || ch.is_ascii_whitespace(),
                    Yaml => {
                        b"{}[],".contains(&ch)
                            || (ch == b'#' && separated)
                            || (ch == b':' && bytes.get(i + 1).is_none_or(u8::is_ascii_whitespace))
                    }
                    Toml => b"{}[],=#".contains(&ch),
                    Ini | Env => {
                        (!assigned && (ch == b'=' || (language == Ini && ch == b':')))
                            || (ch == b'#' && (language == Env || separated))
                            || (language == Ini && ch == b';' && separated)
                    }
                    _ => false,
                };
                if delimiter {
                    break;
                }
                i += 1;
            }
            if i == start {
                i += 1;
                continue;
            }
        }
        let value = line[start..i].trim_end();
        let rest = line[i..].trim_start();
        let key = match language {
            Json | Jsonc | Yaml => rest.starts_with(':'),
            Ini => !assigned && rest.starts_with(['=', ':']),
            _ => !assigned && rest.starts_with('='),
        };
        let token = if key {
            // Consume the separator now. Further '=' and ':' are data in INI and .env values.
            i = line.len() - rest.len() + 1;
            assigned = matches!(language, Ini | Env);
            Token::Key
        } else if quoted {
            Token::String
        } else {
            if language == Yaml && matches!(value, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
                next = Continuation::YamlBlock(indent as u32);
            }
            scalar(value)
        };
        if !value.is_empty() {
            spans.push((start..start + value.len(), token));
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use Token::*;

    fn tokens<'a>(syntax: &mut Syntax, line: &'a str) -> Vec<(&'a str, Token)> {
        syntax
            .highlight_line(line)
            .map(|(range, kind)| (&line[range], kind))
            .collect()
    }

    #[test]
    fn jsonc_escaped_quotes_and_incremental_comments() {
        let mut syntax = Syntax::new(&language("/tmp/测试.JSONC"));
        assert_eq!(
            tokens(&mut syntax, r#"{"网址": "a\"//😀", "n":[-1.2e3,null]} /*"#),
            [
                (r#""网址""#, Key),
                (r#""a\"//😀""#, String),
                (r#""n""#, Key),
                ("-1.2e3", Number),
                ("null", Literal),
                ("/*", Comment)
            ]
        );
        assert_eq!(tokens(&mut syntax, "false"), [("false", Comment)]);
        syntax.change_line(1);
        assert_eq!(syntax.current_line(), 1);
        assert_eq!(
            tokens(&mut syntax, "*/ true // 好"),
            [("*/", Comment), ("true", Literal), ("// 好", Comment)]
        );
        syntax.change_line(0);
        assert_eq!(tokens(&mut syntax, "false"), [("false", Literal)]);
        syntax.update(&language("log.txt"));
        assert!(tokens(&mut syntax, "key: 42").is_empty());
    }

    #[test]
    fn yaml_lists_urls_and_block_scalars() {
        let mut syntax = Syntax::new(&language("服务.yml"));
        assert_eq!(
            tokens(&mut syntax, "- 站点: https://域名/#锚点 # 注释"),
            [
                ("站点", Key),
                ("https://域名/#锚点", String),
                ("# 注释", Comment)
            ]
        );
        tokens(&mut syntax, "text: |-");
        assert_eq!(tokens(&mut syntax, "  # 文本"), [("# 文本", String)]);
        assert_eq!(
            tokens(&mut syntax, "flags: [true, 2]"),
            [("flags", Key), ("true", Literal), ("2", Number)]
        );
    }

    #[test]
    fn configuration_separators_and_quoted_comments() {
        let mut syntax = Syntax::new(&language("app.properties"));
        assert_eq!(
            tokens(&mut syntax, r"我的\ 键\:名 : a#b"),
            [(r"我的\ 键\:名", Key), ("a#b", String)]
        );
        assert_eq!(tokens(&mut syntax, "!备注"), [("!备注", Comment)]);
        syntax.update(&language(".env.local"));
        assert_eq!(
            tokens(&mut syntax, "export PORT=8080"),
            [("PORT", Key), ("8080", Number)]
        );
        syntax.update(&language("settings.ini"));
        assert_eq!(
            tokens(&mut syntax, "x: 'a;b' ; c"),
            [("x", Key), ("'a;b'", String), ("; c", Comment)]
        );
        syntax.update(&language("config.toml"));
        assert_eq!(
            tokens(&mut syntax, "a = [1, false]"),
            [("a", Key), ("1", Number), ("false", Literal)]
        );
    }
}
