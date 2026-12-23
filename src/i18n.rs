//! Spanish or English for everything the user reads: the window, its dialogs and the
//! failure messages. Spanish when the system language is Spanish, English otherwise, unless
//! the user picks one in "Más opciones" / "More options".

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Language choice stored in the GUI settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Language {
    Auto,
    Spanish,
    English,
}

impl Language {
    /// Applies the choice for the whole process.
    pub fn apply(self) {
        let english = match self {
            Language::Auto => !system_prefers_spanish(),
            Language::Spanish => false,
            Language::English => true,
        };
        ENGLISH.store(english, Ordering::Relaxed);
    }
}

/// True when texts should be shown in English.
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Picks the Spanish or the English text.
pub fn tr(es: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { es }
}

/// `format!` with a Spanish and an English pattern taking the same arguments.
#[macro_export]
macro_rules! trf {
    ($es:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::english() {
            format!($en $(, $arg)*)
        } else {
            format!($es $(, $arg)*)
        }
    };
}

#[cfg(windows)]
fn system_prefers_spanish() -> bool {
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: takes no arguments and only reads the user's UI language setting.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    // The primary language is the low 10 bits; 0x0A is Spanish (every country).
    lang_id & 0x3ff == 0x0a
}

#[cfg(not(windows))]
fn system_prefers_spanish() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .find(|value| !value.is_empty())
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("es"))
}

/// Tests that read or change the language take this lock, because the setting is global.
#[cfg(test)]
pub(crate) static TEST_LANGUAGE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spanish_is_the_default_and_formats_work() {
        let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Language::Spanish.apply();
        assert_eq!(tr("Hola", "Hello"), "Hola");
        let n = 3;
        assert_eq!(trf!("{n} fotos", "{n} photos"), "3 fotos");
        assert_eq!(trf!("{} fotos", "{} photos", 2), "2 fotos");
    }
}
