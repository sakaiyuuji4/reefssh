//! The native client has one UI language. Only translate strings owned by the
//! application. Server output, paths, commands and protocol identifiers stay intact.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub enum Language {
    #[default]
    Chinese,
    English,
}

impl Language {
    pub fn from_code(code: Option<&str>) -> Self {
        match code {
            Some("en" | "en-US" | "en-GB") => Self::English,
            _ => Self::Chinese,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Chinese => "zh-CN",
            Self::English => "en",
        }
    }

    pub fn activate(self) {
        #[cfg(not(test))]
        ENGLISH.store(self == Self::English, std::sync::atomic::Ordering::Relaxed);
        #[cfg(test)]
        ENGLISH.set(self == Self::English);
    }
}

#[cfg(not(test))]
static ENGLISH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Each parallel test drives its own window or backend.
#[cfg(test)]
thread_local! {
    static ENGLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[inline]
pub fn english() -> bool {
    #[cfg(not(test))]
    {
        ENGLISH.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        ENGLISH.get()
    }
}

#[inline]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $($args:tt)*)?) => {
        if $crate::i18n::english() {
            format!($en $(, $($args)*)?)
        } else {
            format!($zh $(, $($args)*)?)
        }
    };
}
