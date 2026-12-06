/**
 * Watch History: records of what the owner watched, appended idempotently by
 * client-generated id and read back in server insertion order through an opaque
 * cursor, so a record uploaded late is still read by a device whose cursor is ahead.
 */
import { z } from 'zod'
import { SPORT_IDS } from './sport'
import { plainText, utcTimestamp } from './wire'

/** Wire limits for Watch History; text limits are UTF-8 bytes. */
export const HISTORY_LIMITS = {
  recordsPerPost: 100,
  defaultPage: 100,
  maxPage: 500,
  channelName: 300,
  group: 150,
  title: 300,
  side: 150,
  label: 150,
} as const

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

/** What was on: Event text a later device can match against its own Events and Follows. */
const subjectSchema = z.strictObject({
  title: plainText(HISTORY_LIMITS.title),
  home: plainText(HISTORY_LIMITS.side).optional(),
  away: plainText(HISTORY_LIMITS.side).optional(),
  label: plainText(HISTORY_LIMITS.label).optional(),
  sport: z.enum(SPORT_IDS).optional(),
  startsAt: utcTimestamp.optional(),
})

/** The subject of a watch record after parsing. */
export type Subject = z.output<typeof subjectSchema>

/**
 * One watch record. `id` is a client-generated UUID, stored lowercase.
 * `watchedSeconds` is confirmed playing time and fits within the span.
 */
const watchRecordSchema = z
  .strictObject({
    id: z
      .string()
      .transform((value) => value.toLowerCase())
      .pipe(z.string().regex(UUID, 'must be a UUID')),
    deviceId: z
      .string()
      .regex(/^[A-Za-z0-9._:-]{1,64}$/, 'must be 1 to 64 of A-Z a-z 0-9 . _ : -'),
    startedAt: utcTimestamp,
    endedAt: utcTimestamp,
    watchedSeconds: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER),
    channelName: plainText(HISTORY_LIMITS.channelName),
    // Sparrow's "no Channel Group" is the exact empty string.
    group: plainText(HISTORY_LIMITS.group, { allowEmpty: true }),
    subject: subjectSchema.optional(),
  })
  .refine((record) => record.endedAt >= record.startedAt, {
    error: 'must not be before startedAt',
    path: ['endedAt'],
  })
  .refine(
    (record) =>
      record.watchedSeconds <=
      Math.ceil((Date.parse(record.endedAt) - Date.parse(record.startedAt)) / 1000),
    { error: 'must not exceed the time from startedAt to endedAt', path: ['watchedSeconds'] },
  )

/** One watch record after parsing. */
export type WatchRecord = z.output<typeof watchRecordSchema>

/** Body of `POST /v1/history`. */
export const postHistorySchema = z.strictObject({
  records: z.array(watchRecordSchema).min(1).max(HISTORY_LIMITS.recordsPerPost),
})

declare const cursorBrand: unique symbol

/**
 * A position in Watch History: every record at or before it has been read. Either
 * {@link HISTORY_START} or the `seq` of a stored record.
 */
export type HistoryCursor = number & { readonly [cursorBrand]: true }

const CURSOR_PREFIX = 'h1.'

/** The position before the first record. */
// SAFETY: 0 precedes every AUTOINCREMENT sequence number.
export const HISTORY_START = 0 as HistoryCursor

/** Encodes a cursor as opaque base64url text. */
export function encodeCursor(cursor: HistoryCursor): string {
  return btoa(`${CURSOR_PREFIX}${cursor}`).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

/** Decodes a cursor produced by {@link encodeCursor}; `undefined` for anything else. */
export function decodeCursor(text: string): HistoryCursor | undefined {
  if (!/^[A-Za-z0-9_-]{1,32}$/.test(text)) {
    return undefined
  }
  let decoded: string
  try {
    decoded = atob(text.replace(/-/g, '+').replace(/_/g, '/'))
  } catch {
    return undefined
  }
  const digits = decoded.startsWith(CURSOR_PREFIX) ? decoded.slice(CURSOR_PREFIX.length) : ''
  if (!/^(0|[1-9]\d{0,15})$/.test(digits)) {
    return undefined
  }
  const value = Number(digits)
  // SAFETY: a non-negative safe integer is a valid position.
  return Number.isSafeInteger(value) ? (value as HistoryCursor) : undefined
}

/** One page of Watch History. `cursor` is where the next read starts. */
export interface HistoryPage {
  readonly records: readonly WatchRecord[]
  readonly cursor: HistoryCursor
  readonly hasMore: boolean
}

/** What happened to one posted record, with the record as stored. */
export interface AppendResult {
  /** `duplicate` means the id was already stored; the stored record is unchanged. */
  readonly status: 'inserted' | 'duplicate'
  readonly record: WatchRecord
}

/** A stored row, parsed for shape and closed sets only, never with the wire limits. */
const rowSchema = z.object({
  seq: z.number().int().min(1),
  id: z.string(),
  device_id: z.string(),
  started_at: z.string(),
  ended_at: z.string(),
  watched_seconds: z.number().int().min(0),
  channel_name: z.string(),
  group_name: z.string(),
  subject_title: z.string().nullable(),
  subject_home: z.string().nullable(),
  subject_away: z.string().nullable(),
  subject_label: z.string().nullable(),
  subject_sport: z.enum(SPORT_IDS).nullable(),
  subject_starts_at: z.string().nullable(),
})

type Row = z.output<typeof rowSchema>

const COLUMNS = `seq, id, device_id, started_at, ended_at, watched_seconds, channel_name, group_name,
  subject_title, subject_home, subject_away, subject_label, subject_sport, subject_starts_at`

function recordOf(row: Row): WatchRecord {
  const subject = subjectOf(row)
  return {
    id: row.id,
    deviceId: row.device_id,
    startedAt: row.started_at,
    endedAt: row.ended_at,
    watchedSeconds: row.watched_seconds,
    channelName: row.channel_name,
    group: row.group_name,
    ...(subject === undefined ? {} : { subject }),
  }
}

function subjectOf(row: Row): Subject | undefined {
  if (row.subject_title === null) {
    return undefined
  }
  return {
    title: row.subject_title,
    ...(row.subject_home === null ? {} : { home: row.subject_home }),
    ...(row.subject_away === null ? {} : { away: row.subject_away }),
    ...(row.subject_label === null ? {} : { label: row.subject_label }),
    ...(row.subject_sport === null ? {} : { sport: row.subject_sport }),
    ...(row.subject_starts_at === null ? {} : { startsAt: row.subject_starts_at }),
  }
}

/**
 * Appends records atomically and returns, per posted record in order, whether it was
 * inserted and the record as stored. Stored records are immutable: a posted record
 * whose id is already stored changes nothing.
 */
export async function appendHistory(db: D1Database, records: readonly WatchRecord[]): Promise<AppendResult[]> {
  const insert = db.prepare(
    `INSERT INTO watch_history
       (id, device_id, started_at, ended_at, watched_seconds, channel_name, group_name,
        subject_title, subject_home, subject_away, subject_label, subject_sport, subject_starts_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
     ON CONFLICT (id) DO NOTHING`,
  )
  const read = db
    .prepare(`SELECT ${COLUMNS} FROM watch_history WHERE id IN (SELECT value FROM json_each(?1))`)
    .bind(JSON.stringify(records.map((record) => record.id)))
  const results = await db.batch([
    ...records.map((record) =>
      insert.bind(
        record.id,
        record.deviceId,
        record.startedAt,
        record.endedAt,
        record.watchedSeconds,
        record.channelName,
        record.group,
        record.subject?.title ?? null,
        record.subject?.home ?? null,
        record.subject?.away ?? null,
        record.subject?.label ?? null,
        record.subject?.sport ?? null,
        record.subject?.startsAt ?? null,
      ),
    ),
    read,
  ])
  const stored = new Map(
    (results.at(-1)?.results ?? []).map((raw) => {
      const record = recordOf(rowSchema.parse(raw))
      return [record.id, record] as const
    }),
  )
  return records.map((record, index) => {
    const current = stored.get(record.id)
    if (current === undefined) {
      throw new Error('a posted watch record was not stored')
    }
    return { status: results[index]?.meta.changes === 1 ? 'inserted' : 'duplicate', record: current }
  })
}

/**
 * Reads up to `limit` records after `after`, in insertion order. `undefined` when
 * `after` is not a position in this database, such as a cursor kept across a reset:
 * answering it with empty pages would make the device silently miss new records.
 */
export async function readHistory(
  db: D1Database,
  after: HistoryCursor,
  limit: number,
): Promise<HistoryPage | undefined> {
  const [known, page] = await db.batch<Record<string, unknown>>([
    db.prepare('SELECT ?1 = 0 OR EXISTS (SELECT 1 FROM watch_history WHERE seq = ?1) AS known').bind(after),
    db
      .prepare(`SELECT ${COLUMNS} FROM watch_history WHERE seq > ?1 ORDER BY seq LIMIT ?2`)
      .bind(after, limit + 1),
  ])
  if (known?.results[0]?.['known'] !== 1) {
    return undefined
  }
  const rows = (page?.results ?? []).map((raw) => rowSchema.parse(raw))
  const visible = rows.slice(0, limit)
  const last = visible.at(-1)
  return {
    records: visible.map(recordOf),
    // SAFETY: `seq` is a stored AUTOINCREMENT position.
    cursor: last === undefined ? after : (last.seq as HistoryCursor),
    hasMore: rows.length > limit,
  }
}
