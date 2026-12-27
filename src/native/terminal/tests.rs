use super::*;
use alacritty_terminal::term::cell::Flags;
use keyboard::{Key, Modifiers, key::Named};

fn point(row: i32, col: usize) -> Point {
    Point::new(Line(row), Column(col))
}

#[test]
fn ansi_and_utf8_survive_arbitrary_ssh_packet_boundaries() {
    let mut t = Terminal::new(3000, 15);
    for &byte in "\x1b[1;31mA中e\u{301}\x1b[0m".as_bytes() {
        assert!(t.receive(&[byte]).is_empty());
    }
    let row = &t.term.grid()[Line(0)];
    assert_eq!(row[Column(0)].fg, ansi::Color::Named(ansi::NamedColor::Red));
    assert!(row[Column(0)].flags.contains(Flags::BOLD));
    assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR));
    assert!(row[Column(2)].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(
        t.term.bounds_to_string(point(0, 0), point(0, 3)),
        "A中e\u{301}"
    );
    let replies = t.receive(b"\x1b[6n");
    assert_eq!(replies[0]["data"], "\x1b[1;5R");
}

#[test]
fn remote_clipboard_and_links_cannot_escape_or_grow_unbounded() {
    let mut t = Terminal::new(3000, 15);
    let osc = "\x1b]52;c;?\x07\x1b]52;c;YWJj\x1b\\\x1b]8;;https://example.org/\x07X\x1b]8;;\x1b\\";
    for chunk in osc.as_bytes().chunks(3) {
        assert!(t.receive(chunk).is_empty());
    }
    assert!(t.term.grid()[point(0, 0)].hyperlink().is_none());
    t.receive(b"\x1b]52;");
    t.receive(&vec![b'x'; 100_000]);
    assert!(t.receive(b"\x07Y").is_empty());
    assert_eq!(t.term.bounds_to_string(point(0, 0), point(0, 1)), "XY");
}

#[test]
fn foreground_markers_alternate_screen_and_prompts() {
    let mut t = Terminal::new(3000, 15);
    assert!(!t.busy());
    t.submit();
    t.receive(b"echo hello\r\nCPU 100%");
    assert!(t.busy());
    t.receive(b"\r\nuser@dev:~$ ");
    assert!(!t.busy());
    t.receive(b"\x1b]13");
    t.receive(b"3;C\x1b");
    t.receive(b"\\\r\nno prompt $ ");
    assert!(t.busy());
    t.receive(b"\x1b]133;D;0\x07");
    assert!(!t.busy());
    t.receive(b"\x1b[?1049h");
    assert!(t.alternate() && t.busy());
    t.receive(b"\x1b[?1049l");
    assert!(!t.busy());
}

#[test]
fn shell_prompt_after_cd_survives_a_full_scrollback_and_split_packets() {
    let mut t = Terminal::new(100, 15);
    t.receive(b"log\r\n".repeat(150).as_slice());
    t.receive(b"root@host:~# ");
    assert_eq!(t.term.history_size(), 100);
    let origin = t.cursor_row();

    t.submit();
    t.receive(b"cd /tmp\r\n");
    t.receive(b"\x1b[32mroot@host:/tmp");
    assert!(t.busy());
    t.receive(b"\x1b[0m# ");
    assert_eq!(t.cursor_row(), origin);
    assert!(!t.busy());

    // Neither an OSC payload nor a style change advances the previous prompt.
    t.submit();
    t.receive(b"\x1b]0;title\ntext\x07\x1b[0m");
    assert!(t.busy());
    t.receive(b"cd /srv\r\nroot@host:/srv# ");
    assert_eq!(t.cursor_row(), origin);
    assert!(!t.busy());
}

#[test]
fn sustained_output_does_not_grow_history_or_clear_foreground_status() {
    let mut t = Terminal::new(3000, 15);
    t.submit();
    let packet = b"\r\n\x1b[32mworker\x1b[0m progress 0123456789";
    let start = std::time::Instant::now();
    for _ in 0..10_000 {
        assert!(t.receive(packet).is_empty());
    }
    eprintln!(
        "10,000 terminal packets ({} bytes) {:?}",
        packet.len() * 10_000,
        start.elapsed()
    );
    assert!(t.busy());
    assert_eq!(t.term.history_size(), 3000);
    t.receive(b"\r\nroot@host:/srv# ");
    assert!(!t.busy());
}

#[test]
fn synchronized_line_feed_does_not_reuse_the_previous_shell_prompt() {
    let mut t = Terminal::new(100, 15);
    t.receive(b"log\r\n".repeat(150).as_slice());
    t.receive(b"$ ");
    t.submit();
    t.receive(b"\x1b[?2026hcd /tmp\r\n");
    assert!(t.busy());
    t.receive(b"user@host:/tmp$ \x1b[?2026l");
    assert!(!t.busy());
}

#[test]
fn selection_and_literal_search_work_in_scrollback() {
    let mut t = Terminal::new(100, 15);
    assert_eq!(
        t.update(Msg::Resize(32, 4)),
        [json!({"op":"resize","cols":32,"rows":4})]
    );
    assert!(t.update(Msg::Resize(32, 4)).is_empty());
    t.receive(b"a[b].log\r\nline2\r\nline3\r\nline4\r\nlast");
    t.find("a[b].log", false);
    assert_eq!(t.selection().as_deref(), Some("a[b].log"));
    assert!(t.term.grid().display_offset() > 0);
    t.find("last", true);
    assert_eq!(t.selection().as_deref(), Some("last"));
    t.bottom();
    t.update(Msg::Focus(point(3, 0), Side::Left, SelectionType::Simple));
    t.update(Msg::Drag(point(3, 1), Side::Right));
    assert_eq!(t.selection().as_deref(), Some("la"));
    t.receive("x\r\n".repeat(1000).as_bytes());
    assert!(t.term.history_size() <= 100);
}

#[test]
fn input_and_bracketed_paste_keep_protocol_boundaries() {
    assert_eq!(
        input::encode(Key::Character("c"), None, Modifiers::CTRL, false),
        "\x03"
    );
    assert_eq!(
        input::encode(Key::Named(Named::ArrowLeft), None, Modifiers::NONE, true),
        "\x1bOD"
    );
    assert_eq!(
        input::encode(Key::Named(Named::ArrowUp), None, Modifiers::CTRL, false),
        "\x1b[1;5A"
    );
    assert_eq!(
        input::encode(Key::Named(Named::Tab), None, Modifiers::NONE, false),
        "\t"
    );
    assert_eq!(
        input::encode(Key::Character("a"), Some("A"), Modifiers::SHIFT, false),
        "A"
    );
    let mut t = Terminal::new(3000, 15);
    assert_eq!(t.update(Msg::Commit("拼音".into()))[0]["data"], "拼音");
    assert_eq!(t.paste("a\r\nb\nc")[0]["data"], "a\rb\rc");
    t.receive(b"\x1b[?2004h");
    assert_eq!(
        t.paste("a\nb\x1b[201~")[0]["data"],
        "\x1b[200~a\nb[201~\x1b[201~"
    );
    assert!(t.paste(&"x".repeat(1_048_577)).is_empty());
}
