/** D1 adapter for the enrichment cache (`event_enrichment`, `enrichment_failure`). */
import { z } from 'zod'
import type { CacheKey, CacheSnapshot, EnrichmentCache, FailureRecord, StoredAnswer } from './enrichment'
import { SPORT_IDS } from './sport'

/**
 * The `sport` of a row whose answer names no Sport (`StoredAnswer.sport` is `undefined`).
 * The column is `NOT NULL`, and the empty text is no Sport id. Such an answer is stored
 * at confidence 0 and loses every tie in the merge, so any answer naming a Sport
 * replaces it, even one at confidence 0, which is `ready` at a threshold of 0.
 */
const NO_SPORT = ''

const answerRowSchema = z.object({
  cache_key: z.string(),
  sport: z.union([z.enum(SPORT_IDS), z.literal(NO_SPORT).transform(() => undefined)]),
  confidence: z.number().min(0).max(1),
  last_classified_at: z.string(),
})

const failureRowSchema = z.object({
  cache_key: z.string(),
  failures: z.number().int().min(1),
  last_failed_at: z.string(),
})

const SELECT_ANSWERS = `SELECT cache_key, sport, confidence, last_classified_at
  FROM event_enrichment WHERE cache_key IN (SELECT value FROM json_each(?1))`

function answersOf(rows: readonly unknown[] | undefined): Map<CacheKey, StoredAnswer> {
  const answers = new Map<CacheKey, StoredAnswer>()
  for (const raw of rows ?? []) {
    const row = answerRowSchema.parse(raw)
    // SAFETY: rows are written only by `record`, which receives CacheKey values.
    const key = row.cache_key as CacheKey
    answers.set(key, {
      key,
      sport: row.sport,
      confidence: row.confidence,
      lastClassifiedAt: row.last_classified_at,
    })
  }
  return answers
}

function failuresOf(rows: readonly unknown[] | undefined): Map<CacheKey, FailureRecord> {
  const failures = new Map<CacheKey, FailureRecord>()
  for (const raw of rows ?? []) {
    const row = failureRowSchema.parse(raw)
    // SAFETY: rows are written only by `record`, which receives CacheKey values.
    failures.set(row.cache_key as CacheKey, { failures: row.failures, lastFailedAt: row.last_failed_at })
  }
  return failures
}

function snapshotOf(answerRows: readonly unknown[] | undefined, failureRows: readonly unknown[] | undefined): CacheSnapshot {
  return { answers: answersOf(answerRows), failures: failuresOf(failureRows) }
}

/**
 * Creates the D1-backed {@link EnrichmentCache}. A lookup is one batch of two
 * queries and a record is one batch, whatever their size; key lists bind as one JSON
 * array expanded with `json_each`, well under D1's 100 bound parameters per statement.
 */
export function createD1EnrichmentCache(db: D1Database): EnrichmentCache {
  /** The two queries that read answers and failure records for `keys`, answers first. */
  const selectSnapshot = (keys: readonly CacheKey[]) => {
    const json = JSON.stringify(keys)
    return [
      db.prepare(SELECT_ANSWERS).bind(json),
      db
        .prepare(
          `SELECT cache_key, failures, last_failed_at
           FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))`,
        )
        .bind(json),
    ]
  }
  return {
    async lookup(keys) {
      if (keys.length === 0) {
        return { answers: new Map(), failures: new Map() }
      }
      const [answerRows, failureRows] = await db.batch(selectSnapshot(keys))
      return snapshotOf(answerRows?.results, failureRows?.results)
    },
    async record({ answers, failed, failedAt, attempted }) {
      // The rule: a key keeps the most confident answer ever stored for it (on equal
      // confidence one naming a Sport over NO_SPORT, then the lower Sport id), and the
      // latest classification time. Both are maxima, so the result is the same in any
      // write order and at any threshold.
      // SET expressions all read the row as it was before this update.
      const mergeAnswer = db.prepare(
        `INSERT INTO event_enrichment (cache_key, sport, confidence, last_classified_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (cache_key) DO UPDATE SET
           sport = CASE
             WHEN excluded.confidence > event_enrichment.confidence
               OR (excluded.confidence = event_enrichment.confidence AND (
                 event_enrichment.sport = '' -- NO_SPORT
                 OR (excluded.sport != '' AND excluded.sport < event_enrichment.sport)))
             THEN excluded.sport ELSE event_enrichment.sport END,
           confidence = max(excluded.confidence, event_enrichment.confidence),
           last_classified_at = max(excluded.last_classified_at, event_enrichment.last_classified_at)`,
      )
      const statements = answers.map((answer) =>
        mergeAnswer.bind(answer.key, answer.sport ?? NO_SPORT, answer.confidence, answer.lastClassifiedAt),
      )
      if (answers.length > 0) {
        statements.push(
          db
            .prepare('DELETE FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))')
            .bind(JSON.stringify(answers.map((answer) => answer.key))),
        )
      }
      if (failed.length > 0) {
        statements.push(
          db
            .prepare(
              `INSERT INTO enrichment_failure (cache_key, failures, last_failed_at)
               SELECT value, 1, ?2 FROM json_each(?1) WHERE true
               ON CONFLICT (cache_key) DO UPDATE SET
                 failures = enrichment_failure.failures + 1,
                 last_failed_at = excluded.last_failed_at`,
            )
            .bind(JSON.stringify(failed), failedAt),
        )
      }
      // Read back answers and failure records of every attempted key in the same batch:
      // the response reports what is stored at this commit, other devices' writes
      // included, so a retry hint is the backoff D1 actually enforces.
      statements.push(...selectSnapshot(attempted))
      const results = await db.batch(statements)
      return snapshotOf(results.at(-2)?.results, results.at(-1)?.results)
    },
  }
}
