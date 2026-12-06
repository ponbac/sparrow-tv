/**
 * Event: the text of a live fixture a device derived from a Channel name, as sent to
 * the Hub for enrichment, and the classifier input the decision model sees for it.
 */
import { z } from 'zod'
import { boundedText, containsLocation } from './wire'

/** Wire limits for one Event, in UTF-8 bytes. */
export const EVENT_LIMITS = {
  key: 128,
  title: 300,
  side: 150,
  label: 150,
  group: 150,
} as const

/**
 * Boundary parser for one Event in an enrich request. Unknown fields are rejected.
 * Text containing `://` passes this parser so the item can be answered `rejected`;
 * use {@link classifyEventItem} before touching the text.
 */
export const eventItemSchema = z.strictObject({
  key: boundedText(EVENT_LIMITS.key),
  title: boundedText(EVENT_LIMITS.title),
  home: boundedText(EVENT_LIMITS.side).optional(),
  away: boundedText(EVENT_LIMITS.side).optional(),
  label: boundedText(EVENT_LIMITS.label).optional(),
  group: boundedText(EVENT_LIMITS.group),
})

/** One structurally valid enrich item; its text may still contain a location. */
export type EventItem = z.output<typeof eventItemSchema>

/** Event text without the client's key: never tokens, devices or history. */
export interface EventText {
  readonly title: string
  readonly home?: string
  readonly away?: string
  readonly label?: string
  readonly group: string
}

/** An enrich item split into usable Event text or a rejection. `key` is the client's correlation id. */
export type ClassifiedItem =
  | { readonly kind: 'event'; readonly key: string; readonly text: EventText }
  | { readonly kind: 'rejected'; readonly key: string }

/**
 * Separates usable Events from items whose text contains a location (`://`). A
 * rejected item's text is dropped here so it can reach neither D1 nor the model.
 */
export function classifyEventItem(item: EventItem): ClassifiedItem {
  const fields = [item.key, item.title, item.home, item.away, item.label, item.group]
  if (fields.some((field) => field !== undefined && containsLocation(field))) {
    return { kind: 'rejected', key: item.key }
  }
  return {
    kind: 'event',
    key: item.key,
    text: {
      title: item.title,
      group: item.group,
      ...(item.home === undefined ? {} : { home: item.home }),
      ...(item.away === undefined ? {} : { away: item.away }),
      ...(item.label === undefined ? {} : { label: item.label }),
    },
  }
}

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
 * Builds the classifier input: the Channel Group, then the two sides when both are
 * present or else the title, then the label when present, one per line.
 *
 * The title is left out when both sides are present because it usually repeats them
 * plus service noise. The label and group stay in because they are what separates,
 * for example, a football and an ice hockey match between the same two countries.
 * Listing text is data in this input only; it never enters the model's instructions.
 */
export function classifierInput(event: EventText): ClassifierInput {
  const lines = [`Channel group: ${tidy(event.group)}`]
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
