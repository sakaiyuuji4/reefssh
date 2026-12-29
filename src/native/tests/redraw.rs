use super::*;
use iced::{Color, Rectangle};
use iced_tiny_skia::{
    Layer,
    graphics::{Viewport, damage},
};

fn changed_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count()
}

#[test]
fn editor_and_log_share_han_and_punctuation_faces() {
    use iced::advanced::text::{self, Editor as _, Paragraph as _};
    use iced::font::Family;
    use iced_tiny_skia::graphics::text::{Editor, Paragraph, font_system};

    // Minimal CI images may have no CJK fonts installed.
    let Family::Name(han) = ui_font().family else {
        return;
    };
    let Family::Name(latin) = mono_font().family else {
        return;
    };
    let content = "正在识别当前 QQ。时间，请稍候（还没有就绪）\n。";
    let bounds = Size::new(800., 80.);
    let log = Paragraph::with_text(text::Text {
        content,
        bounds,
        size: iced::Pixels(14.),
        line_height: iced::Pixels(21.).into(),
        font: mono_font(),
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Auto,
        wrapping: text::Wrapping::None,
    });
    let mut editor = Editor::with_text(content);
    editor.update(
        bounds,
        mono_font(),
        iced::Pixels(14.),
        iced::Pixels(18.).into(),
        text::Wrapping::None,
        &mut text::highlighter::PlainText,
    );
    for buffer in [log.buffer(), editor.buffer()] {
        let mut seen = String::new();
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let part = &run.text[glyph.start..glyph.end];
                let expected = if part.is_ascii() { latin } else { han };
                let matches = font_system()
                    .write()
                    .unwrap()
                    .raw()
                    .db()
                    .face(glyph.font_id)
                    .is_some_and(|face| face.families.iter().any(|(name, _)| name == expected));
                assert!(
                    matches && glyph.glyph_id != 0,
                    "{part:?} should use {expected}"
                );
                seen.push_str(part);
            }
        }
        assert_eq!(seen, content.replace('\n', ""));
    }
}

fn assert_text_clipped(r: &mut iced::Renderer, clip: Rectangle) {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let size = Size::new((216. * scale) as u32, (408. * scale) as u32);
        let frame = r.screenshot(size, scale, Color::WHITE);
        let bounds = clip * scale;
        let mut ink = 0;
        for (i, pixel) in frame.chunks_exact(4).enumerate() {
            if pixel == [255; 4] {
                continue;
            }
            let x = (i % size.width as usize) as f32;
            let y = (i / size.width as usize) as f32;
            assert!(
                x >= bounds.x.round()
                    && x < (bounds.x + bounds.width).round()
                    && y >= bounds.y.round()
                    && y < (bounds.y + bounds.height).round(),
                "text outside {bounds:?} at ({x}, {y}), scale {scale}"
            );
            ink += 1;
        }
        assert!(ink > 0, "no visible text at scale {scale}");
    }
}

#[test]
fn scrolled_editor_clips_partial_lines() {
    use iced::advanced::{
        Renderer as _,
        text::{self, Editor as _, Renderer as _},
    };
    use iced_tiny_skia::graphics::text::Editor;

    // The original 380px editor had 5px padding and room for 20.33 lines.
    let clip = Rectangle::new(Point::new(12., 13.), Size::new(192., 370.));
    let mut editor = Editor::with_text(&"日志 gy\nWWWW 文字\n".repeat(127));
    let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    for lines in [0, 3, 240] {
        if lines != 0 {
            editor.perform(text::editor::Action::Scroll { lines });
        }
        editor.update(
            clip.size(),
            mono_font(),
            iced::Pixels(14.),
            text::LineHeight::default(),
            text::Wrapping::None,
            &mut text::highlighter::PlainText,
        );
        r.reset(Rectangle::with_size(Size::new(216., 408.)));
        r.fill_editor(&editor, clip.position(), Color::BLACK, clip);
        assert_text_clipped(&mut r, clip);
    }
}

#[test]
fn read_only_text_clips_glyphs_at_the_viewport_edge() {
    use iced::advanced::{
        Renderer as _,
        text::{self, Paragraph as _, Renderer as _},
    };
    use iced_tiny_skia::graphics::text::Paragraph;

    // A tight line box fits in the viewport even when the glyphs do not.
    let clip = Rectangle::new(Point::new(12., 13.), Size::new(192., 12.));
    let paragraph = Paragraph::with_text(text::Text {
        content: "日志 Wgy",
        bounds: clip.size(),
        size: iced::Pixels(24.),
        line_height: iced::Pixels(12.).into(),
        font: mono_font(),
        align_x: text::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    });
    let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    r.reset(Rectangle::with_size(Size::new(216., 408.)));
    r.fill_paragraph(&paragraph, clip.position(), Color::BLACK, clip);
    assert_text_clipped(&mut r, clip);
}

// Reuse the backing store just like a real window. A screenshot always starts
// from a clean surface and cannot catch writes outside the damaged rectangles.
#[test]
fn process_manager_partial_paint() {
    check_manager_paint(Language::Chinese);
}

#[test]
fn english_process_manager_partial_paint() {
    check_manager_paint(Language::English);
    Language::Chinese.activate();
}

fn check_manager_paint(language: Language) {
    let size = Size::new(1675, 1068);
    let viewport = Viewport::with_physical_size(size, 1.25);
    let (mut app, _rx) = client_in(language);
    app.size = viewport.logical_size();
    let id = connect(&mut app);
    let processes: Vec<_> = (0..274)
        .map(|i| {
            json!({
                "pid":100+i, "start":1000+i,"command":format!("worker-{i:03}"),"user":"ops",
                "cpu":(274-i) as f64/50., "rss":(i+32)*1048576,"state":if i==0 {"R"} else {"S"},
                "cmdline":format!("/srv/bin/worker --index {i}"), "threads":4
            })
        })
        .collect();
    let mut sample = json!({"type":"metrics","id":id,"data":{
        "boot":7000,"uptime":183600,"load":[0.14,0.09,0.17],"cpu":18.4,"cores":4,
        "memory":{"used":2941100032u64,"total":8589934592u64},
        "nets":[{"name":"eth0","rx":4000,"tx":3100}],"latency":21,
        "processes":processes, "processCount":274}});
    app.receive(sample.clone());
    step(&mut app, Msg::Monitor(id, monitor::Msg::Manage));
    app.receive(sample.clone());
    let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut cache = Cache::new();
    let mut pix = tiny_skia::Pixmap::new(size.width, size.height).unwrap();
    let mut mask = tiny_skia::Mask::new(size.width, size.height).unwrap();
    let full = Rectangle::with_size(app.size);
    layout_frame(&mut app, &mut r, &mut cache);
    let start = Instant::now();
    r.draw(
        &mut pix.as_mut(),
        &mut mask,
        &viewport,
        &[full],
        Color::WHITE,
    );
    eprintln!("manager first paint {:?}", start.elapsed());
    let original = pix.data().to_vec();
    let center = r
        .layers()
        .iter()
        .flat_map(|l| &l.quads)
        .find(|(q, _)| q.shadow.blur_radius == 9. && q.bounds.width > 200.)
        .expect("command bar")
        .0
        .bounds
        .center();
    let patch = Rectangle::new(
        Point::new((center.x / 4.).floor() * 4., (center.y / 4.).floor() * 4.),
        Size::new(8., 8.),
    );
    let dirty = [
        patch,
        Rectangle::new(Point::new(160., 280.), Size::new(8., 8.)),
    ];
    let start = Instant::now();
    for _ in 0..3 {
        r.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &dirty,
            Color::WHITE,
        );
    }
    let elapsed = start.elapsed();
    let changed = changed_pixels(&original, pix.data());
    eprintln!("3 small paints {elapsed:?}, changed {changed} pixels");
    if let Some(path) = std::env::var_os("REEFSSH_RENDER_DIR") {
        let mut rgba = pix.data().to_vec();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let name = if english() {
            "manager.en.rgba"
        } else {
            "manager.rgba"
        };
        std::fs::write(std::path::PathBuf::from(path).join(name), rgba).unwrap();
    }
    assert_eq!(changed, 0, "a covered control painted over the manager");
    for action in [
        "idle", "select", "scroll", "sample", "wheel", "wheel", "close", "terminal", "quiet",
        "reopen",
    ] {
        let before = r.layers().to_vec();
        let start = Instant::now();
        match action {
            "select" => step(
                &mut app,
                Msg::Monitor(id, monitor::Msg::Select((7000, 102, 1002))),
            ),
            "scroll" => step(&mut app, Msg::Monitor(id, monitor::Msg::Scroll(400.))),
            "sample" => {
                sample["data"]["cpu"] = json!(25.);
                app.receive(sample.clone());
            }
            "wheel" => {
                let mut ui = UserInterface::build(
                    app.view(),
                    app.size,
                    std::mem::replace(&mut cache, Cache::new()),
                    &mut r,
                );
                let mut out = vec![];
                let _ = ui.update(
                    &[Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Lines { x: 0., y: -3. },
                    })],
                    mouse::Cursor::Available(Point::new(560., 420.)),
                    &mut r,
                    &mut clipboard::Null,
                    &mut out,
                );
                cache = ui.into_cache();
                assert!(
                    out.iter()
                        .any(|m| matches!(m, Msg::Monitor(_, monitor::Msg::Scroll(_))))
                );
                for m in out {
                    step(&mut app, m);
                }
            }
            "close" => step(&mut app, Msg::Monitor(id, monitor::Msg::Close)),
            "terminal" => app.receive(json!({"id":id,"type":"output",
                "text":"\x1b[32mworker ready\x1b[0m  cpu 2%  memory 512 MiB\r\n".repeat(100)})),
            "reopen" => step(&mut app, Msg::Monitor(id, monitor::Msg::Manage)),
            _ => {}
        }
        layout_frame(&mut app, &mut r, &mut cache);
        let deltas = damage::diff(&before, r.layers(), |l| vec![l.bounds], Layer::damage);
        let areas = Layer::regions(deltas, full);
        let prep = start.elapsed();
        let start = Instant::now();
        if !areas.is_empty() {
            r.draw(
                &mut pix.as_mut(),
                &mut mask,
                &viewport,
                &areas,
                Color::WHITE,
            );
        }
        eprintln!(
            "{action} prep {prep:?}, {} regions, paint {:?}",
            areas.len(),
            start.elapsed()
        );
        if action == "terminal" {
            assert!(!areas.is_empty(), "incoming output needs a repaint");
        }
        if matches!(action, "idle" | "quiet") {
            assert!(areas.is_empty(), "unchanged frame requested a repaint");
        }
        // Exercise all interactions in CI. Pixel comparisons with system
        // fonts are opt-in, unlike the deterministic geometry test below.
        if std::env::var_os("REEFSSH_RENDER_DIR").is_some() {
            let mut reference = tiny_skia::Pixmap::new(size.width, size.height).unwrap();
            r.draw(
                &mut reference.as_mut(),
                &mut mask,
                &viewport,
                &[full],
                Color::WHITE,
            );
            // Masked and unmasked antialiasing use different rounding.
            let mismatches = reference
                .data()
                .chunks_exact(4)
                .zip(pix.data().chunks_exact(4))
                .filter(|(a, b)| a != b && a.iter().zip(*b).any(|(v, w)| v.abs_diff(*w) > 3))
                .count();
            eprintln!("{action} pixel errors (>3/255): {mismatches}");
            assert_eq!(mismatches, 0, "stale pixels after {action}");
        }
    }
}

#[test]
fn moving_a_shadow_repairs_both_extents_at_fractional_scales() {
    use iced::advanced::Renderer as _;
    let size = Size::new(196, 144);
    for scale in [1., 1.25, 1.5, 2.] {
        let viewport = Viewport::with_physical_size(size, scale);
        let full = Rectangle::with_size(viewport.logical_size());
        let mut mask = tiny_skia::Mask::new(size.width, size.height).unwrap();
        let mut pix = tiny_skia::Pixmap::new(size.width, size.height).unwrap();
        let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
        let panel = |r: &mut iced::Renderer, x| {
            r.reset(full);
            r.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(Point::new(x, 8.), Size::new(34., 22.)),
                    shadow: iced::Shadow {
                        color: Color::BLACK,
                        offset: iced::Vector::new(-3., 6.),
                        blur_radius: 8.,
                    },
                    border: iced::Border::default().rounded(4),
                    ..renderer::Quad::default()
                },
                Color::WHITE,
            );
        };
        panel(&mut r, 1.);
        r.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &[full],
            Color::WHITE,
        );
        let prev = r.layers().to_vec();
        panel(&mut r, 52.);
        let regions = Layer::regions(
            damage::diff(&prev, r.layers(), |l| vec![l.bounds], Layer::damage),
            full,
        );
        r.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &regions,
            Color::WHITE,
        );
        let mut expected = tiny_skia::Pixmap::new(size.width, size.height).unwrap();
        r.draw(
            &mut expected.as_mut(),
            &mut mask,
            &viewport,
            &[full],
            Color::WHITE,
        );
        assert_eq!(
            changed_pixels(expected.data(), pix.data()),
            0,
            "moved at {scale}"
        );
        let area = Rectangle::new(Point::new(57., 33.), Size::new(12., 4.));
        pix.data_mut().fill(255);
        r.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &[area],
            Color::WHITE,
        );
        assert!(
            pix.data().iter().any(|v| *v != 255),
            "shadow-only clip at {scale}"
        );
        for (index, pixel) in pix.data().chunks_exact(4).enumerate() {
            let x = (index % size.width as usize) as f32;
            let y = (index / size.width as usize) as f32;
            if x < (57. * scale).floor()
                || x >= (69. * scale).ceil()
                || y < (33. * scale).floor()
                || y >= (37. * scale).ceil()
            {
                assert_eq!(pixel, [255; 4], "outside damage at {scale}");
            } else {
                assert_eq!(
                    pixel,
                    &expected.data()[index * 4..index * 4 + 4],
                    "inside damage at {scale}"
                );
            }
        }
    }
}

#[test]
fn clipped_long_lines_keep_the_original_pixels_without_writing_a_mask() {
    use iced::advanced::{
        Renderer as _,
        text::{self, Renderer as _},
    };
    let size = Size::new(240, 104);
    let mut r = iced::Renderer::new(ui_font(), iced::Pixels(14.));
    let mut mask = tiny_skia::Mask::new(size.width, size.height).unwrap();
    mask.data_mut().fill(73);
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let viewport = Viewport::with_physical_size(size, scale);
        let full = Rectangle::with_size(viewport.logical_size());
        let mut paint = |clip| {
            let mut pixels = tiny_skia::Pixmap::new(size.width, size.height).unwrap();
            r.reset(full);
            r.fill_text(
                text::Text {
                    content: "Wgy 进度 12.7% ".repeat(80),
                    bounds: Size::new(32000., 24.),
                    size: iced::Pixels(20.),
                    line_height: iced::Pixels(24.).into(),
                    font: mono_font(),
                    align_x: text::Alignment::Left,
                    align_y: iced::alignment::Vertical::Top,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::None,
                },
                Point::new(-145.35, 3.25),
                Color::from_rgba(0.2, 0.4, 0.8, 0.55),
                clip,
            );
            r.draw(
                &mut pixels.as_mut(),
                &mut mask,
                &viewport,
                &[full],
                Color::WHITE,
            );
            pixels
        };
        let reference = paint(full);
        let clip = Rectangle::new(Point::new(19.7, 11.4), Size::new(64.2, 12.5));
        let cropped = paint(clip);
        let bounds = clip * scale;
        let mut visible = false;
        for (i, px) in cropped.data().chunks_exact(4).enumerate() {
            let x = (i % size.width as usize) as f32;
            let y = (i / size.width as usize) as f32;
            if x >= bounds.x.round()
                && x < (bounds.x + bounds.width).round()
                && y >= bounds.y.round()
                && y < (bounds.y + bounds.height).round()
            {
                assert_eq!(
                    px,
                    &reference.data()[i * 4..i * 4 + 4],
                    "at {x},{y} scale {scale}"
                );
                visible |= px != [255; 4];
            } else {
                assert_eq!(px, [255; 4], "outside clip at {x},{y} scale {scale}");
            }
        }
        assert!(visible);
        assert!(mask.data().iter().all(|byte| *byte == 73));
    }
}
