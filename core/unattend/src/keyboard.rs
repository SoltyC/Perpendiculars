// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The Mac's keyboard layout as Windows' input locale, so that Windows
//! types what the keys say from the first sign-in.
//!
//! Keys reach Windows by position (see `perp_engine_api::keys`), and
//! Windows applies its own layout: it has to be the one printed on the
//! Mac's keys. The Mac's region (`AppleLocale`) is a poor guide: an
//! English Mac in Zürich has a Swiss German keyboard.
//!
//! Windows has no Mac layouts, so a few keys differ even with the right
//! one (on British, `@` and `"` swap places, as on any PC).

/// Windows' input locale (`LANGID:KLID`, as autounattend.xml's
/// `InputLocale` takes it) for a macOS keyboard layout's input source id,
/// such as `com.apple.keylayout.British`. `None` for input methods and
/// layouts without a clear Windows match: the caller keeps the language's
/// default.
pub fn windows_input_locale(input_source_id: &str) -> Option<&'static str> {
    let name = input_source_id.strip_prefix("com.apple.keylayout.")?;
    // Apple writes some with spaces or hyphens ("Swiss German",
    // "Spanish-ISO"): compare without them.
    let key: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    LAYOUTS
        .iter()
        .find(|(names, _)| names.contains(&key.as_str()))
        .map(|&(_, locale)| locale)
}

/// macOS layout names (lower case, letters and digits only) → Windows.
const LAYOUTS: &[(&[&str], &str)] = &[
    (&["us", "abc", "usextended", "abcextended"], "0409:00000409"),
    (&["usinternationalpc"], "0409:00020409"),
    (&["dvorak", "dvorakqwertycmd"], "0409:00010409"),
    (&["british", "britishpc"], "0809:00000809"),
    (&["australian"], "0c09:00000409"),
    (&["canadian"], "1009:00000409"),
    (&["irish"], "1809:00001809"),
    (&["german", "germandin2137"], "0407:00000407"),
    (&["austrian"], "0c07:00000407"),
    (&["swissgerman"], "0807:00000807"),
    (&["swissfrench"], "100c:0000100c"),
    (&["french", "frenchpc", "frenchnumerical"], "040c:0000040c"),
    (&["belgian"], "080c:0000080c"),
    // Dutch Macs are QWERTY: the Netherlands types on US-International.
    (&["dutch"], "0413:00020409"),
    (&["spanish", "spanishiso"], "0c0a:0000040a"),
    (&["latinamerican"], "080a:0000080a"),
    (&["italian", "italianpro"], "0410:00000410"),
    (&["portuguese"], "0816:00000816"),
    (&["brazilianabnt2"], "0416:00010416"),
    (&["danish"], "0406:00000406"),
    (&["swedish", "swedishpro"], "041d:0000041d"),
    (&["norwegian"], "0414:00000414"),
    (&["finnish"], "040b:0000040b"),
    (&["icelandic"], "040f:0000040f"),
    (&["polishpro"], "0415:00000415"),
    (&["czech"], "0405:00000405"),
    (&["czechqwerty"], "0405:00010405"),
    (&["hungarian"], "040e:0000040e"),
    (&["russian", "russianwin"], "0419:00000419"),
    (&["ukrainian", "ukrainianpc"], "0422:00000422"),
    (&["turkishqwerty", "turkishqwertypc"], "041f:0000041f"),
    (&["turkish"], "041f:0001041f"),
    (&["greek"], "0408:00000408"),
    (&["hebrew"], "040d:0000040d"),
];

/// Languages typed through an input method (Japanese, Chinese, Korean):
/// their Mac keyboard layout is the Latin one under the input method, so
/// the language's own Windows default (with its IME) is the better guess.
pub fn uses_input_method(language_tag: &str) -> bool {
    let lang = language_tag.split(['-', '_']).next().unwrap_or("");
    matches!(lang.to_ascii_lowercase().as_str(), "ja" | "zh" | "ko")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_mac_layouts() {
        let w = windows_input_locale;
        assert_eq!(w("com.apple.keylayout.British"), Some("0809:00000809"));
        assert_eq!(w("com.apple.keylayout.British-PC"), Some("0809:00000809"));
        assert_eq!(w("com.apple.keylayout.Swiss German"), Some("0807:00000807"));
        assert_eq!(w("com.apple.keylayout.SwissGerman"), Some("0807:00000807"));
        assert_eq!(w("com.apple.keylayout.Spanish-ISO"), Some("0c0a:0000040a"));
        assert_eq!(w("com.apple.keylayout.ABC"), Some("0409:00000409"));
        assert_eq!(w("com.apple.keylayout.US"), Some("0409:00000409"));
        assert_eq!(w("com.apple.keylayout.Australian"), Some("0c09:00000409"));
        assert_eq!(w("com.apple.keylayout.German"), Some("0407:00000407"));
        // Not a layout, or one without a clear match.
        assert_eq!(
            w("com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"),
            None
        );
        assert_eq!(w("com.apple.keylayout.Colemak"), None);
        assert_eq!(w(""), None);
        // Every entry is LANGID:KLID.
        for (names, locale) in LAYOUTS {
            let (lang, klid) = locale.split_once(':').unwrap();
            assert_eq!((lang.len(), klid.len()), (4, 8), "{names:?}");
            assert!(
                locale
                    .replace(':', "")
                    .chars()
                    .all(|c| c.is_ascii_hexdigit())
            );
        }
    }

    #[test]
    fn input_method_languages() {
        assert!(uses_input_method("ja-JP"));
        assert!(uses_input_method("zh-Hans-CN"));
        assert!(uses_input_method("ko_KR"));
        assert!(!uses_input_method("en-GB"));
        assert!(!uses_input_method("de-CH"));
    }
}
