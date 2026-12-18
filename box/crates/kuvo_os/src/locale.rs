//! The languages and paper this computer is set to, read from its own settings. A box needs no app
//! for it. What the computer doesn't say, or says in a way that can't be read, is left out.

use crate::platform::Environment;
use std::{collections::HashMap, ffi::OsStr, fs, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paper {
    #[default]
    A4,
    Letter,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Language tags such as `pt-BR`, the preferred one first.
    pub languages: Vec<String>,
    pub paper: Option<Paper>,
}

/// This computer's settings, as they are now.
pub fn current() -> Facts {
    sys::read()
}

/// The territories that print on US Letter (CLDR's `paperSize`); the others use A4.
const LETTER: [&str; 14] = [
    "BZ", "CA", "CL", "CO", "CR", "GT", "MX", "NI", "PA", "PH", "PR", "SV", "US", "VE",
];

fn paper_of(territory: &str) -> Paper {
    if LETTER.iter().any(|one| one.eq_ignore_ascii_case(territory)) {
        Paper::Letter
    } else {
        Paper::A4
    }
}

/// `name` as a language tag: `en_US.UTF-8` is `en-US`. `None` for `C`, `POSIX` and anything
/// that isn't a language.
fn tag(name: &str) -> Option<String> {
    let name = name.trim().split(['.', '@']).next()?.replace('_', "-");
    let mut parts = name.split('-');
    let language = parts.next()?;
    let valid = (2..=8).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_alphabetic())
        && !language.eq_ignore_ascii_case("POSIX")
        && parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        && name.len() <= 35;
    valid.then_some(name)
}

fn territory(tag: &str) -> Option<&str> {
    tag.split('-')
        .skip(1)
        // A single letter starts the tag's extensions.
        .take_while(|part| part.len() > 1)
        .find(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()))
}

fn tags(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut found = Vec::new();
    for tag in names.into_iter().filter_map(|name| tag(&name)) {
        if !found.contains(&tag) {
            found.push(tag);
        }
    }
    found
}

/// Linux's settings: the locale variables, then, for what they don't say (cron starts a box
/// without them), the files in `etc` the system keeps them in.
pub fn from_variables(env: &Environment, etc: &Path) -> Facts {
    let mut facts = said_by(|name| env.get(OsStr::new(name))?.to_str().map(str::to_owned));
    for file in ["locale.conf", "default/locale"] {
        if !facts.languages.is_empty() && facts.paper.is_some() {
            break;
        }
        let kept = fs::read_to_string(etc.join(file)).unwrap_or_default();
        let kept: HashMap<_, _> = kept
            .lines()
            .filter_map(|line| line.trim().split_once('='))
            .map(|(name, value)| (name, value.trim_matches(['"', '\''])))
            .collect();
        let more = said_by(|name| kept.get(name).map(|value| (*value).to_owned()));
        if facts.languages.is_empty() {
            facts.languages = more.languages;
        }
        facts.paper = facts.paper.or(more.paper);
    }
    facts
}

fn said_by(value: impl Fn(&str) -> Option<String>) -> Facts {
    let spoken = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| tag(&value(name)?));
    let languages = match spoken {
        // `LANGUAGE` is a list in order, which counts only beside a real locale.
        Some(spoken) => tags(
            value("LANGUAGE")
                .unwrap_or_default()
                .split(':')
                .map(str::to_owned)
                .chain([spoken]),
        ),
        None => Vec::new(),
    };
    let paper = ["LC_ALL", "LC_PAPER", "LANG"]
        .into_iter()
        .find_map(|name| territory(&tag(&value(name)?)?).map(paper_of));
    Facts { languages, paper }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod sys {
    use super::*;

    pub(super) fn read() -> Facts {
        from_variables(&std::env::vars_os().collect(), Path::new("/etc"))
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use std::ffi::{CStr, c_char, c_void};

    type Ref = *const c_void;
    const UTF8: u32 = 0x08000100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> Ref;
        fn CFLocaleCopyCurrent() -> Ref;
        fn CFLocaleGetValue(locale: Ref, key: Ref) -> Ref;
        fn CFArrayGetCount(array: Ref) -> isize;
        fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
        fn CFStringGetCString(string: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: Ref);
        static kCFLocaleCountryCode: Ref;
    }

    struct Owned(Ref);
    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: made only from a non-null object a Copy function handed over.
            unsafe { CFRelease(self.0) };
        }
    }
    fn owned(object: Ref) -> Option<Owned> {
        (!object.is_null()).then(|| Owned(object))
    }

    /// `string` is null or a live CFString.
    fn text(string: Ref) -> Option<String> {
        if string.is_null() {
            return None;
        }
        let mut buffer = [0 as c_char; 128];
        // SAFETY: the string is live and the buffer is as long as it says; on success it holds a
        // string with its closing zero.
        unsafe {
            (CFStringGetCString(string, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) != 0)
                .then(|| {
                    CStr::from_ptr(buffer.as_ptr())
                        .to_string_lossy()
                        .into_owned()
                })
        }
    }

    /// Language & Region's preferred languages and region.
    pub(super) fn read() -> Facts {
        // SAFETY: takes nothing; the array is ours to release.
        let preferred = owned(unsafe { CFLocaleCopyPreferredLanguages() });
        let languages = preferred.map_or_else(Vec::new, |list| {
            // SAFETY: the array is live.
            let count = unsafe { CFArrayGetCount(list.0) };
            tags((0..count).filter_map(|index| {
                // SAFETY: within the live array's count; it holds CFStrings.
                let name = unsafe { CFArrayGetValueAtIndex(list.0, index) };
                text(name)
            }))
        });
        // SAFETY: takes nothing; the locale is ours to release.
        let locale = owned(unsafe { CFLocaleCopyCurrent() });
        let paper = locale
            .and_then(|locale| {
                // SAFETY: a live locale and the system's own key; the CFString (or null) lives as
                // long as the locale.
                let country = unsafe { CFLocaleGetValue(locale.0, kCFLocaleCountryCode) };
                text(country)
            })
            .filter(|country| !country.is_empty())
            .map(|country| paper_of(&country));
        Facts { languages, paper }
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Globalization::{
        GetLocaleInfoEx, GetUserDefaultLocaleName, GetUserPreferredUILanguages, LOCALE_IPAPERSIZE,
        LOCALE_RETURN_NUMBER, MUI_LANGUAGE_NAME,
    };

    fn preferred() -> Vec<String> {
        let (mut count, mut length) = (0, 0);
        // SAFETY: with no buffer it only writes the length it needs.
        let asked = unsafe {
            GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, null_mut(), &mut length)
        };
        if asked == 0 || length == 0 {
            return Vec::new();
        }
        let mut names = vec![0u16; length as usize];
        // SAFETY: the buffer is as long as `length` says.
        let read = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                names.as_mut_ptr(),
                &mut length,
            )
        };
        if read == 0 {
            return Vec::new();
        }
        tags(names.split(|unit| *unit == 0).map(String::from_utf16_lossy))
    }

    /// The display languages in order (else the regional format's), and the format's paper.
    pub(super) fn read() -> Facts {
        let mut languages = preferred();
        if languages.is_empty() {
            // LOCALE_NAME_MAX_LENGTH.
            let mut name = [0u16; 85];
            // SAFETY: the buffer is as long as it says.
            let length = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
            let written = usize::try_from(length).unwrap_or(0).saturating_sub(1);
            languages = tags([String::from_utf16_lossy(&name[..written])]);
        }
        let mut size = 0u32;
        // SAFETY: a null name is the user's own locale, and a number fills the two units of `size`.
        let read = unsafe {
            GetLocaleInfoEx(
                null(),
                LOCALE_IPAPERSIZE | LOCALE_RETURN_NUMBER,
                (&raw mut size).cast(),
                2,
            )
        };
        // Windows names four: US Letter, US Legal, A3 and A4.
        let paper = match size {
            1 | 5 if read != 0 => Some(Paper::Letter),
            8 | 9 if read != 0 => Some(Paper::A4),
            _ => None,
        };
        Facts { languages, paper }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a Linux computer with these variables and files in its `/etc` says.
    fn facts(variables: &[(&str, &str)], files: &[(&str, &str)]) -> (Vec<String>, Option<Paper>) {
        let etc = tempfile::tempdir().unwrap();
        fs::create_dir(etc.path().join("default")).unwrap();
        for (name, text) in files {
            fs::write(etc.path().join(name), text).unwrap();
        }
        let env = variables
            .iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        let facts = from_variables(&env, etc.path());
        (facts.languages, facts.paper)
    }

    #[test]
    fn languages_keep_the_persons_order() {
        let (languages, paper) = facts(
            &[
                ("LANG", "en_US.UTF-8"),
                ("LANGUAGE", "pt_BR:pt:en_US"),
                ("LC_PAPER", "pt_BR.UTF-8"),
            ],
            &[],
        );
        assert_eq!(languages, ["pt-BR", "pt", "en-US"]);
        assert_eq!(paper, Some(Paper::A4));
        // The messages' language comes before LANG's, and LC_ALL before both.
        let both = [("LANG", "en_US.UTF-8"), ("LC_MESSAGES", "de_AT.UTF-8@euro")];
        assert_eq!(
            facts(&both, &[]),
            (vec!["de-AT".into()], Some(Paper::Letter))
        );
        let all = [both[0], both[1], ("LC_ALL", "fr_FR")];
        assert_eq!(facts(&all, &[]), (vec!["fr-FR".into()], Some(Paper::A4)));
    }

    #[test]
    fn a_computer_started_without_variables_uses_what_the_system_keeps() {
        let kept = "# written at install\nLANG=\"en_CA.UTF-8\"\nLANGUAGE='fr_CA:en_CA'\n";
        for file in ["locale.conf", "default/locale"] {
            let expected = (
                vec!["fr-CA".to_owned(), "en-CA".into()],
                Some(Paper::Letter),
            );
            assert_eq!(facts(&[], &[(file, kept)]), expected, "{file}");
            assert_eq!(
                facts(&[("LANG", "C.UTF-8")], &[(file, kept)]),
                expected,
                "{file}"
            );
        }
        // What was set for the box itself comes first.
        assert_eq!(
            facts(&[("LANG", "ja_JP.UTF-8")], &[("locale.conf", kept)]),
            (vec!["ja-JP".into()], Some(Paper::A4))
        );
    }

    #[test]
    fn missing_or_malformed_settings_say_nothing() {
        for bad in [
            "", "C", "C.UTF-8", "POSIX", "e", "en US", "en_US;rm", "--lang", "_US", "en__US",
            "ünï_US",
        ] {
            let file = format!("LANG={bad}\n");
            assert_eq!(
                facts(
                    &[("LANG", bad), ("LANGUAGE", "de")],
                    &[("locale.conf", &file)]
                ),
                (Vec::new(), None),
                "{bad:?}"
            );
        }
        assert_eq!(
            facts(&[], &[("locale.conf", "not a setting\n\0=\n")]),
            (Vec::new(), None)
        );
        // A bad entry in the list costs only itself, and a language alone names no paper.
        assert_eq!(
            facts(&[("LANG", "eo"), ("LANGUAGE", "sv_SE:,,:eo")], &[]),
            (vec!["sv-SE".into(), "eo".into()], None)
        );
    }

    #[test]
    fn letter_is_for_the_territories_that_use_it() {
        let paper = |locale: &str| facts(&[("LANG", locale)], &[]).1;
        for letter in [
            "en_US.UTF-8",
            "fr_CA",
            "es_MX",
            "en_PH",
            "es-Latn-CO",
            "en_us",
        ] {
            assert_eq!(paper(letter), Some(Paper::Letter), "{letter}");
        }
        for a4 in [
            "en_GB.UTF-8",
            "de_DE",
            "ja_JP",
            "pt_BR",
            "zh-Hant-TW",
            "en-GB-u-rg-us",
        ] {
            assert_eq!(paper(a4), Some(Paper::A4), "{a4}");
        }
    }
}
