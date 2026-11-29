use blake3::Hasher;
use unicode_normalization::UnicodeNormalization;

use crate::domain::SourceConfigurationFingerprint;

const SEED_DOMAIN: &[u8] = b"sparrow-channel-identity-seed-v1\0";
const CHANNEL_ID_DOMAIN: &[u8] = b"sparrow-channel-identifier-v1\0";

/// Builds the playback-independent identity shared by recognizable entries
/// alongside the normalized channel name so callers avoid normalizing twice.
pub(crate) fn seed_and_normalized_name(
    tvg_id: &str,
    name: &str,
    group: &str,
) -> ([u8; 32], String) {
    let normalized_name = normalize_identity_field(name);
    let mut hasher = Hasher::new();
    hasher.update(SEED_DOMAIN);
    hash_identity_field(&mut hasher, tvg_id);
    hash_field(&mut hasher, normalized_name.as_bytes());
    hash_identity_field(&mut hasher, group);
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
    use super::seed_and_normalized_name;

    fn seed(tvg_id: &str, name: &str, group: &str) -> [u8; 32] {
        seed_and_normalized_name(tvg_id, name, group).0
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
