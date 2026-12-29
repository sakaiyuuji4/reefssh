//! Presentation only. Match a level in the log header, never arbitrary words
//! in the message or escape sequences in the original file.
use iced::{Color, color};

const ERROR: Color = color!(0xc12b36);
const WARN: Color = color!(0x946000);
const INFO: Color = color!(0x1d5da7);
const SUCCESS: Color = color!(0x08734f);
const DEBUG: Color = color!(0x735399);
const TRACE: Color = color!(0x627286);

fn level(label: &str) -> Option<Color> {
    let labels: &[(&[&str], Color)] = &[
        (
            &[
                "error", "err", "erro", "fatal", "crit", "critical", "panic", "severe", "错误",
                "致命",
            ],
            ERROR,
        ),
        (&["warn", "warning", "警告", "告警"], WARN),
        (&["info", "notice", "信息"], INFO),
        (&["success", "成功"], SUCCESS),
        (&["debug", "调试"], DEBUG),
        (&["trace", "跟踪"], TRACE),
    ];
    labels.iter().find_map(|(names, color)| {
        names
            .iter()
            .any(|name| label.eq_ignore_ascii_case(name))
            .then_some(*color)
    })
}

pub(super) fn line_color(line: &str) -> Option<Color> {
    let line = line.trim_start_matches([' ', '\t', '\u{feff}']);
    if line.starts_with('{') {
        // Only inspect top-level severity fields. Skip large JSON payloads
        // instead of decoding them on each redraw.
        #[derive(serde::Deserialize)]
        struct Record<'a> {
            #[serde(
                alias = "severity",
                alias = "levelname",
                alias = "log.level",
                alias = "lvl"
            )]
            level: &'a str,
        }
        if line.len() > 8192 {
            return None;
        }
        return level(serde_json::from_str::<Record>(line).ok()?.level);
    }

    // Limit work on very long lines. Allow timestamps and adjacent bracketed
    // fields such as [app][12:30:00][WARN] or [main/INFO].
    let mut header = &line[..line.floor_char_boundary(512)];
    while !header.is_empty() {
        header = header.trim_start_matches([' ', '\t', '|']);
        if let Some(bracket) = header.strip_prefix('[') {
            let (tag, rest) = bracket.split_once(']')?;
            if let Some(color) = level(tag.rsplit('/').next()?.trim()) {
                return Some(color);
            }
            header = rest;
            continue;
        }
        let end = header.find([' ', '\t', '|', '[']).unwrap_or(header.len());
        let (word, rest) = header.split_at(end);
        header = rest;
        if let Some((key, value)) = word.split_once('=') {
            if ["level", "severity", "lvl"]
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
            {
                return level(value.trim_matches(['"', '\'']));
            }
            continue;
        }
        if word.starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '-') {
            continue;
        }
        let label = word.split([':', '：']).next()?;
        if let Some(color) = level(label) {
            return Some(color);
        }
        if !word.ends_with(':') {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_level_headers_without_searching_the_message() {
        for (line, expected) in [
            ("[2026-12-29 10:11:12] [worker][ErRoR] 读取失败", ERROR),
            ("2026/12/29 10:11:12 [warn] request delayed", WARN),
            ("10:12:00 | WARNING | disk nearly full", WARN),
            ("time=10:12:00 level=\"error\" msg=timeout", ERROR),
            (r#"{"msg":"error cleared","level":"info"}"#, INFO),
            ("[main/INFO] error count: 0", INFO),
            ("\u{feff}致命：端口被占用", ERROR),
            ("[SUCCESS] saved", SUCCESS),
            ("debug: retry", DEBUG),
            ("TRACE connect", TRACE),
        ] {
            assert_eq!(line_color(line), Some(expected), "{line}");
        }
        for line in [
            "no error found",
            "error_count=0",
            "warning.log",
            "errorless",
            r#"{"message":"[ERROR] sample"}"#,
            "",
            "[unfinished",
        ] {
            assert_eq!(line_color(line), None, "{line}");
        }
    }
}
