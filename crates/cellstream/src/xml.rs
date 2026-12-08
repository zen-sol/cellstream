//! What the writers of xlsx and ods share about XML 1.0 (spec §9.0).

use crate::{Error, ErrorKind, Result};

/// `true` for a character that XML 1.0 can hold: [XML 1.0] §2.2 `Char`
/// excludes U+0000–U+0008, U+000B, U+000C, U+000E–U+001F, U+FFFE and U+FFFF.
/// Surrogates never reach a `char`.
pub(crate) fn is_xml_char(c: char) -> bool {
    !matches!(c, '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}')
}

/// Checks that `text`, the value of `what`, holds only characters of XML 1.0
/// (spec §9.0: Sheet names and Document Properties).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] naming the first character XML cannot hold.
pub(crate) fn check_xml_text(what: &str, text: &str) -> Result<()> {
    match text.chars().find(|&c| !is_xml_char(c)) {
        None => Ok(()),
        Some(c) => Err(Error::new(
            ErrorKind::InvalidValue,
            format!(
                "{what} {text:?} contains U+{:04X}, which XML 1.0 cannot hold",
                u32::from(c)
            ),
        )),
    }
}

/// Appends `text` to `out` as the value of an attribute in double quotes:
/// `&`, `<`, `>` and `"` as entities, and tab, line feed and carriage return
/// as character references, which attribute-value normalization keeps
/// ([XML 1.0] §3.3.3).
pub(crate) fn push_attribute(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

/// Appends `text`, whose characters XML 1.0 can hold, to `out` as
/// character data: `&`, `<` and `>` as entities, and a carriage return as
/// `&#13;`, which end-of-line handling would otherwise turn into a line
/// feed ([XML 1.0] §2.11).
pub(crate) fn push_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_chars_follow_xml_1_0() {
        for c in [
            '\t',
            '\n',
            '\r',
            ' ',
            'a',
            '\u{D7FF}',
            '\u{E000}',
            '\u{FFFD}',
            '\u{10000}',
        ] {
            assert!(is_xml_char(c), "{c:?}");
        }
        for c in [
            '\u{0}', '\u{8}', '\u{B}', '\u{C}', '\u{E}', '\u{1F}', '\u{FFFE}', '\u{FFFF}',
        ] {
            assert!(!is_xml_char(c), "{c:?}");
        }
    }

    #[test]
    fn text_with_a_control_character_is_invalid_value() {
        check_xml_text("Sheet name", "a\tb").unwrap();
        let error = check_xml_text("Sheet name", "a\u{1}b").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("U+0001"), "{error}");
    }

    #[test]
    fn attributes_escape_markup_and_whitespace() {
        let mut out = String::new();
        push_attribute(&mut out, "a&b<c>d\"e'f\tg\nh\ri");
        assert_eq!(out, "a&amp;b&lt;c&gt;d&quot;e'f&#9;g&#10;h&#13;i");
    }

    // [XML 1.0] §2.4: `&`, `<` and `>` as entities in character data; §2.11:
    // a carriage return as a reference, tab and line feed as they are.
    #[test]
    fn text_escapes_markup_and_carriage_returns() {
        let mut out = String::from("<p>");
        push_text(&mut out, "a&b<c>d\"e'f\tg\nh\ri");
        assert_eq!(out, "<p>a&amp;b&lt;c&gt;d\"e'f\tg\nh&#13;i");
    }

    // Spec §9.0: the writers reject what XML 1.0 cannot hold with
    // `check_xml_text` first; `push_text` only escapes.
    #[test]
    fn text_passes_characters_xml_cannot_hold_unchanged() {
        let mut out = String::new();
        push_text(&mut out, "a\u{1}b\u{FFFE}");
        assert_eq!(out, "a\u{1}b\u{FFFE}");
    }
}
