//! Byte ranges for brace-delimited modules and runs of top-level directives.

const MAX_SOURCE: usize = 512 * 1024;
const MAX_BLOCKS: usize = 512;
const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Block {
    pub name: String,
    pub args: String,
    pub depth: usize,
    pub parent: Option<usize>,
    pub entries: Vec<(String, String)>,
    pub start: usize,
    pub end: usize,
}

impl Block {
    pub fn editable_range(&self) -> std::ops::Range<usize> {
        self.start..self.end
    }
}

// A repetition in an unquoted pattern such as ^/v[0-9]{1,3}/ is part of
// the argument. Return the offset after the closing brace if it matches.
fn repetition(bytes: &[u8], open: usize) -> Option<usize> {
    let mut i = open + 1;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == open + 1 {
        return None;
    }
    if bytes.get(i) == Some(&b',') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    (bytes.get(i) == Some(&b'}')).then_some(i + 1)
}

// All separators are ASCII. Keep the original spelling, including quoted
// whitespace and escapes, so the UI never needs to interpolate variables.
fn word_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote = None;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'\\' => i += 2,
            _ if quote.is_some() => {
                if quote == Some(byte) {
                    quote = None;
                }
                i += 1;
            }
            b'\'' | b'"' => {
                quote = Some(byte);
                i += 1;
            }
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                i += 2;
                let first = i;
                while bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
                if i == first || bytes.get(i) != Some(&b'}') {
                    return None;
                }
                i += 1;
            }
            b'{' => match repetition(bytes, i) {
                Some(end) => i = end,
                None => break,
            },
            b';' | b'}' => break,
            _ if byte.is_ascii_whitespace() => break,
            _ => i += 1,
        }
    }
    (quote.is_none() && i > start && i <= bytes.len()).then_some(i)
}

/// Build a flat, source-ordered index. Parent links double as the parse
/// stack, and overlapping module bodies are stored only as byte ranges.
/// If a file cannot be indexed in full, leave it to the source viewer.
pub(super) fn parse(source: &str) -> Option<Vec<Block>> {
    if source.len() > MAX_SOURCE || source.contains('\0') {
        return None;
    }
    let bytes = source.as_bytes();
    let mut i = if source.starts_with('\u{feff}') { 3 } else { 0 };
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<usize> = None;
    let mut global = None;
    let mut count = 0;
    let mut start = 0;
    let mut name = "";
    let mut args = String::new();
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'}' => {
                if !name.is_empty() {
                    return None;
                }
                let block = &mut blocks[current?];
                block.end = i + 1;
                current = block.parent;
            }
            b'{' | b';' => {
                if name.is_empty() {
                    return None;
                }
                let value = std::mem::take(&mut args);
                if byte == b'{' {
                    // A single global card must never span another module.
                    global = None;
                    let depth = current.map_or(0, |n| blocks[n].depth + 1);
                    if depth >= MAX_DEPTH {
                        return None;
                    }
                    blocks.push(Block {
                        name: name.to_owned(),
                        args: value,
                        depth,
                        parent: current,
                        start,
                        ..Block::default()
                    });
                    current = Some(blocks.len() - 1);
                } else {
                    count += 1;
                    if count > MAX_ENTRIES {
                        return None;
                    }
                    let index = current.or(global).unwrap_or_else(|| {
                        let index = blocks.len();
                        blocks.push(Block {
                            start,
                            ..Block::default()
                        });
                        global = Some(index);
                        index
                    });
                    if current.is_none() {
                        blocks[index].end = i + 1;
                    }
                    blocks[index].entries.push((name.to_owned(), value));
                }
                if blocks.len() > MAX_BLOCKS {
                    return None;
                }
                name = "";
            }
            _ if byte.is_ascii_whitespace() => {}
            _ => {
                let end = word_end(bytes, i)?;
                let word = source.get(i..end)?;
                if name.is_empty() {
                    name = word;
                    start = i;
                } else {
                    if !args.is_empty() {
                        args.push(' ');
                    }
                    args.push_str(word);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    (current.is_none() && name.is_empty() && !blocks.is_empty()).then_some(blocks)
}

/// Validate the original selection and the resulting document by offset. A
/// replacement must still cover exactly one card, even among identical siblings.
pub(super) fn edited(source: &str, block: &Block, replacement: &str) -> Option<String> {
    let original = source.get(block.editable_range())?;
    if replacement.len() > MAX_SOURCE || !parse(source)?.contains(block) {
        return None;
    }
    // The surrounding indentation and trailing comment belong to the file.
    // Editors can append a newline or normalize CRLF while loading the text.
    let text = replacement.trim_ascii().replace("\r\n", "\n");
    if original.replace("\r\n", "\n") == text {
        return Some(source.to_owned());
    }
    let text = if original
        .split_once('\n')
        .or_else(|| source.split_once('\n'))
        .is_some_and(|(line, _)| line.ends_with('\r'))
    {
        text.replace('\n', "\r\n")
    } else {
        text
    };
    let mut output = String::with_capacity(source.len() - original.len() + text.len());
    output.push_str(&source[..block.start]);
    output.push_str(&text);
    output.push_str(&source[block.end..]);
    let valid = parse(&output)?.iter().any(|next| {
        next.start == block.start
            && next.end == block.start + text.len()
            && next.name == block.name
            && next.parent == block.parent
    });
    valid.then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_keep_repeated_directives_and_their_exact_source_ranges() {
        let source = "\u{feff}# 主配置\r\nuser www www;\nevents{}\nhttp {\n  server {listen 80;listen 443 ssl;location /目录 {internal;}}\n  server {}\n}\npid a.pid;";
        let cards = parse(source).unwrap();
        assert_eq!(cards.len(), 7);
        assert!(cards[0].name.is_empty());
        assert_eq!(&source[cards[0].editable_range()], "user www www;");
        assert_eq!(cards[0].entries, [("user".into(), "www www".into())]);
        assert!(cards[6].name.is_empty());
        assert_eq!(&source[cards[6].editable_range()], "pid a.pid;");
        assert_eq!(cards[6].entries, [("pid".into(), "a.pid".into())]);
        assert_eq!(&source[cards[1].start..cards[1].end], "events{}");
        assert!(cards[2].entries.is_empty());
        assert_eq!(cards[2].parent, None);
        assert_eq!(
            cards[3].entries,
            [
                ("listen".into(), "80".into()),
                ("listen".into(), "443 ssl".into())
            ]
        );
        assert_eq!(cards[4].parent, Some(3));
        assert_eq!(cards[4].depth, 2);
        assert_eq!(cards[4].args, "/目录");
        assert_eq!(
            &source[cards[4].start..cards[4].end],
            "location /目录 {internal;}"
        );
        assert_eq!(cards[4].entries, [("internal".into(), String::new())]);
        assert_eq!(cards[5].parent, Some(2));
        assert_eq!(cards[5].depth, 1);
    }

    #[test]
    fn editing_global_runs_preserves_modules_comments_and_line_endings() {
        let source = "\u{feff}# 配置\r\n  user www;\r\n  pid app.pid; # keep\r\nevents{}\r\n  daemon off; # end\r\n";
        let cards = parse(source).unwrap();
        assert_eq!(cards.len(), 3);
        assert_eq!(
            &source[cards[0].editable_range()],
            "user www;\r\n  pid app.pid;"
        );
        assert_eq!(
            edited(source, &cards[0], "user nginx;\n  pid new.pid;\n"),
            Some(source.replace(
                "user www;\r\n  pid app.pid;",
                "user nginx;\r\n  pid new.pid;"
            ))
        );
        assert_eq!(
            edited(source, &cards[2], "daemon on;\n  worker_processes 4;"),
            Some(source.replace("daemon off;", "daemon on;\r\n  worker_processes 4;"))
        );
        assert!(edited(source, &cards[0], "user nginx; events {}").is_none());
        assert!(edited(source, &cards[2], "http {}").is_none());
    }

    #[test]
    fn editing_one_of_identical_nested_blocks_keeps_its_siblings() {
        let source = "http {server {location / {return 200;}  # first\n  location / {return 200;} # second\n}}";
        let cards = parse(source).unwrap();
        let replacement = "location /中文 {\n    # }\n    if ($ok) { return 301 'a;}'; }\n  }";
        assert_eq!(
            edited(source, &cards[3], replacement),
            Some(format!(
                "http {{server {{location / {{return 200;}}  # first\n  {replacement} # second\n}}}}"
            ))
        );
    }

    #[test]
    fn edits_reject_invalid_ranges_and_changes_outside_the_selected_card() {
        let source = "http {server {} server {}}";
        let mut block = parse(source).unwrap().remove(1);
        for invalid in [
            "",
            "server {",
            "server {} server {}",
            "server {} # swallow sibling",
            "server {} listen 80;",
            "listen 80;",
            "events {}",
        ] {
            assert!(edited(source, &block, invalid).is_none(), "{invalid:?}");
        }
        block.end = source.len() - 1;
        assert!(edited(source, &block, "server {}").is_none());
        block.end = usize::MAX;
        assert!(edited(source, &block, "server {}").is_none());
    }

    #[test]
    fn comments_quotes_variables_and_patterns_do_not_create_extra_blocks() {
        let source = r#"server { # comment } ;
            location ~ ^/item/\d{1,3}/[a-z]{2}$ {
                return 301 https://$host/${name}?a=\#foo;
                add_header X-Label # omitted
                    'a; # b }' "c \"{d}";
                set $escaped \{\;\};
            }
        }"#;
        let cards = parse(source).unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].args, r"~ ^/item/\d{1,3}/[a-z]{2}$");
        assert_eq!(cards[1].entries[0].1, r"301 https://$host/${name}?a=\#foo");
        assert_eq!(cards[1].entries[1].0, "add_header");
        assert_eq!(cards[1].entries[1].1, r#"X-Label 'a; # b }' "c \"{d}""#);
        assert_eq!(cards[1].entries[2].0, "set");
        assert_eq!(cards[1].entries[2].1, r"$escaped \{\;\}");
    }

    #[test]
    fn raw_view_is_used_for_incomplete_or_oversized_documents() {
        for source in [
            "",
            "# only comments",
            "已隐藏可能含有凭据的配置，请在服务器上查看。",
            "foo {",
            "foo; }",
            "foo { x }",
            "foo; ;",
            "foo 'open;",
            "x\\",
            "x\0;",
            "x ${oops;",
            "{ x; }",
        ] {
            assert!(parse(source).is_none(), "{source:?}");
        }
        assert!(parse(&"x".repeat(MAX_SOURCE + 1)).is_none());
        assert!(parse(&"x;".repeat(MAX_ENTRIES + 1)).is_none());
        assert!(parse(&"x{}".repeat(MAX_BLOCKS + 1)).is_none());
        let n = MAX_DEPTH + 1;
        assert!(parse(&format!("{}{}", "x{".repeat(n), "}".repeat(n))).is_none());
    }
}
