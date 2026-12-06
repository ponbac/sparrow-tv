/** D1 adapter for the enrichment cache (`event_enrichment`, `enrichment_failure`). */
import { z } from 'zod'
import type { CacheKey, EnrichmentCache, FailureRecord, StoredAnswer } from './enrichment'
import { SPORT_IDS } from './sport'

const answerRowSchema = z.object({
  cache_key: z.string(),
  sport: z.enum(SPORT_IDS),
  confidence: z.number().min(0).max(1),
  classified_at: z.string(),
})

const failureRowSchema = z.object({
  cache_key: z.string(),
  failures: z.number().int().min(1),
  last_failed_at: z.string(),
})

const SELECT_ANSWERS = `SELECT cache_key, sport, confidence, classified_at
  FROM event_enrichment WHERE cache_key IN (SELECT value FROM json_each(?1))`

function answersOf(rows: readonly unknown[] | undefined): Map<CacheKey, StoredAnswer> {
  const answers = new Map<CacheKey, StoredAnswer>()
  for (const raw of rows ?? []) {
    const row = answerRowSchema.parse(raw)
    // SAFETY: rows are written only by `record`, which receives CacheKey values.
    const key = row.cache_key as CacheKey
    answers.set(key, { key, sport: row.sport, confidence: row.confidence, classifiedAt: row.classified_at })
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
    async record({ answers, failed, failedAt, confidenceThreshold }) {
      // A higher-confidence answer is never replaced by a lower one, so a racing
      // low-confidence answer cannot downgrade a confident one. Between two answers
      // below the threshold the later wins, so an unknown answer's expiry never moves back.
      const upsertAnswer = db.prepare(
        `INSERT INTO event_enrichment (cache_key, sport, confidence, classified_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (cache_key) DO UPDATE SET
           sport = excluded.sport,
           confidence = excluded.confidence,
           classified_at = excluded.classified_at
         WHERE (excluded.confidence >= ?5 AND excluded.confidence > event_enrichment.confidence)
            OR (excluded.confidence < ?5 AND event_enrichment.confidence < ?5
                AND excluded.classified_at > event_enrichment.classified_at)`,
      )
      const answered = JSON.stringify(answers.map((answer) => answer.key))
      const statements = answers.map((answer) =>
        upsertAnswer.bind(answer.key, answer.sport, answer.confidence, answer.classifiedAt, confidenceThreshold),
      )
      if (answers.length > 0) {
        statements.push(
          db
            .prepare('DELETE FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))')
            .bind(answered),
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
      // Read back in the same batch: the response reports what is stored, which may
      // be a racing request's answer rather than this one.
      statements.push(db.prepare(SELECT_ANSWERS).bind(answered))
      const results = await db.batch(statements)
      return answersOf(results.at(-1)?.results)
    },
  }
}
