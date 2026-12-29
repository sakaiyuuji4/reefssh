//! A local, read-only comparison, built once when requested.
use crate::i18n::tr;
use crate::native::{mono_font, view::scrollable_text};
use iced::{
    Alignment, Element, Fill, color,
    widget::{button, column, container, keyed_column, row, space, text},
};

const PAGE: usize = 40;
const CHUNK: usize = 1024;

struct Change {
    start: usize,
    number: usize,
    added: bool,
    continuation: bool,
}

#[derive(Default)]
pub(in crate::native) struct Diff {
    text: String,
    changes: Vec<Change>,
    page: usize,
    coarse: bool,
}

impl Diff {
    fn push(&mut self, mut line: &str, number: usize, added: bool) {
        // Long lines share a number but are divided across bounded pages.
        let mut continuation = false;
        while !line.is_empty() {
            self.changes.push(Change {
                start: self.text.len(),
                number,
                added,
                continuation,
            });
            let (part, rest) = line.split_at(line.floor_char_boundary(CHUNK));
            self.text.push_str(part);
            line = rest;
            continuation = true;
        }
    }

    pub fn new(before: &str, after: &str) -> Self {
        let mut diff = Self::default();
        let before = before.replace("\r\n", "\n");
        let after = after.replace("\r\n", "\n");
        let a: Vec<_> = before.split_inclusive('\n').collect();
        let b: Vec<_> = after.split_inclusive('\n').collect();
        let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let suffix = a[prefix..]
            .iter()
            .rev()
            .zip(b[prefix..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        let a = &a[prefix..a.len() - suffix];
        let b = &b[prefix..b.len() - suffix];
        let base = prefix + 1;
        // Bound both the LCS matrix and the total bytes compared. A large
        // replacement still shows every line, grouped as one changed block.
        if a.is_empty()
            || b.is_empty()
            || a.len().saturating_mul(b.len()) > 65_536
            || a.iter()
                .map(|line| line.len())
                .sum::<usize>()
                .saturating_mul(b.len())
                > 8 * 1024 * 1024
        {
            diff.coarse = !a.is_empty() && !b.is_empty();
            for (i, line) in a.iter().enumerate() {
                diff.push(line, base + i, false);
            }
            for (j, line) in b.iter().enumerate() {
                diff.push(line, base + j, true);
            }
            return diff;
        }
        let width = b.len() + 1;
        let mut lcs = vec![0u16; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                let k = i * width + j;
                lcs[k] = if a[i] == b[j] {
                    1 + lcs[k + width + 1]
                } else {
                    lcs[k + width].max(lcs[k + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            let k = i * width + j;
            if i < a.len() && j < b.len() && a[i] == b[j] {
                i += 1;
                j += 1;
            } else if j == b.len() || (i < a.len() && lcs[k + width] >= lcs[k + 1]) {
                diff.push(a[i], base + i, false);
                i += 1;
            } else {
                diff.push(b[j], base + j, true);
                j += 1;
            }
        }
        diff
    }

    pub fn set_page(&mut self, page: usize) {
        self.page = page.min(self.changes.len().saturating_sub(1) / PAGE);
    }

    pub fn view<'a, M: Clone + 'a>(
        &'a self,
        height: Option<f32>,
        turn: fn(usize) -> M,
    ) -> Element<'a, M> {
        let pages = self.changes.len().div_ceil(PAGE);
        let mut header = row![
            text(tr("− 原文", "− Original"))
                .size(13)
                .color(color!(0xb12935)),
            text(tr("+ 草稿", "+ Draft"))
                .size(13)
                .color(color!(0x08734f)),
            space().width(Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        if self.coarse {
            header = header.push(text(tr("整块对比", "Block comparison")).size(13));
        }
        if pages > 1 {
            header = header
                .push(
                    button(tr("上一页", "Previous"))
                        .style(button::text)
                        .on_press_maybe(self.page.checked_sub(1).map(turn)),
                )
                .push(text(format!("{} / {pages}", self.page + 1)).size(13))
                .push(
                    button(tr("下一页", "Next"))
                        .style(button::text)
                        .on_press_maybe((self.page + 1 < pages).then(|| turn(self.page + 1))),
                );
        }
        let mut lines = column![].spacing(1);
        if self.changes.is_empty() {
            lines = lines.push(text(tr("内容相同", "No changes")).size(14));
        }
        for (i, change) in self
            .changes
            .iter()
            .enumerate()
            .skip(self.page * PAGE)
            .take(PAGE)
        {
            let next = self.changes.get(i + 1);
            let end = next.map_or(self.text.len(), |row| row.start);
            let line = &self.text[change.start..end];
            let (sign, fg, bg) = if change.added {
                ("+", color!(0x086545), color!(0xe7f7ee))
            } else {
                ("−", color!(0xa22632), color!(0xffeeef))
            };
            let sign = if change.continuation { "…" } else { sign };
            let mut entry = row![
                text(format!("{sign} {:>5}", change.number))
                    .font(mono_font())
                    .size(13)
                    .color(fg),
                text(line.trim_end_matches('\n'))
                    .font(mono_font())
                    .size(14)
                    .color(fg)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(12)
            .align_y(Alignment::Center);
            if !line.ends_with('\n') && !next.is_some_and(|r| r.continuation) {
                entry = entry.push(
                    text(tr("末尾无换行", "No final newline"))
                        .color(fg)
                        .size(11),
                );
            }
            lines = lines.push(
                container(entry)
                    .padding([2, 7])
                    .style(move |_| container::Style::default().background(bg)),
            );
        }
        let page =
            keyed_column([(self.page, scrollable_text(lines, height, 0.).into())]).width(Fill);
        column![header, page].spacing(5).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_separate_edits_and_final_newline_without_crlf_noise() {
        let d = Diff::new(
            "first\r\nold\r\nmiddle\r\nlast\n",
            "first\nnew\nmiddle\nlast",
        );
        assert_eq!(d.text, "old\nnew\nlast\nlast");
        assert_eq!(
            d.changes
                .iter()
                .map(|c| (c.number, c.added))
                .collect::<Vec<_>>(),
            [(2, false), (2, true), (4, false), (4, true)]
        );
        assert!(Diff::new("原样\r\n", "原样\n").changes.is_empty());
        assert_eq!(Diff::new("", "new\n").changes[0].number, 1);
        assert!(!Diff::new("old\n", "").changes[0].added);
    }

    #[test]
    fn oversized_diffs_use_bounded_pages_and_keep_utf8_intact() {
        let a = "原文\n".repeat(1000);
        let b = format!("{}{}", "新增\n".repeat(100), "内容".repeat(5000));
        let mut d = Diff::new(&a, &b);
        assert!(d.coarse);
        assert_eq!(d.text, format!("{a}{b}"));
        assert!(
            d.changes
                .iter()
                .all(|row| d.text.is_char_boundary(row.start))
        );
        d.set_page(usize::MAX);
        assert!(d.page * PAGE < d.changes.len());
        assert!(d.changes.len() - d.page * PAGE <= PAGE);
    }
}
