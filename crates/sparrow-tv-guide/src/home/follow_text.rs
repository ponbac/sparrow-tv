//! The text a Follow identity is compared on: the same normalization the
//! optional Hub applies in JavaScript, so a side or title watched here
//! compares equal to one the Hub stores.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Normalizes a side, title or Service Label for comparison.
///
/// In order: compatibility decomposition (NFKD), combining marks removed,
/// the whole string lowercased (so a word-final capital sigma becomes `ς`, as
/// in JavaScript), every run of characters that are not letters or digits
/// replaced by one space, and the ends trimmed. Text with no letter or digit
/// is only lowercased.
pub fn follow_text(text: &str) -> String {
    let stripped: String = text.nfkd().filter(|c| !is_combining_mark(*c)).collect();
    let mut normalized = String::with_capacity(stripped.len());
    let mut gap = false;
    for character in stripped.to_lowercase().chars() {
        if letter_or_digit(character) {
            if gap && !normalized.is_empty() {
                normalized.push(' ');
            }
            gap = false;
            normalized.push(character);
        } else {
            gap = true;
        }
    }
    if normalized.is_empty() {
        text.to_lowercase()
    } else {
        normalized
    }
}

/// Unicode categories L and N. After decomposition and mark removal,
/// `char::is_alphanumeric` also accepts the negative circled and squared
/// Latin letters, which are symbols (So) with the Alphabetic property.
fn letter_or_digit(character: char) -> bool {
    character.is_alphanumeric()
        && !matches!(character, '\u{1F150}'..='\u{1F169}' | '\u{1F170}'..='\u{1F189}')
}

#[cfg(test)]
mod tests {
    use super::follow_text;

    #[test]
    fn accents_case_and_spacing_do_not_matter() {
        assert_eq!(follow_text("Färjestad BK"), "farjestad bk");
        assert_eq!(follow_text("FARJESTAD  BK"), follow_text("Färjestad BK"));
        assert_eq!(follow_text("  Alpha-FC / Beta  "), "alpha fc beta");
    }

    #[test]
    fn the_whole_string_is_lowercased_like_javascript() {
        // A word-final capital sigma becomes the final form.
        assert_eq!(follow_text("ΟΔΟΣ"), "οδος");
        assert_ne!(follow_text("ΟΔΟΣ"), "οδοσ");
        // The dot of a capital I is a mark, removed before lowercasing.
        assert_eq!(follow_text("İ"), "i");
        assert_eq!(follow_text("ß"), "ß");
    }

    #[test]
    fn negative_squared_letters_are_separators() {
        assert_eq!(follow_text("a\u{1F170}b"), "a b");
        assert_eq!(follow_text("a\u{1F150}b"), "a b");
        // The plain squared letters decompose to letters.
        assert_eq!(follow_text("\u{1F130}"), "a");
    }

    #[test]
    fn symbols_alone_are_only_lowercased() {
        assert_eq!(follow_text("--"), "--");
        assert_eq!(follow_text(""), "");
    }
}
