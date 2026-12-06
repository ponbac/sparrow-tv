/** D1 adapter for the enrichment cache (`event_enrichment`, `enrichment_failure`). */
import { z } from 'zod'
import type { CacheKey, EnrichmentCache, FailureRecord, StoredAnswer } from './enrichment'
import { SPORT_IDS } from './sport'

const answerRowSchema = z.object({
  cache_key: z.string(),
  sport: z.enum(SPORT_IDS),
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

/**
 * Creates the D1-backed {@link EnrichmentCache}. A lookup is one batch of two
 * queries and a record is one batch, whatever their size; key lists bind as one JSON
 * array expanded with `json_each`, well under D1's 100 bound parameters per statement.
 */
export function createD1EnrichmentCache(db: D1Database): EnrichmentCache {
  return {
    async lookup(keys) {
      if (keys.length === 0) {
        return { answers: new Map(), failures: new Map() }
      }
      const json = JSON.stringify(keys)
      const [answerRows, failureRows] = await db.batch([
        db.prepare(SELECT_ANSWERS).bind(json),
        db
          .prepare(
            `SELECT cache_key, failures, last_failed_at
             FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))`,
          )
          .bind(json),
      ])
      const failures = new Map<CacheKey, FailureRecord>()
      for (const raw of failureRows?.results ?? []) {
        const row = failureRowSchema.parse(raw)
        // SAFETY: rows are written only by `record`, which receives CacheKey values.
        failures.set(row.cache_key as CacheKey, { failures: row.failures, lastFailedAt: row.last_failed_at })
      }
      return { answers: answersOf(answerRows?.results), failures }
    },
    async record({ answers, failed, failedAt, attempted }) {
      // The rule: a key keeps the most confident answer ever stored for it (on equal
      // confidence the lower Sport id), and the latest classification time. Both are
      // maxima, so the result is the same in any write order and at any threshold.
      // SET expressions all read the row as it was before this update.
      const mergeAnswer = db.prepare(
        `INSERT INTO event_enrichment (cache_key, sport, confidence, last_classified_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (cache_key) DO UPDATE SET
           sport = CASE
             WHEN excluded.confidence > event_enrichment.confidence
               OR (excluded.confidence = event_enrichment.confidence AND excluded.sport < event_enrichment.sport)
             THEN excluded.sport ELSE event_enrichment.sport END,
           confidence = max(excluded.confidence, event_enrichment.confidence),
           last_classified_at = max(excluded.last_classified_at, event_enrichment.last_classified_at)`,
      )
      const statements = answers.map((answer) =>
        mergeAnswer.bind(answer.key, answer.sport, answer.confidence, answer.lastClassifiedAt),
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
      // Read back every attempted key in the same batch, failed ones included: the
      // response reports what is stored at this commit, which may be another device's.
      statements.push(db.prepare(SELECT_ANSWERS).bind(JSON.stringify(attempted)))
      const results = await db.batch(statements)
      return answersOf(results.at(-1)?.results)
    },
  }
}
