//! Folding for names that services spell in their own ways.

use unicode_normalization::UnicodeNormalization;

/// Words in club names that tell no two clubs apart.
const GENERIC: [&str; 15] = [
    "fc", "if", "bk", "hc", "sc", "afc", "cf", "ff", "ik", "hk", "ac", "hf", "sk", "is", "sv",
];

/// Lowercase words without accents, one space apart.
pub(super) fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for character in text.nfkd() {
        match character {
            '\'' | '’' => {}
            'ø' | 'Ø' => folded.push('o'),
            'æ' | 'Æ' => folded.push_str("ae"),
            'ß' => folded.push_str("ss"),
            'ł' | 'Ł' => folded.push('l'),
            _ if character.is_ascii_alphanumeric() => folded.push(character.to_ascii_lowercase()),
            // What decomposition splits off a letter.
            _ if unicode_normalization::char::is_combining_mark(character) => {}
            _ if character.is_alphanumeric() => folded.extend(character.to_lowercase()),
            _ if folded.ends_with(' ') => {}
            _ => folded.push(' '),
        }
    }
    folded.trim().to_owned()
}

pub(super) fn is_generic(word: &str) -> bool {
    GENERIC.contains(&word)
}

/// The words that tell this name apart, or all of them if none does.
pub(super) fn significant(folded: &str) -> Vec<&str> {
    let words: Vec<_> = folded.split(' ').filter(|word| !is_generic(word)).collect();
    if words.is_empty() {
        folded.split(' ').collect()
    } else {
        words
    }
}

/// `needle` is there as whole words. Both are folded.
pub(super) fn mentions(folded: &str, needle: &str) -> bool {
    folded.match_indices(needle).any(|(at, _)| {
        let end = at + needle.len();
        (at == 0 || folded.as_bytes()[at - 1] == b' ')
            && (end == folded.len() || folded.as_bytes()[end] == b' ')
    })
}
