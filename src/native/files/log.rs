//! Presentation only. Match a level in the log header, never arbitrary words
//! in the message or escape sequences in the original file.
use iced::{Color, color};
use std::collections::VecDeque;

const ERROR: Color = color!(0xc12b36);
const WARN: Color = color!(0x946000);
const INFO: Color = color!(0x1d5da7);
const SUCCESS: Color = color!(0x08734f);
const DEBUG: Color = color!(0x735399);
const TRACE: Color = color!(0x627286);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    #[default]
    All,
    Error,
    Warn,
    Info,
    Success,
    Debug,
    Trace,
}

pub(super) const LEVELS: [Level; 7] = [
    Level::All,
    Level::Error,
    Level::Warn,
    Level::Info,
    Level::Success,
    Level::Debug,
    Level::Trace,
];

impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::All => super::tr("全部级别", "All levels"),
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Success => "SUCCESS",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        })
    }
}

fn level(label: &str) -> Option<Level> {
    let labels: &[(&[&str], Level)] = &[
        (
            &[
                "error", "err", "erro", "fatal", "crit", "critical", "panic", "severe", "错误",
                "致命",
            ],
            Level::Error,
        ),
        (&["warn", "warning", "警告", "告警"], Level::Warn),
        (&["info", "notice", "信息"], Level::Info),
        (&["success", "成功"], Level::Success),
        (&["debug", "调试"], Level::Debug),
        (&["trace", "跟踪"], Level::Trace),
    ];
    labels.iter().find_map(|(names, severity)| {
        names
            .iter()
            .any(|name| label.eq_ignore_ascii_case(name))
            .then_some(*severity)
    })
}

pub(super) fn line_color(line: &str) -> Option<Color> {
    match line_level(line)? {
        Level::All => None,
        Level::Error => Some(ERROR),
        Level::Warn => Some(WARN),
        Level::Info => Some(INFO),
        Level::Success => Some(SUCCESS),
        Level::Debug => Some(DEBUG),
        Level::Trace => Some(TRACE),
    }
}

fn line_level(line: &str) -> Option<Level> {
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
            if let Some(severity) = level(tag.rsplit('/').next()?.trim()) {
                return Some(severity);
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
        if let Some(severity) = level(label) {
            return Some(severity);
        }
        if !word.ends_with(':') {
            break;
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Filter {
    pub query: String,
    pub level: Level,
    // Absolute row numbers stay valid as the bounded log deque rotates.
    pub hits: VecDeque<u64>,
}

impl Filter {
    pub fn active(&self) -> bool {
        self.level != Level::All || !self.query.is_empty()
    }

    // Retest only new lines and the previous unfinished line. A changed
    // filter passes the first retained row to rebuild the index.
    pub fn update(&mut self, rows: &VecDeque<String>, first: u64, changed: u64) -> usize {
        let before = self.hits.len();
        while self.hits.front().is_some_and(|&id| id < first) {
            self.hits.pop_front();
        }
        let expired = before - self.hits.len();
        while self.hits.back().is_some_and(|&id| id >= changed) {
            self.hits.pop_back();
        }
        let query = self.query.to_lowercase();
        let mut scratch = String::new();
        for (i, raw) in rows
            .iter()
            .enumerate()
            .skip(changed.saturating_sub(first) as usize)
        {
            let line = super::dialogs::displayed_line(raw);
            if self.level != Level::All && line_level(&line) != Some(self.level) {
                continue;
            }
            if !query.is_empty() {
                scratch.clear();
                if line.is_ascii() {
                    scratch.push_str(&line);
                    scratch.make_ascii_lowercase();
                } else {
                    scratch.extend(line.chars().flat_map(char::to_lowercase));
                }
                if !scratch.contains(&query) {
                    continue;
                }
            }
            self.hits.push_back(first + i as u64);
        }
        expired
    }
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
