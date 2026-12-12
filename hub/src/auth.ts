/**
 * Device token authentication. The Hub stores only SHA-256 digests of accepted
 * tokens; a presented token is hashed and compared to every digest in constant time.
 * Tokens never leave this module and are never logged. The Hub serves one owner, so a
 * digest carries no account or device name.
 */

declare const tokenDigestBrand: unique symbol

/** A 32-byte SHA-256 digest of an accepted device token. */
export type TokenDigest = Uint8Array & { readonly [tokenDigestBrand]: true }

const DIGEST_HEX = /^[0-9a-f]{64}$/
const BEARER = /^Bearer ([\x21-\x7e]{1,512})$/i

/**
 * Parses comma-separated lowercase SHA-256 hex digests. Returns `undefined` unless
 * every entry is a digest and there is at least one.
 */
export function parseTokenDigests(raw: string): readonly TokenDigest[] | undefined {
  const entries = raw.split(',').map((entry) => entry.trim()).filter((entry) => entry !== '')
  if (entries.length === 0 || !entries.every((entry) => DIGEST_HEX.test(entry))) {
    return undefined
  }
  return entries.map((entry) => {
    const bytes = new Uint8Array(32)
    for (let index = 0; index < 32; index += 1) {
      bytes[index] = Number.parseInt(entry.slice(index * 2, index * 2 + 2), 16)
    }
    // SAFETY: 32 bytes decoded from a validated 64-character hex digest.
    return bytes as TokenDigest
  })
}

/**
 * Returns whether the `Authorization` header carries a Bearer token whose SHA-256
 * digest is accepted. Every digest is compared, without early exit.
 */
export async function isAuthorized(
  authorization: string | null,
  accepted: readonly TokenDigest[],
): Promise<boolean> {
  const token = authorization === null ? undefined : BEARER.exec(authorization)?.[1]
  if (token === undefined) {
    return false
  }
  const presented = new Uint8Array(
    await crypto.subtle.digest('SHA-256', new TextEncoder().encode(token)),
  )
  let matched = false
  for (const digest of accepted) {
    matched = crypto.subtle.timingSafeEqual(presented, digest) || matched
  }
  return matched
}
