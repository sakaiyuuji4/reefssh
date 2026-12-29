use super::*;

const CLIPBOARD_LIMIT: usize = 10_000;

// A live stream can advance while the native picker is open. Capture only
// the bounded preview at click time and never request the file again.
pub struct Snapshot {
    pub(super) name: String,
    rows: VecDeque<String>,
}

impl Files {
    pub(in crate::native) fn export_preview(&self) -> Option<Snapshot> {
        let Dialog::Preview(p) = self.dialog.as_ref()? else {
            return None;
        };
        let count = p.shown_count();
        if p.edit.is_some() || count == 0 {
            return None;
        }
        let first = p.dropped_rows.saturating_add(1);
        let last = p.dropped_rows.saturating_add(p.rows.len() as u64);
        let range = match p.mode {
            "live" if p.filter.active() => {
                crate::trf!("筛选自第{first}-{last}行", "filtered-from-{first}-{last}")
            }
            "tail" => crate::trf!("倒数第{first}-{last}行", "from-end-{first}-{last}"),
            "live" => crate::trf!("已加载第{first}-{last}行", "loaded-{first}-{last}"),
            _ => crate::trf!("第{first}-{last}行", "lines-{first}-{last}"),
        };
        let base = crate::files::download_name(&p.path);
        let default_ext = if p.stream.is_some() { "log" } else { "txt" };
        let (stem, ext) = base
            .rsplit_once('.')
            .filter(|(stem, ext)| !stem.is_empty() && ext.len() <= 24)
            .unwrap_or((&base, default_ext));
        let stem = &stem[..stem.floor_char_boundary(228 - range.len() - ext.len() - 2)];
        Some(Snapshot {
            name: format!("{stem}-{range}.{ext}"),
            rows: p.shown_rows(0..count).cloned().collect(),
        })
    }
}

impl Snapshot {
    pub(super) fn text(&self) -> String {
        let mut text = String::with_capacity(self.rows.iter().map(String::len).sum());
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&dialogs::displayed_line(row));
        }
        text
    }

    pub(super) fn fits_clipboard(text: &str) -> bool {
        text.chars().nth(CLIPBOARD_LIMIT).is_none()
    }

    pub async fn run(self) -> Option<String> {
        // Both ANSI decoding and access to the system clipboard may block.
        let prepared = tokio::task::spawn_blocking(move || {
            let text = self.text();
            if Self::fits_clipboard(&text) {
                arboard::Clipboard::new()?.set_text(text)?;
                Ok::<_, arboard::Error>(None)
            } else {
                Ok(Some((self.name, text)))
            }
        })
        .await;
        let (name, text) = match prepared {
            Ok(Ok(Some(file))) => file,
            Ok(Ok(None)) => return Some(tr("已添加到粘贴板", "Copied to clipboard").into()),
            Ok(Err(_)) => {
                return Some(tr("无法写入剪贴板", "Could not write to the clipboard").into());
            }
            Err(_) => return Some(tr("导出失败", "Export failed").into()),
        };
        let file = rfd::AsyncFileDialog::new()
            .set_title(tr("导出内容", "Export content"))
            .set_file_name(name)
            .save_file()
            .await?;
        Some(match tokio::fs::write(file.path(), text).await {
            Ok(()) => tr("内容已导出", "Content exported").into(),
            Err(err) => crate::trf!("导出失败，{err}", "Export failed. {err}"),
        })
    }
}
