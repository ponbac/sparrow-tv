/**
 * Shared wire primitives: bounded plain text and UTC timestamps.
 *
 * Every string the Hub accepts is plain text. Text containing `://` is treated as a
 * possible location (a Playback Source, provider URL or other source location) and
 * is never stored, logged or sent to the decision model.
 */
import { z } from 'zod'

// eslint-disable-next-line no-control-regex -- rejecting control characters is the point.
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/
/** Returns whether `text` looks like it carries a location (`://`). */
export function containsLocation(text: string): boolean {
  return text.includes('://')
}

const utf8 = new TextEncoder()

/**
 * Trimmed, non-empty text of at most `maxBytes` UTF-8 bytes with no control
 * characters. It may still contain a location; callers that use this directly must
 * check {@link containsLocation} themselves.
 */
export function boundedText(maxBytes: number) {
  return z
    .string()
    .min(1)
    // Every UTF-16 code unit is at least one UTF-8 byte: a cheap bound before encoding.
    .max(maxBytes)
    .refine((value) => utf8.encode(value).byteLength <= maxBytes, `must be at most ${maxBytes} UTF-8 bytes`)
    .refine((value) => value.trim() === value, 'must not start or end with whitespace')
    .refine((value) => !CONTROL_CHARACTERS.test(value), 'must not contain control characters')
}

/** {@link boundedText} that is also rejected when it contains `://`. */
export function plainText(maxBytes: number) {
  return boundedText(maxBytes).refine(
    (value) => !containsLocation(value),
    'must not contain a URL or other location (://)',
  )
}

const RFC3339_UTC = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?Z$/

/**
 * An RFC 3339 timestamp in UTC (`Z` suffix), normalized to the millisecond form
 * `YYYY-MM-DDTHH:MM:SS.sssZ` so stored timestamps order lexicographically.
 */
export const utcTimestamp = z
  .string()
  .regex(RFC3339_UTC, 'must be an RFC 3339 timestamp in UTC, for example 2026-12-05T19:40:00Z')
  .transform((value, context) => {
    const millis = Date.parse(value)
    const canonical = Number.isNaN(millis) ? undefined : new Date(millis).toISOString()
    // Date.parse rolls over impossible dates (Feb 30); compare the date-time prefix to reject them.
    if (canonical === undefined || canonical.slice(0, 19) !== value.slice(0, 19)) {
      context.issues.push({ code: 'custom', message: 'is not a valid date-time', input: value })
      return z.NEVER
    }
    return canonical
  })

/** A UTC timestamp in the canonical millisecond form produced by {@link utcTimestamp}. */
export type UtcTimestamp = z.output<typeof utcTimestamp>
