//! Use named faces for code. cosmic-text's generic Monospace can try unrelated
//! fixed-width fonts before its Han fallbacks, even within a single word.
use iced::advanced::graphics::text::{
    cosmic_text::{Fallback, FontSystem, PlatformFallback, fontdb},
    font_system,
};
use iced::{Font, font};
use std::sync::OnceLock;
use unicode_script::Script;

struct Preferences {
    mono: &'static [&'static str],
    han: &'static [&'static str],
}

const WINDOWS: Preferences = Preferences {
    mono: &["Consolas", "Cascadia Mono", "Courier New"],
    han: &[
        "Microsoft YaHei UI",
        "Microsoft YaHei",
        "DengXian",
        "Noto Sans CJK SC",
    ],
};
const MACOS: Preferences = Preferences {
    mono: &["Menlo", "Monaco", "Courier New"],
    han: &[
        "PingFang SC",
        "Hiragino Sans GB",
        "Heiti SC",
        "Noto Sans CJK SC",
    ],
};

struct Fonts {
    ui: Font,
    bold: Font,
    mono: Font,
}

impl Preferences {
    fn select(&self, has: impl Fn(&str, fontdb::Weight) -> bool) -> Fonts {
        let regular = |names: &[&'static str]| {
            names
                .iter()
                .copied()
                .find(|name| has(name, fontdb::Weight::NORMAL))
        };
        let ui = regular(self.han).map_or(Font::DEFAULT, Font::with_name);
        let mono = regular(self.mono).map_or(Font::MONOSPACE, Font::with_name);
        // Requesting a missing weight can send the entire heading to a different family.
        let weight = match ui.family {
            font::Family::Name(name) if has(name, fontdb::Weight::SEMIBOLD) => {
                font::Weight::Semibold
            }
            font::Family::Name(name) if !has(name, fontdb::Weight::BOLD) => font::Weight::Normal,
            _ => font::Weight::Bold,
        };
        Fonts {
            ui,
            bold: Font { weight, ..ui },
            mono,
        }
    }
}

struct TextFallback {
    han: &'static [&'static str],
    common: Vec<&'static str>,
}

impl Fallback for TextFallback {
    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
        match script {
            Script::Han => self.han,
            _ => PlatformFallback.script_fallback(script, locale),
        }
    }

    fn common_fallback(&self) -> &[&'static str] {
        &self.common
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }
}

fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let prefs = if cfg!(windows) {
            WINDOWS
        } else if cfg!(target_os = "macos") {
            MACOS
        } else {
            Preferences {
                mono: &["DejaVu Sans Mono", "Liberation Mono"],
                han: &["Noto Sans CJK SC", "WenQuanYi Micro Hei"],
            }
        };
        let mut system = font_system().write().expect("write font system");
        let raw = system.raw();
        let fonts = prefs.select(|name, weight| {
            raw.db().faces().any(|face| {
                face.style == fontdb::Style::Normal
                    && face.weight == weight
                    && face.families.iter().any(|(family, _)| family == name)
            })
        });
        // Standalone punctuation like 。 is Common, not Han. Keep the platform's
        // symbol and emoji fallbacks after the matching punctuation faces.
        let mut common = prefs.han.to_vec();
        common.extend_from_slice(PlatformFallback.common_fallback());
        let fallback = TextFallback {
            han: prefs.han,
            common,
        };
        // Reuse Iced's database, including all registered icons and their IDs.
        let mut db = std::mem::take(raw.db_mut());
        if let font::Family::Name(name) = fonts.ui.family {
            db.set_sans_serif_family(name);
        }
        *raw =
            FontSystem::new_with_locale_and_db_and_fallback(raw.locale().to_owned(), db, fallback);
        fonts
    })
}

pub(super) fn ui_font() -> Font {
    fonts().ui
}

pub(super) fn bold() -> Font {
    fonts().bold
}

pub(super) fn mono_font() -> Font {
    fonts().mono
}

#[cfg(test)]
mod tests {
    use super::*;
    use fontdb::Weight;

    #[test]
    fn prefer_platform_faces_and_only_installed_weights() {
        let windows = WINDOWS.select(|_, weight| matches!(weight, Weight::NORMAL | Weight::BOLD));
        assert_eq!(windows.mono, Font::with_name("Consolas"));
        assert_eq!(windows.ui, Font::with_name("Microsoft YaHei UI"));
        assert_eq!(windows.bold.weight, font::Weight::Bold);

        let mac = MACOS.select(|_, weight| matches!(weight, Weight::NORMAL | Weight::SEMIBOLD));
        assert_eq!(mac.mono, Font::with_name("Menlo"));
        assert_eq!(mac.ui, Font::with_name("PingFang SC"));
        assert_eq!(mac.bold.weight, font::Weight::Semibold);
    }

    #[test]
    fn missing_faces_do_not_force_an_unavailable_font() {
        for (prefs, mono, han) in [
            (WINDOWS, "Cascadia Mono", "Microsoft YaHei"),
            (MACOS, "Monaco", "Hiragino Sans GB"),
        ] {
            let selected = prefs
                .select(|name, weight| weight == Weight::NORMAL && (name == han || name == mono));
            assert_eq!(selected.mono, Font::with_name(mono));
            assert_eq!(selected.ui, Font::with_name(han));
            assert_eq!(selected.bold, selected.ui);
            let empty = prefs.select(|_, _| false);
            assert_eq!(empty.ui, Font::DEFAULT);
            assert_eq!(empty.mono, Font::MONOSPACE);
        }
    }
}
