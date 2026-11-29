use blake3::Hasher;
use unicode_normalization::UnicodeNormalization;

use crate::domain::SourceConfigurationFingerprint;

const SEED_DOMAIN: &[u8] = b"sparrow-channel-identity-seed-v1\0";
const CHANNEL_ID_DOMAIN: &[u8] = b"sparrow-channel-identifier-v1\0";

/// Computes a Channel identity seed and normalized display name from its
/// `tvg-id`, display name, and a pre-normalized Channel Group key so large
/// catalogs do not re-normalize repeated group names per Channel.
pub(crate) fn seed_and_normalized_name_with_normalized_group(
    tvg_id: &str,
    name: &str,
    normalized_group: &str,
) -> ([u8; 32], String) {
    let normalized_name = normalize_identity_field(name);
    let mut hasher = Hasher::new();
    hasher.update(SEED_DOMAIN);
    hash_identity_field(&mut hasher, tvg_id);
    hash_field(&mut hasher, normalized_name.as_bytes());
    hash_field(&mut hasher, normalized_group.as_bytes());
    (*hasher.finalize().as_bytes(), normalized_name)
}

/// Namespaces a duplicate-aware identity digest to one Source Configuration.
pub(crate) fn channel_id_digest(
    fingerprint: &SourceConfigurationFingerprint,
    seed: &[u8; 32],
    occurrence: u32,
) -> [u8; 32] {
    let mut hasher = Hasher::new();
    hasher.update(CHANNEL_ID_DOMAIN);
    hash_field(&mut hasher, fingerprint.as_bytes());
    hash_field(&mut hasher, seed);
    hash_field(&mut hasher, &occurrence.to_le_bytes());
    *hasher.finalize().as_bytes()
}

fn hash_identity_field(hasher: &mut Hasher, value: &str) {
    let normalized = normalize_identity_field(value);
    hash_field(hasher, normalized.as_bytes());
}

fn hash_field(hasher: &mut Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}

/// Returns the canonical comparison key used by identity and EPG name matching.
pub(crate) fn normalize_identity_field(value: &str) -> String {
    if value.is_ascii() {
        let mut normalized = String::with_capacity(value.len());
        let mut whitespace_pending = false;
        for byte in value.bytes() {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r') {
                whitespace_pending = !normalized.is_empty();
            } else {
                if whitespace_pending {
                    normalized.push(' ');
                    whitespace_pending = false;
                }
                normalized.push(byte.to_ascii_lowercase() as char);
            }
        }
        return normalized;
    }

    let compatibility_normalized = value.nfkc().collect::<String>();
    let mut normalized = String::with_capacity(compatibility_normalized.len());

    for (index, word) in compatibility_normalized.split_whitespace().enumerate() {
        if index != 0 {
            normalized.push(' ');
        }
        normalized.extend(word.chars().flat_map(char::to_lowercase));
    }

    normalized
}

#[cfg(test)]
mod tests {
    use super::{normalize_identity_field, seed_and_normalized_name_with_normalized_group};

    fn seed(tvg_id: &str, name: &str, group: &str) -> [u8; 32] {
        let normalized_group = normalize_identity_field(group);
        seed_and_normalized_name_with_normalized_group(tvg_id, name, &normalized_group).0
    }

    #[test]
    fn identity_fields_use_nfkc_collapsed_whitespace_and_lowercase() {
        assert_eq!(
            seed("  ＴＶ\u{a0}ONE ", "CAFÉ\tNEWS", "  WＯRLD  NEWS "),
            seed("tv one", "café news", "world news"),
        );
    }

    #[test]
    fn length_prefixes_preserve_field_boundaries() {
        assert_ne!(seed("ab", "c", ""), seed("a", "bc", ""));
    }
}
