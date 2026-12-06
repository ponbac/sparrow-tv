/**
 * Follows: the owner's teams, phrases, Sports and Channels, kept as a set of
 * revisioned items with tombstones so concurrent edits from several devices
 * converge per item without trusting device clocks.
 */
import { z } from 'zod'
import { SPORT_IDS } from './sport'
import { plainText, utcTimestamp } from './wire'

/** Wire limits for Follows; text limits are UTF-8 bytes. */
const FOLLOW_LIMITS = { itemsPerPost: 500, value: 300, group: 150 } as const

const state = z.enum(['active', 'removed'])
const revision = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER)
const textValue = plainText(FOLLOW_LIMITS.value)
const common = { state, revision, updatedAt: utcTimestamp }

/**
 * One Follow. `team` matches an Event side; `phrase` matches title, label or Channel
 * Group text; `sport` names a Sport id; `channel` names a Channel by its exact Channel
 * Group and normalized base title. Only `channel` has a `group`.
 */
const followSchema = z.discriminatedUnion('kind', [
  z.strictObject({ kind: z.literal('team'), value: textValue, ...common }),
  z.strictObject({ kind: z.literal('phrase'), value: textValue, ...common }),
  z.strictObject({ kind: z.literal('sport'), value: z.enum(SPORT_IDS), ...common }),
  z.strictObject({
    kind: z.literal('channel'),
    group: plainText(FOLLOW_LIMITS.group),
    value: textValue,
    ...common,
  }),
])

/** One Follow after parsing. `updatedAt` is informational; `revision` orders edits. */
export type Follow = z.output<typeof followSchema>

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

/** The identity of a Follow: kind, exact Channel Group (`''` when none) and normalized value. */
interface FollowIdentity {
  readonly kind: Follow['kind']
  readonly groupKey: string
  readonly valueKey: string
}

/** Computes the identity of a Follow. A Sport's value is its id. */
function followIdentity(follow: Follow): FollowIdentity {
  return {
    kind: follow.kind,
    groupKey: follow.kind === 'channel' ? follow.group : '',
    valueKey: follow.kind === 'sport' ? follow.value : normalizeText(follow.value),
  }
}

/** D1-backed Follows (`follows`). */
export interface FollowsStore {
  /** Every Follow, tombstones included, ordered by kind, group and normalized value. */
  list(): Promise<Follow[]>
  /**
   * Merges Follows atomically and returns the stored Follow for each input, in input
   * order. Per identity the higher `revision` wins; on an equal revision `removed`
   * beats `active`, then the later `updatedAt`, then the greater `value`, so every
   * device converges whatever order merges arrive in.
   */
  merge(follows: readonly Follow[]): Promise<Follow[]>
}

const rowSchema = z.object({
  kind: z.string(),
  group_key: z.string(),
  value_key: z.string(),
  group_name: z.string().nullable(),
  value: z.string(),
  state: z.string(),
  revision: z.number(),
  updated_at: z.string(),
})

const COLUMNS = 'kind, group_key, value_key, group_name, value, state, revision, updated_at'

function parseRow(raw: unknown): { readonly identity: string; readonly follow: Follow } {
  const row = rowSchema.parse(raw)
  const follow = followSchema.parse({
    kind: row.kind,
    ...(row.group_name === null ? {} : { group: row.group_name }),
    value: row.value,
    state: row.state,
    revision: row.revision,
    updatedAt: row.updated_at,
  })
  return { identity: JSON.stringify([row.kind, row.group_key, row.value_key]), follow }
}

/** Creates the D1 {@link FollowsStore}. */
export function createD1FollowsStore(db: D1Database): FollowsStore {
  return {
    async list() {
      const { results } = await db
        .prepare(`SELECT ${COLUMNS} FROM follows ORDER BY kind, group_key, value_key`)
        .run()
      return results.map((raw) => parseRow(raw).follow)
    },
    async merge(follows) {
      const upsert = db.prepare(
        `INSERT INTO follows (${COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (kind, group_key, value_key) DO UPDATE SET
           group_name = excluded.group_name, value = excluded.value, state = excluded.state,
           revision = excluded.revision, updated_at = excluded.updated_at
         WHERE excluded.revision > follows.revision
            OR (excluded.revision = follows.revision AND (
                 (excluded.state = 'removed' AND follows.state = 'active')
              OR (excluded.state = follows.state AND (
                   excluded.updated_at > follows.updated_at
                OR (excluded.updated_at = follows.updated_at AND excluded.value > follows.value)))))`,
      )
      const entries = follows.map((follow) => ({ follow, id: followIdentity(follow) }))
      const read = db
        .prepare(
          `SELECT ${COLUMNS} FROM follows WHERE EXISTS (
             SELECT 1 FROM json_each(?1) AS wanted
             WHERE wanted.value ->> '$[0]' = follows.kind
               AND wanted.value ->> '$[1]' = follows.group_key
               AND wanted.value ->> '$[2]' = follows.value_key)`,
        )
        .bind(JSON.stringify(entries.map(({ id }) => [id.kind, id.groupKey, id.valueKey])))
      const results = await db.batch([
        ...entries.map(({ follow, id }) =>
          upsert.bind(
            id.kind,
            id.groupKey,
            id.valueKey,
            follow.kind === 'channel' ? follow.group : null,
            follow.value,
            follow.state,
            follow.revision,
            follow.updatedAt,
          ),
        ),
        read,
      ])
      const stored = new Map(
        (results.at(-1)?.results ?? []).map((raw) => {
          const { identity, follow } = parseRow(raw)
          return [identity, follow] as const
        }),
      )
      return entries.map(({ id }) => {
        const follow = stored.get(JSON.stringify([id.kind, id.groupKey, id.valueKey]))
        if (follow === undefined) {
          throw new Error('a merged Follow was not stored')
        }
        return follow
      })
    },
  }
}
