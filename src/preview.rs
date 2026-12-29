//! UTF-8 line pages within a caller-supplied byte snapshot. No file-sized reads.
use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
use std::ops::Range;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, SeekFrom};

const FIRST_READ: usize = 8 * 1024;
const PAGE_BYTES: usize = 256 * 1024;
const PAGE_LINES: usize = 4096;

#[derive(Debug)]
pub(crate) struct BinaryFile;

impl std::fmt::Display for BinaryFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr(
            "二进制文件无法预览",
            "Binary files cannot be previewed.",
        ))
    }
}

impl std::error::Error for BinaryFile {}

// Look at bytes before decoding. NUL and non-text C0 bytes are strong
// evidence even if other bytes are invalid UTF-8. Logs may include ANSI
// colors, OSC terminators, progress updates and backspaces.
pub(crate) fn check_bytes(bytes: &[u8]) -> Result<()> {
    ensure!(
        !bytes
            .iter()
            .any(|&b| matches!(b, 0..=6 | 14..=26 | 28..=29 | 31 | 127)),
        BinaryFile
    );
    Ok(())
}

pub(crate) fn has_controls(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t' | '\u{c}'))
}

fn unsupported_encoding() -> &'static str {
    tr(
        "不支持该文件的编码，请使用 UTF-8 文本",
        "Unsupported file encoding. Use UTF-8 text.",
    )
}

fn wide_text(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\xfe")
        || bytes.starts_with(b"\xfe\xff")
        || bytes.starts_with(b"\0\0\xfe\xff")
}

fn decode(bytes: &[u8], live: bool) -> Result<&str> {
    let text = std::str::from_utf8(bytes).context(unsupported_encoding())?;
    for (index, c) in text.char_indices().filter(|(_, c)| c.is_control()) {
        match c {
            '\u{7}'..='\r' | '\u{9b}'..='\u{9d}' | '\u{1e}' => {}
            '\u{1b}' => {
                // A live write may have stopped just after ESC.
                const PREFIXES: &[u8] = br"[]\PX^_()78=>cDEM";
                match bytes.get(index + 1) {
                    Some(next) => ensure!(PREFIXES.contains(next), BinaryFile),
                    None => ensure!(live, BinaryFile),
                }
            }
            _ => return Err(BinaryFile.into()),
        }
    }
    Ok(text)
}

#[derive(Debug)]
pub(crate) struct Page {
    pub text: String,
    pub next: u64,
    pub more: bool,
}

pub(crate) async fn page<R: AsyncRead + AsyncSeek + Unpin>(
    reader: &mut R,
    offset: u64,
    end: u64,
    reverse: bool,
    count: usize,
) -> Result<Page> {
    Ok(read(reader, offset, end, reverse, count, false).await?.0)
}

/// The second result is the exclusive end of the bytes actually returned.
/// When switching from tail to follow, resume there, not at the snapshot end:
/// a writer may still be appending the rest of a UTF-8 character.
pub(crate) async fn live_page<R: AsyncRead + AsyncSeek + Unpin>(
    reader: &mut R,
    offset: u64,
    end: u64,
    reverse: bool,
    count: usize,
) -> Result<(Page, u64)> {
    read(reader, offset, end, reverse, count, true).await
}

/// An append can end anywhere, including inside a UTF-8 character or line.
pub(crate) fn live_text(bytes: &[u8]) -> Result<&str> {
    check_bytes(bytes)?;
    decode(complete_prefix(bytes), true)
}

fn complete_prefix(bytes: &[u8]) -> &[u8] {
    // An unfinished UTF-8 scalar has one to three bytes. Only defer a prefix
    // that can still become valid. Malformed input must fail normal decoding.
    for i in bytes.len().saturating_sub(3)..bytes.len() {
        if let Err(error) = std::str::from_utf8(&bytes[i..])
            && error.valid_up_to() == 0
            && error.error_len().is_none()
        {
            return &bytes[..i];
        }
    }
    bytes
}

fn select(
    bytes: &[u8],
    reverse: bool,
    mut count: usize,
    reached_edge: bool,
) -> Result<Option<Range<usize>>> {
    let len = bytes.len();
    let mut boundary = None;
    for size in 1..=len.min(PAGE_BYTES) {
        // A trailing LF belongs to its line. Looking one byte *before* a
        // reverse page excludes a phantom empty line without losing real ones.
        let cut = if reverse {
            size < len && bytes[len - size - 1] == b'\n'
        } else {
            bytes[size - 1] == b'\n'
        };
        if cut {
            boundary = Some(if reverse { len - size..len } else { 0..size });
            count -= 1;
            if count == 0 {
                return Ok(boundary);
            }
        }
    }
    if len > PAGE_BYTES {
        return boundary
            .context(tr(
                "单行超过 256 KiB，无法按行预览，请下载后查看",
                "A line exceeds 256 KiB. Download the file to view it.",
            ))
            .map(Some);
    }
    Ok(reached_edge.then_some(0..len))
}

async fn read<R: AsyncRead + AsyncSeek + Unpin>(
    reader: &mut R,
    offset: u64,
    end: u64,
    reverse: bool,
    count: usize,
    live: bool,
) -> Result<(Page, u64)> {
    ensure!(
        offset <= end,
        tr(
            "预览位置超出文件范围，请刷新",
            "Preview position outside the file. Refresh the preview."
        )
    );
    ensure!(
        (1..=PAGE_LINES).contains(&count),
        tr(
            "预览行数应在 1 到 4096 之间",
            "Request between 1 and 4,096 lines."
        )
    );
    let remaining = if reverse { offset } else { end - offset };
    if remaining == 0 {
        return Ok((
            Page {
                text: String::new(),
                next: offset,
                more: false,
            },
            offset,
        ));
    }

    // One byte for a reverse delimiter, three for a possible live UTF-8 suffix.
    let capacity = remaining.min((PAGE_BYTES + 4) as u64) as usize;
    let mut buffer = vec![0u8; capacity];
    let mut loaded = 0usize;
    loop {
        // Grow geometrically. Re-scan the in-memory window, never re-read
        // overlapping bytes from the server, and stop as soon as N lines fit.
        let size = (loaded * 2).max(FIRST_READ).min(capacity);
        let (start, new, window) = if reverse {
            (
                offset - size as u64,
                capacity - size..capacity - loaded,
                capacity - size..capacity,
            )
        } else {
            (offset, loaded..size, 0..size)
        };
        if reverse || loaded == 0 {
            let actual = reader.seek(SeekFrom::Start(start)).await.context(tr(
                "无法定位预览位置",
                "Could not seek to the preview position.",
            ))?;
            ensure!(
                actual == start,
                tr(
                    "服务器返回的预览位置不正确",
                    "The server returned the wrong preview position."
                )
            );
        }
        reader
            .read_exact(&mut buffer[new.clone()])
            .await
            .context(tr(
                "读取预览失败，文件可能已变短，请刷新",
                "Could not read the preview. The file may have shrunk. Refresh and try again.",
            ))?;
        // Check each new chunk once, before scanning for line breaks. A
        // large binary blob often contains no LF anywhere near its start.
        if start == 0 {
            ensure!(!wide_text(&buffer[window.clone()]), unsupported_encoding());
        }
        if let Err(binary) = check_bytes(&buffer[new]) {
            // Only a suspect tail needs a separate header read for a UTF-16/32 BOM.
            if reverse && start > 0 && loaded == 0 {
                let mut prefix = [0; 4];
                reader.seek(SeekFrom::Start(0)).await?;
                reader.read_exact(&mut prefix).await?;
                ensure!(!wide_text(&prefix), unsupported_encoding());
            }
            return Err(binary);
        }
        loaded = size;
        let edge = size as u64 == remaining;
        let mut bytes = &buffer[window];
        if live && start + size as u64 == end {
            bytes = complete_prefix(bytes);
        }
        let Some(range) = select(bytes, reverse, count, edge)? else {
            continue;
        };
        let consumed_end = start + range.end as u64;
        let next = if reverse {
            start + range.start as u64
        } else {
            consumed_end
        };
        let more = if reverse {
            next != 0
        } else {
            !edge || range.end < bytes.len()
        };
        let text = decode(&bytes[range], live)?;
        return Ok((
            Page {
                text: text.to_owned(),
                next,
                more,
            },
            consumed_end,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn pages_round_trip_utf8_blank_lines_and_terminators_in_both_directions() {
        for input in [
            "",
            "\n",
            "\n\n\n",
            "abc",
            "1\n2\n3\n4",
            "\u{feff}甲\r\n\r\n🐚\n\n末行",
            "甲\n\n乙\n",
        ] {
            let end = input.len() as u64;
            let lines = input.split_inclusive('\n').collect::<Vec<_>>();
            for reverse in [false, true] {
                for count in 1..=4 {
                    let mut reader = Cursor::new(input.as_bytes());
                    let mut pos = if reverse { end } else { 0 };
                    let mut left = lines.as_slice();
                    loop {
                        let p = page(&mut reader, pos, end, reverse, count).await.unwrap();
                        let n = count.min(left.len());
                        let expected = if reverse {
                            let (rest, tail) = left.split_at(left.len() - n);
                            left = rest;
                            tail
                        } else {
                            let (head, rest) = left.split_at(n);
                            left = rest;
                            head
                        };
                        assert_eq!(p.text, expected.concat());
                        assert_eq!(p.next.abs_diff(pos), p.text.len() as u64);
                        assert_eq!(p.more, !left.is_empty());
                        if !p.more {
                            assert_eq!(p.next, if reverse { 0 } else { end });
                            break;
                        }
                        pos = p.next;
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn ten_lines_need_only_the_first_window_and_never_cross_the_snapshot() {
        let mut log = "row\n".repeat(PAGE_BYTES);
        let end = log.len() as u64;
        log.push_str("new data\n");
        let mut reader = Cursor::new(log.as_bytes());
        let head = page(&mut reader, 0, end, false, 10).await.unwrap();
        assert_eq!(reader.position(), FIRST_READ as u64);
        assert_eq!(head.text, "row\n".repeat(10));
        assert_eq!(head.next, 40);
        let tail = page(&mut reader, end, end, true, 10).await.unwrap();
        assert_eq!(reader.position(), end);
        assert_eq!(tail.text, head.text);
        assert_eq!(tail.next, end - 40);
        let previous = page(&mut reader, tail.next, end, true, 10).await.unwrap();
        assert_eq!(previous.next, end - 80);
        assert!(head.more && tail.more && previous.more);
    }

    #[tokio::test]
    async fn long_lines_grow_the_window_but_never_split_a_page_or_spin() {
        let line = format!("{}中\r\n", "a".repeat(PAGE_BYTES - 5));
        let data = format!("one\n{line}two\n");
        let mut reader = Cursor::new(data.as_bytes());
        let end = data.len() as u64;
        for reverse in [true, false] {
            let start = if reverse { end } else { 0 };
            let first = page(&mut reader, start, end, reverse, 10).await.unwrap();
            assert_eq!(first.text, if reverse { "two\n" } else { "one\n" });
            let second = page(&mut reader, first.next, end, reverse, 10)
                .await
                .unwrap();
            assert_eq!(second.text, line);
            let last = page(&mut reader, second.next, end, reverse, 10)
                .await
                .unwrap();
            assert_eq!(last.text, if reverse { "one\n" } else { "two\n" });
            assert!(first.more && second.more && !last.more);
            let mut huge = Cursor::new(vec![b'x'; PAGE_BYTES * 2]);
            let n = huge.get_ref().len() as u64;
            let err = page(&mut huge, if reverse { n } else { 0 }, n, reverse, 10)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("256 KiB"));
        }
    }

    #[tokio::test]
    async fn tail_then_follow_retries_only_an_unfinished_scalar() {
        let text = "previous\r\nlast\r\n🐚中文\n";
        let prefix = "previous\r\nlast\r\n".len() as u64;
        let mut reader = Cursor::new(text.as_bytes());
        for missing in 1..=3 {
            let end = prefix + missing;
            let (tail, consumed) = live_page(&mut reader, end, end, true, 1).await.unwrap();
            assert_eq!(tail.text, "last\r\n");
            assert_eq!(consumed, prefix);
            assert_eq!(tail.next, "previous\r\n".len() as u64);
            let (wait, next) = live_page(&mut reader, consumed, end, false, 10)
                .await
                .unwrap();
            assert!(wait.text.is_empty() && !wait.more);
            assert_eq!(next, consumed);
            let (append, done) = live_page(&mut reader, next, text.len() as u64, false, 10)
                .await
                .unwrap();
            assert_eq!(append.text, "🐚中文\n");
            assert_eq!(done, text.len() as u64);
            assert!(page(&mut reader, 0, end, false, 10).await.is_err());
        }
    }

    #[tokio::test]
    async fn ansi_logs_keep_raw_positions_and_non_utf8_text_is_not_mislabeled() {
        let line = "\x1b[35m服务已就绪\x1b[0m\r\n\x1b]0;记录\x07ok\n";
        let end = line.len() as u64;
        let mut reader = Cursor::new(line.as_bytes());
        let (tail, next) = live_page(&mut reader, end, end, true, 20).await.unwrap();
        assert_eq!(tail.text, line);
        assert!(has_controls(&tail.text));
        assert_eq!(next, end);
        let mut log = Cursor::new(b"\xd6\xd0\xce\xc4\n");
        let error = page(&mut log, 0, 5, false, 10).await.unwrap_err();
        assert!(!error.is::<BinaryFile>());
        assert!(error.to_string().contains("UTF-8"));
        let mut binary = Cursor::new(vec![0; PAGE_BYTES + 100]);
        let error = page(&mut binary, 0, (PAGE_BYTES + 100) as u64, false, 10)
            .await
            .unwrap_err();
        assert!(error.is::<BinaryFile>());
        assert_eq!(binary.position(), FIRST_READ as u64);
    }

    #[tokio::test]
    async fn record_delimited_logs_and_wide_text_are_not_binary() {
        let text = "\x1e{\"ok\":true}\n";
        let n = text.len() as u64;
        let mut reader = Cursor::new(text.as_bytes());
        assert_eq!(
            live_page(&mut reader, n, n, true, 20).await.unwrap().0.text,
            text
        );
        for prefix in [&b"\xff\xfe"[..], b"\xfe\xff", b"\0\0\xfe\xff"] {
            let mut data = prefix.to_vec();
            data.extend(b"a\0\n\0".repeat(FIRST_READ / 2));
            let end = data.len() as u64;
            for (reverse, live) in [(false, false), (true, false), (true, true)] {
                let err = read(
                    &mut Cursor::new(&data),
                    if reverse { end } else { 0 },
                    end,
                    reverse,
                    10,
                    live,
                )
                .await
                .unwrap_err();
                assert!(!err.is::<BinaryFile>() && err.to_string().contains("UTF-8"));
            }
        }
    }

    #[tokio::test]
    async fn malformed_binary_and_invalid_snapshot_requests_fail() {
        for bytes in [b"a\0b", b"a\xffb", b"a\xf5\x80", b"a\x1bb"] {
            let mut reader = Cursor::new(bytes);
            assert!(live_page(&mut reader, 0, 3, false, 10).await.is_err());
        }
        let mut reader = Cursor::new(b"x");
        for (offset, end, count) in [(2, 1, 10), (0, 1, 0), (0, 1, 4097), (0, 2, 10)] {
            assert!(page(&mut reader, offset, end, false, count).await.is_err());
        }
    }
}
