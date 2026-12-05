//! The school-name digest: the client's cached-run-area and road-overlay cache key.
//!
//! Ported from `SchoolKey` in the Android client. The rule, and the reason it exists:
//!
//!   1. NFKC (full-width → half-width, compatibility forms folded);
//!   2. drop every whitespace character and every character in `DROPPED`;
//!   3. lowercase;
//!   4. SHA-256, lowercase hex. An empty result hashes to an empty string: no school, no key.
//!
//! The server spells one campus with and without a space and with either bracket style depending
//! on the endpoint, so step 2 is what makes those one school. **The rule is a contract**: keys on
//! disk were computed over this exact fold, so changing it orphans all of them silently. That is
//! why the tests below pin the client's own vectors rather than describing the rule in prose.
//! (The school **mod** file name uses a different key — the raw spelling's SHA-256, no fold —
//! by the mods repository's own rule; the two must not be confused.)
//!
//! Two details of the Kotlin implementation are reproduced rather than "cleaned up":
//!
//! - `Char.isWhitespace` is `java.lang.Character.isWhitespace`, which does **not** count U+00A0,
//!   U+2007 and U+202F (the non-breaking spaces) as whitespace, while Rust's `char::is_whitespace`
//!   does. NFKC already turns all three into U+0020, so the two rules agree on every real name;
//!   `is_java_whitespace` keeps them agreeing on the rest too.
//! - The full-width punctuation in `DROPPED` is unreachable after NFKC (it folds to ASCII). It is
//!   kept so the list reads as the same list the client has, and so a future change from NFKC to
//!   NFC cannot quietly start leaking `（` into a digest.

use unicode_normalization::UnicodeNormalization;

/// Characters a school name may or may not carry, all dropped before hashing.
const DROPPED: &[char] = &[
    '·', '-', '—', '–', '_', '/', '\\', '(', ')', '（', '）', '[', ']', '【', '】', '<', '>', '《',
    '》', ',', '，', '.', '。', ':', '：', ';', '；', '\'', '"', ' ',
];

/// The canonical form a digest is computed over.
pub fn normalize(school: &str) -> String {
    school
        .nfkc()
        .filter(|c| !is_java_whitespace(*c) && !DROPPED.contains(c))
        .collect::<String>()
        .to_lowercase()
}

/// Lowercase hex SHA-256 of [`normalize`]. Empty input hashes to empty output.
pub fn digest_of(school: &str) -> String {
    let normalized = normalize(school);
    if normalized.is_empty() {
        return String::new();
    }
    crate::api::crypto::sha256_hex(normalized.as_bytes())
}

/// `java.lang.Character.isWhitespace`: a Unicode space, line or paragraph separator that is not one
/// of the non-breaking spaces, plus the six control characters Java counts as whitespace.
///
/// Written out instead of delegating to `char::is_whitespace` because the two sets differ on
/// U+00A0, U+2007, U+202F (Rust: whitespace, Java: not) and on U+0085 (Rust: whitespace, Java: not).
fn is_java_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{1C}'..='\u{1F}'
    ) || (is_separator(c) && !matches!(c, '\u{A0}' | '\u{2007}' | '\u{202F}'))
}

/// Unicode categories Zs (space), Zl (line) and Zp (paragraph) separator, listed explicitly.
fn is_separator(c: char) -> bool {
    matches!(
        c,
        '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

#[cfg(test)]
mod tests {
    use super::{digest_of, normalize};

    /// The client's pinned pair: five spellings of one synthetic campus, one digest
    /// (`SchoolRoadsCatalogTest.everySpellingOfOneCampusHashesToTheSameKey`).
    const DEMO_DIGEST: &str = "ae9c70ecca7d708f0f23b53f6349336e914f1a957d9d785b8ed348a867a8992b";

    #[test]
    fn every_spelling_of_one_campus_hashes_to_the_same_key() {
        let spellings = [
            "Demo University Main Campus",
            "Demo UniversityMain Campus",
            "Demo University（Main Campus）",
            "Demo University(Main Campus)",
            " Demo University·Main Campus ",
        ];
        for spelling in spellings {
            assert_eq!(digest_of(spelling), DEMO_DIGEST, "spelling: {spelling}");
        }
    }

    #[test]
    fn normalization_drops_spacing_and_punctuation_but_keeps_the_name() {
        assert_eq!(
            normalize("Demo University Main Campus"),
            "demouniversitymaincampus"
        );
        assert_eq!(normalize("A B-C（D）E,F"), "abcdef");
        // Full-width letters and digits fold to ASCII, so a name typed either way matches.
        assert_eq!(normalize("ＡＢＣ１２３"), "abc123");
    }

    #[test]
    fn a_blank_school_has_no_key() {
        assert_eq!(digest_of(""), "");
        assert_eq!(digest_of("   "), "");
        assert_eq!(digest_of("（）-·"), "");
    }

    #[test]
    fn two_campuses_of_the_same_university_are_two_keys() {
        assert_ne!(
            digest_of("Demo University Main Campus"),
            digest_of("Demo University Other Campus")
        );
    }

    #[test]
    fn a_break_in_the_middle_of_a_name_is_dropped() {
        // The separators the server varies on, one per kind: ideographic space, hyphen, full stop.
        assert_eq!(normalize("Demo\u{3000}University"), "demouniversity");
        assert_eq!(normalize("Demo\u{A0}University"), "demouniversity");
        assert_eq!(normalize("Demo–University"), "demouniversity");
        assert_eq!(
            digest_of("Demo\u{3000}University"),
            digest_of("DemoUniversity")
        );
    }

    #[test]
    fn the_digest_is_sixty_four_lowercase_hex_characters() {
        assert_eq!(DEMO_DIGEST.len(), 64);
        assert!(DEMO_DIGEST
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(digest_of("X"), digest_of("x"));
        // SHA-256 of "x": the classic pinned value, so a swapped hash function fails here.
        assert_eq!(
            digest_of("X"),
            "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"
        );
    }
}
