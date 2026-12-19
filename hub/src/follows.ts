/**
 * Follows: the owner's teams, phrases, Sports and Channels, kept as a set of
 * revisioned items with tombstones so concurrent edits from several devices
 * converge per item without trusting device clocks.
 */
import { z } from 'zod'
import { SPORT_IDS } from './sport'
import { plainText, utcTimestamp } from './wire'

/**
 * Wire limits for Follows; text limits are UTF-8 bytes. A post's identities bind as one
 * JSON array, and NFKD can grow text up to 11 times, so 500 Follows at the byte limits
 * make about 1.81 MB: inside D1's 2 MB string limit.
 */
const FOLLOW_LIMITS = { itemsPerPost: 500, value: 300, group: 150 } as const

const FOLLOW_STATES = ['active', 'removed'] as const
const FOLLOW_KINDS = ['team', 'phrase', 'sport', 'channel'] as const

/** Fields every Follow carries. `updatedAt` is informational; `revision` orders edits. */
interface FollowEdit {
  readonly value: string
  readonly state: (typeof FOLLOW_STATES)[number]
  readonly revision: number
  readonly updatedAt: string
}

/**
 * One Follow. `team` matches an Event side; `phrase` matches title, label or Channel
 * Group text; `sport` names a Sport id; `channel` names a Channel by its exact Channel
 * Group (`''` when it has none) and base title.
 */
export type Follow =
  | (FollowEdit & { readonly kind: 'team' | 'phrase' | 'sport' })
  | (FollowEdit & { readonly kind: 'channel'; readonly group: string })

const textValue = plainText(FOLLOW_LIMITS.value)
const edit = {
  state: z.enum(FOLLOW_STATES),
  revision: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER),
  updatedAt: utcTimestamp,
}

const followSchema = z.discriminatedUnion('kind', [
  z.strictObject({ kind: z.literal('team'), value: textValue, ...edit }),
  z.strictObject({ kind: z.literal('phrase'), value: textValue, ...edit }),
  z.strictObject({ kind: z.literal('sport'), value: z.enum(SPORT_IDS), ...edit }),
  z.strictObject({
    kind: z.literal('channel'),
    group: plainText(FOLLOW_LIMITS.group, { allowEmpty: true }),
    value: textValue,
    ...edit,
  }),
])

/** Body of `POST /v1/follows`. */
export const postFollowsSchema = z.strictObject({
  follows: z.array(followSchema).min(1).max(FOLLOW_LIMITS.itemsPerPost),
})

/**
 * Normalizes Follow text for identity: Unicode compatibility decomposition,
 * diacritics removed, lowercase, every run of characters other than letters and
 * digits collapsed to one space, trimmed. Text with no letters or digits keeps its
 * lowercase form so it never becomes empty.
 */
function normalizeText(text: string): string {
  const normalized = text
    .normalize('NFKD')
    .replace(/\p{M}+/gu, '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim()
  return normalized === '' ? text.toLowerCase() : normalized
}

/**
 * The identity of a Follow, in primary-key order: kind, Channel Group and normalized
 * value. Kinds other than `channel` have no group and use `''`; `kind` keeps that
 * apart from a channel Follow in the empty Channel Group. A Sport's value is its id.
 */
type Identity = readonly [kind: Follow['kind'], channelGroup: string, valueKey: string]

function identityOf(follow: Follow): Identity {
  return [
    follow.kind,
    follow.kind === 'channel' ? follow.group : '',
    follow.kind === 'sport' ? follow.value : normalizeText(follow.value),
  ]
}

/** The one serialization of an {@link Identity}: map keys and the bound JSON array. */
const identityText = (identity: Identity): string => JSON.stringify(identity)

/**
 * A stored row. Parsed for shape and closed sets only, never with the wire limits, so
 * tightening a wire limit later cannot make stored Follows unreadable.
 */
const rowSchema = z.object({
  kind: z.enum(FOLLOW_KINDS),
  channel_group: z.string(),
  value_key: z.string(),
  value: z.string(),
  state: z.enum(FOLLOW_STATES),
  revision: z.number().int(),
  updated_at: z.string(),
})

const COLUMNS = 'kind, channel_group, value_key, value, state, revision, updated_at'

function parseRow(raw: unknown): { readonly identity: Identity; readonly follow: Follow } {
  const row = rowSchema.parse(raw)
  const fields = { value: row.value, state: row.state, revision: row.revision, updatedAt: row.updated_at }
  return {
    identity: [row.kind, row.channel_group, row.value_key],
    follow:
      row.kind === 'channel'
        ? { kind: row.kind, group: row.channel_group, ...fields }
        : { kind: row.kind, ...fields },
  }
}

/** Every Follow, tombstones included, ordered by kind, Channel Group and normalized value. */
export async function listFollows(db: D1Database): Promise<Follow[]> {
  const { results } = await db
    .prepare(`SELECT ${COLUMNS} FROM follows ORDER BY kind, channel_group, value_key`)
    .run()
  return results.map((raw) => parseRow(raw).follow)
}

/**
 * Merges Follows atomically and returns the stored Follow for each input, in input
 * order. Per identity the higher `revision` wins; on an equal revision `removed`
 * beats `active`, then the later `updatedAt`, then the greater `value`, so every
 * device converges whatever order merges arrive in.
 */
export async function mergeFollows(db: D1Database, follows: readonly Follow[]): Promise<Follow[]> {
  const upsert = db.prepare(
    `INSERT INTO follows (${COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
     ON CONFLICT (kind, channel_group, value_key) DO UPDATE SET
       value = excluded.value, state = excluded.state,
       revision = excluded.revision, updated_at = excluded.updated_at
     WHERE excluded.revision > follows.revision
        OR (excluded.revision = follows.revision AND (
             (excluded.state = 'removed' AND follows.state = 'active')
          OR (excluded.state = follows.state AND (
               excluded.updated_at > follows.updated_at
            OR (excluded.updated_at = follows.updated_at AND excluded.value > follows.value)))))`,
  )
  const entries = follows.map((follow) => ({ follow, identity: identityOf(follow) }))
  const wanted = new Map(entries.map(({ identity }) => [identityText(identity), identity]))
  // CROSS JOIN keeps json_each as the outer loop, so each wanted identity is one
  // primary-key search instead of a scan of every stored Follow.
  const read = db
    .prepare(
      `SELECT f.* FROM json_each(?1) AS wanted CROSS JOIN follows AS f
       WHERE f.kind = wanted.value ->> '$[0]'
         AND f.channel_group = wanted.value ->> '$[1]'
         AND f.value_key = wanted.value ->> '$[2]'`,
    )
    .bind(JSON.stringify([...wanted.values()]))
  const results = await db.batch([
    ...entries.map(({ follow, identity }) =>
      upsert.bind(...identity, follow.value, follow.state, follow.revision, follow.updatedAt),
    ),
    read,
  ])
  const stored = new Map(
    (results.at(-1)?.results ?? []).map((raw) => {
      const { identity, follow } = parseRow(raw)
      return [identityText(identity), follow] as const
    }),
  )
  return entries.map(({ identity }) => {
    const follow = stored.get(identityText(identity))
    if (follow === undefined) {
      throw new Error('a merged Follow was not stored')
    }
    return follow
  })
}
