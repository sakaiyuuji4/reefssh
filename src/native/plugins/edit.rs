use super::*;
use crate::native::files::Editor as TextEditor;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SAVE: AtomicU64 = AtomicU64::new(1);

pub(super) struct Draft {
    pub index: usize,
    pub editor: TextEditor,
    request: u64,
}

impl Board {
    pub(super) fn begin_edit(&mut self, view: &View, index: usize) -> Option<Value> {
        let item = self.rows.get(self.selected)?;
        let path = remote_path(item, "name")?;
        let source = item[&view.reader].as_str()?;
        let text = source.get(self.blocks.get(index)?.editable_range())?;
        if !TextEditor::fits(text, 0) {
            return Some(toast(tr("模块过大，无法编辑", "Block too large to edit")));
        }
        self.draft = Some(Draft {
            index,
            editor: TextEditor::from_text(
                path,
                crate::files::version(path, source.as_bytes()),
                text,
            ),
            request: 0,
        });
        self.error.clear();
        self.notice.clear();
        None
    }

    pub(super) fn edit_event(&mut self, view: &View, event: Event) -> Option<Value> {
        let draft = self.draft.as_mut()?;
        let ed = &mut draft.editor;
        match event {
            Event::EditText(action) => return ed.apply(action, &mut self.error),
            Event::CompareBlock => return ed.compare(true),
            Event::TextPage(page) => {
                if let Some(diff) = &mut ed.comparison {
                    diff.set_page(page);
                }
            }
            Event::Cancel if !ed.pending => {
                if ed.changed && !ed.discard {
                    ed.discard = true;
                } else {
                    self.draft = None;
                    self.error.clear();
                }
            }
            Event::SaveBlock if ed.changed && !ed.pending && !ed.blocked => {
                let source = self.rows.get(self.selected)?[&view.reader].as_str()?;
                let block = self.blocks.get(draft.index)?;
                let Some(text) = blocks::edited(source, block, &ed.content.text()) else {
                    self.error = tr(
                        "请保留当前模块的结构，检查括号和分号",
                        "Keep the block structure and check braces and semicolons.",
                    )
                    .into();
                    return None;
                };
                if text == source {
                    self.draft = None;
                    self.error.clear();
                    return None;
                }
                ed.discard = false;
                ed.pending = true;
                self.error.clear();
                draft.request = NEXT_SAVE.fetch_add(1, Ordering::Relaxed);
                let mut cmd = json!({"op":"save", "path":ed.path, "token":ed.token,
                    "blockEdit":draft.request, "asCopy":ed.as_copy});
                cmd["text"] = Value::String(text);
                return Some(cmd);
            }
            _ => {}
        }
        None
    }

    pub(super) fn finish_edit(&mut self, m: &Value) {
        let Some(draft) = &mut self.draft else { return };
        let ed = &mut draft.editor;
        if !ed.pending || m["blockEdit"] != draft.request || m["path"] != ed.path {
            return;
        }
        match m["type"].as_str() {
            Some("fileError") => {
                ed.save_error(m);
                self.error = scalar(&m["text"]);
                return;
            }
            Some("savedCopy") if ed.as_copy => {
                self.notice = format!(
                    "{} · {}",
                    tr("已另存副本", "Saved a copy"),
                    scalar(&m["copyPath"])
                );
            }
            Some("saved") if !ed.as_copy => {
                // Refresh includes and redactions on the next visible tick. Never reload the service here.
                self.attempted = false;
                self.notice = tr(
                    "已保存，请校验后手动重载",
                    "Saved. Validate before reloading manually.",
                )
                .into();
            }
            _ => return,
        }
        self.draft = None;
    }
}
