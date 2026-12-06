/**
 * Event: the text of a live fixture a device derived from a Channel name, as sent to
 * the Hub for enrichment, and the classifier input the decision model sees for it.
 */
import { z } from 'zod'
import { boundedText, containsLocation } from './wire'

/** Wire limits for one Event, in UTF-8 bytes. */
const EVENT_LIMITS = {
  key: 128,
  title: 300,
  side: 150,
  label: 150,
  group: 150,
} as const

/**
 * Most items accepted in one enrich request. Parsing and normalizing 250 items cost
 * about 5 ms of CPU in a cold isolate, half of the Workers Free 10 ms; 200 leaves
 * room for the model calls' request and response handling.
 */
const MAX_EVENTS_PER_REQUEST = 200

/** Event text without the client's key: never tokens, devices or history. */
export interface EventText {
  readonly title: string
  readonly home?: string
  readonly away?: string
  readonly label?: string
  /** The Channel Group; `''` when the Channel has none. */
  readonly group: string
}

/**
 * One enrich item after screening for a location. `key` is the client's correlation
 * id. A `located` item's text is dropped while parsing, so it can reach neither D1
 * nor the model.
 */
export type ScreenedEvent =
  | { readonly kind: 'event'; readonly key: string; readonly text: EventText }
  | { readonly kind: 'located'; readonly key: string }

/**
 * Parser for one enrich item. Unknown fields are rejected. Text containing `://` in
 * any field is not an error: the item parses to `located` and is answered `rejected`.
 */
const eventItemSchema = z
  .strictObject({
    key: boundedText(EVENT_LIMITS.key),
    title: boundedText(EVENT_LIMITS.title),
    home: boundedText(EVENT_LIMITS.side).optional(),
    away: boundedText(EVENT_LIMITS.side).optional(),
    label: boundedText(EVENT_LIMITS.label).optional(),
    group: boundedText(EVENT_LIMITS.group, { allowEmpty: true }),
  })
  .transform((item): ScreenedEvent => {
    // Every field, so a field added later cannot skip the screen.
    const values: readonly unknown[] = Object.values(item)
    if (values.some((value) => typeof value === 'string' && containsLocation(value))) {
      return { kind: 'located', key: item.key }
    }
    const { key, title, home, away, label, group } = item
    return {
      kind: 'event',
      key,
      text: {
        title,
        group,
        ...(home === undefined ? {} : { home }),
        ...(away === undefined ? {} : { away }),
        ...(label === undefined ? {} : { label }),
      },
    }
  })

/** Body of `POST /v1/events/enrich`: 1 to 200 items with unique keys. */
export const enrichRequestSchema = z.strictObject({
  events: z
    .array(eventItemSchema)
    .min(1)
    .max(MAX_EVENTS_PER_REQUEST)
    .superRefine((events, context) => {
      const seen = new Set<string>()
      events.forEach((event, index) => {
        if (seen.has(event.key)) {
          context.addIssue({ code: 'custom', message: 'repeats an earlier key', path: [index, 'key'] })
        }
        seen.add(event.key)
      })
    }),
})

declare const classifierInputBrand: unique symbol

/**
 * The exact `input` text sent to the decision model for an Event. The enrichment
 * cache is keyed by it, so build it only with {@link classifierInput}.
 */
export type ClassifierInput = string & { readonly [classifierInputBrand]: true }

/** Unicode NFC with every whitespace run collapsed to one space and trimmed. */
function tidy(text: string): string {
  return text.normalize('NFC').replace(/\s+/gu, ' ').trim()
}

/**
 * Builds the classifier input: the Channel Group (left out when empty), then the two
 * sides when both are present or else the title, then the label when present, one per
 * line.
 *
 * The title is left out when both sides are present because it usually repeats them
 * plus service noise. The label and group stay in because they are what separates,
 * for example, a football and an ice hockey match between the same two countries.
 * Listing text is data in this input only; it never enters the model's instructions.
 */
export function classifierInput(event: EventText): ClassifierInput {
  const lines: string[] = []
  const group = tidy(event.group)
  if (group !== '') {
    lines.push(`Channel group: ${group}`)
  }
  if (event.home !== undefined && event.away !== undefined) {
    lines.push(`Sides: ${tidy(event.home)} vs ${tidy(event.away)}`)
  } else {
    lines.push(`Listing: ${tidy(event.title)}`)
  }
  if (event.label !== undefined) {
    lines.push(`Label: ${tidy(event.label)}`)
  }
  // SAFETY: this function is the only constructor of ClassifierInput.
  return lines.join('\n') as ClassifierInput
}
