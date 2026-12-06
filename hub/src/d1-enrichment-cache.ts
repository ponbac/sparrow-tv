/** D1 adapter for the enrichment cache (`event_enrichment`, `enrichment_failure`). */
import { z } from 'zod'
import type { CacheKey, CachedEnrichment, EnrichmentCache, FailureRecord } from './enrichment'
import { SPORT_IDS } from './sport'

const answerRowSchema = z.object({
  cache_key: z.string(),
  state: z.enum(['ready', 'unknown']),
  sport: z.enum(SPORT_IDS),
  confidence: z.number().min(0).max(1),
  model: z.string(),
  prompt_version: z.number().int().min(1),
  classified_at: z.string(),
})

const failureRowSchema = z.object({
  cache_key: z.string(),
  failures: z.number().int().min(1),
  last_failed_at: z.string(),
})

/**
 * Creates the D1-backed {@link EnrichmentCache}. A lookup is one batch of two
 * queries and a record is one batch, whatever their size; each binds one JSON array
 * expanded with `json_each`, well under D1's 100 bound parameters per statement.
 */
export function createD1EnrichmentCache(db: D1Database): EnrichmentCache {
  return {
    async lookup(keys) {
      if (keys.length === 0) {
        return { answers: new Map(), failures: new Map() }
      }
      const json = JSON.stringify(keys)
      const [answerRows, failureRows] = await db.batch([
        db
          .prepare(
            `SELECT cache_key, state, sport, confidence, model, prompt_version, classified_at
             FROM event_enrichment WHERE cache_key IN (SELECT value FROM json_each(?1))`,
          )
          .bind(json),
        db
          .prepare(
            `SELECT cache_key, failures, last_failed_at
             FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))`,
          )
          .bind(json),
      ])
      const answers = new Map<CacheKey, CachedEnrichment>()
      for (const raw of answerRows?.results ?? []) {
        const row = answerRowSchema.parse(raw)
        // SAFETY: rows are written only by `record`, which receives CacheKey values.
        const key = row.cache_key as CacheKey
        answers.set(key, {
          key,
          state: row.state,
          sport: row.sport,
          confidence: row.confidence,
          model: row.model,
          promptVersion: row.prompt_version,
          classifiedAt: row.classified_at,
        })
      }
      const failures = new Map<CacheKey, FailureRecord>()
      for (const raw of failureRows?.results ?? []) {
        const row = failureRowSchema.parse(raw)
        // SAFETY: rows are written only by `record`, which receives CacheKey values.
        failures.set(row.cache_key as CacheKey, { failures: row.failures, lastFailedAt: row.last_failed_at })
      }
      return { answers, failures }
    },
    async record({ answers, failed, failedAt }) {
      // A stored `ready` is final: the WHERE clause skips it whatever arrives later,
      // so devices racing on one input can never downgrade it to `unknown`.
      const upsertAnswer = db.prepare(
        `INSERT INTO event_enrichment
           (cache_key, state, sport, confidence, model, prompt_version, classified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (cache_key) DO UPDATE SET
           state = excluded.state,
           sport = excluded.sport,
           confidence = excluded.confidence,
           model = excluded.model,
           prompt_version = excluded.prompt_version,
           classified_at = excluded.classified_at
         WHERE event_enrichment.state = 'unknown'`,
      )
      const statements = answers.map((entry) =>
        upsertAnswer.bind(
          entry.key,
          entry.state,
          entry.sport,
          entry.confidence,
          entry.model,
          entry.promptVersion,
          entry.classifiedAt,
        ),
      )
      if (answers.length > 0) {
        statements.push(
          db
            .prepare('DELETE FROM enrichment_failure WHERE cache_key IN (SELECT value FROM json_each(?1))')
            .bind(JSON.stringify(answers.map((entry) => entry.key))),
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
      await db.batch(statements)
    },
  }
}
