/**
 * Text normalization shared by fixture identity and Follow identity: Unicode
 * compatibility decomposition, diacritics removed, lowercase, every run of
 * characters other than letters and digits collapsed to one space, trimmed.
 * Text with no letters or digits keeps its lowercase form so it never becomes empty.
 */
export function normalizeText(text: string): string {
  const normalized = text
    .normalize('NFKD')
    .replace(/\p{M}+/gu, '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim()
  return normalized === '' ? text.toLowerCase() : normalized
}
