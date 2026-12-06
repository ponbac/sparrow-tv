/**
 * Event enrichment: answer from the cache, classify a bounded number of classifier
 * inputs inline, and leave the rest pending so the device asks again later.
 */
import { mapBounded } from './concurrency'
import type { DecisionModel, DecisionModelError } from './decision-model'
import { classifierInput, type ClassifiedItem, type ClassifierInput } from './event'
import type { SportId } from './sport'

declare const cacheKeyBrand: unique symbol

/**
 * The enrichment cache key: SHA-256 hex of the model id, the prompt version and the
 * exact classifier input. Build it only with {@link cacheKey}.
 */
export type CacheKey = string & { readonly [cacheKeyBrand]: true }

/** Computes the cache key of `input` for `model`. */
export async function cacheKey(input: ClassifierInput, model: DecisionModel): Promise<CacheKey> {
  const material = new TextEncoder().encode(`${model.modelId}\n${model.promptVersion}\n${input}`)
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', material))
  const hex = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('')
  // SAFETY: this function is the only constructor of CacheKey.
  return hex as CacheKey
}

/** Per-request limits, cache lifetime, failure backoff and retry hints for enrichment. */
export interface EnrichmentPolicy {
  /** Most model calls one request may make; each call is one gateway attempt, never retried. */
  readonly maxClassificationsPerRequest: number
  /** Most model calls in flight at once. */
  readonly concurrency: number
  /** How long a cached `unknown` answer counts as a hit. A `ready` answer does not expire. */
  readonly unknownTtlMs: number
  /** Wait after the first consecutive model failure of a key; doubles per failure. */
  readonly failureBackoffBaseMs: number
  /** Longest wait after consecutive model failures. */
  readonly failureBackoffMaxMs: number
  /** `retryAfterSeconds` when the budget ran out or no model key is configured. */
  readonly retryAfterSeconds: { readonly budget: number; readonly model_unavailable: number }
}

/**
 * Most model calls one request may be configured to make. Workers Free counts both
 * `fetch` and D1 calls toward 50 subrequests per invocation; an enrich request makes
 * at most two D1 calls (one lookup batch, one write batch), so 40 + 2 keeps 8 spare.
 */
export const MAX_CLASSIFICATIONS_LIMIT = 40

/**
 * Defaults. 10 model calls per request keeps CPU and wall time small (6 in flight is
 * the Workers limit on simultaneous outbound connections; about 2 rounds at the
 * measured 330 ms median). `unknown` answers are retried after a day; a failing input
 * waits 1, 2, 4, 8 then 15 minutes so it cannot take the budget on every request.
 */
export const ENRICHMENT_POLICY: EnrichmentPolicy = {
  maxClassificationsPerRequest: 10,
  concurrency: 6,
  unknownTtlMs: 24 * 60 * 60 * 1000,
  failureBackoffBaseMs: 60 * 1000,
  failureBackoffMaxMs: 15 * 60 * 1000,
  retryAfterSeconds: { budget: 5, model_unavailable: 3600 },
}

/**
 * A completed classification as cached, with how it was produced. `unknown` is below
 * the confidence threshold.
 */
export interface CachedEnrichment {
  readonly key: CacheKey
  readonly state: 'ready' | 'unknown'
  readonly sport: SportId
  readonly confidence: number
  readonly model: string
  readonly promptVersion: number
  /** Canonical UTC timestamp of the classification. */
  readonly classifiedAt: string
}

/** Consecutive model failures for a key since its last answer. */
export interface FailureRecord {
  readonly failures: number
  /** Canonical UTC timestamp of the latest failure. */
  readonly lastFailedAt: string
}

/** What the cache holds for a set of keys. */
export interface CacheSnapshot {
  readonly answers: ReadonlyMap<CacheKey, CachedEnrichment>
  readonly failures: ReadonlyMap<CacheKey, FailureRecord>
}

/** Persistence port for answers and failure counts, keyed by {@link CacheKey}. */
export interface EnrichmentCache {
  /** Reads answers and failure records for `keys` in one round trip. */
  lookup(keys: readonly CacheKey[]): Promise<CacheSnapshot>
  /**
   * Records outcomes in one atomic round trip: upserts `answers` and clears their
   * failure records, and adds one failure at `failedAt` for each of `failed`.
   * Safe when several devices write the same key at once: a stored `ready` is never
   * replaced; a stored `unknown` takes the newer answer.
   */
  record(outcome: {
    readonly answers: readonly CachedEnrichment[]
    readonly failed: readonly CacheKey[]
    readonly failedAt: string
  }): Promise<void>
}

/** The enrichment of one requested item, echoing the client's `key`. */
export type Enrichment =
  | { readonly key: string; readonly state: 'ready'; readonly sport: SportId; readonly confidence: number }
  | { readonly key: string; readonly state: 'unknown' }
  | { readonly key: string; readonly state: 'pending'; readonly retryAfterSeconds: number }
  | { readonly key: string; readonly state: 'rejected' }

/** Dependencies and policy for {@link enrichEvents}. */
export interface EnrichmentDeps {
  readonly cache: EnrichmentCache
  readonly model: DecisionModel
  /** Answers below this confidence are cached as `unknown`. */
  readonly confidenceThreshold: number
  readonly now: () => Date
  /** Usually {@link ENRICHMENT_POLICY} with the configured classification budget. */
  readonly policy: EnrichmentPolicy
}

/** Wait after `failures` consecutive model failures. */
function backoffMs(failures: number, policy: EnrichmentPolicy): number {
  return Math.min(policy.failureBackoffBaseMs * 2 ** Math.max(0, failures - 1), policy.failureBackoffMaxMs)
}

/**
 * Enriches items, one result per item in request order.
 *
 * Items with the same classifier input share one answer and at most one model call.
 * A cached `ready` is a hit; a cached `unknown` is a hit for `unknownTtlMs`. A key
 * whose recent attempts failed is skipped until its backoff ends, and keys with fewer
 * recorded failures are attempted first, so a persistently failing input cannot
 * starve the others. Persistence failures are defects and reject.
 */
export async function enrichEvents(
  items: readonly ClassifiedItem[],
  deps: EnrichmentDeps,
): Promise<Enrichment[]> {
  const { policy } = deps
  const now = deps.now()
  const located = await Promise.all(
    items.map(async (item) => {
      if (item.kind === 'rejected') {
        return { item, key: undefined, input: undefined }
      }
      const input = classifierInput(item.text)
      return { item, key: await cacheKey(input, deps.model), input }
    }),
  )
  // Filled after hashing so the map keeps request order, which budget and fairness follow.
  const inputs = new Map<CacheKey, ClassifierInput>()
  for (const { key, input } of located) {
    if (key !== undefined && !inputs.has(key)) {
      inputs.set(key, input)
    }
  }

  const snapshot = await deps.cache.lookup([...inputs.keys()])
  const known = new Map<CacheKey, CachedEnrichment>()
  for (const [key, entry] of snapshot.answers) {
    const fresh =
      entry.state === 'ready' || now.getTime() - Date.parse(entry.classifiedAt) < policy.unknownTtlMs
    if (fresh) {
      known.set(key, entry)
    }
  }

  const retryAfter = new Map<CacheKey, number>()
  const eligible: { readonly key: CacheKey; readonly input: ClassifierInput; readonly failures: number }[] = []
  for (const [key, input] of inputs) {
    if (known.has(key)) {
      continue
    }
    const failure = snapshot.failures.get(key)
    const waitUntil =
      failure === undefined ? 0 : Date.parse(failure.lastFailedAt) + backoffMs(failure.failures, policy)
    if (waitUntil > now.getTime()) {
      retryAfter.set(key, Math.ceil((waitUntil - now.getTime()) / 1000))
    } else {
      eligible.push({ key, input, failures: failure?.failures ?? 0 })
    }
  }
  // Stable sort: request order within the same failure count.
  eligible.sort((left, right) => left.failures - right.failures)
  const attempts = eligible.slice(0, policy.maxClassificationsPerRequest)
  for (const { key } of eligible.slice(policy.maxClassificationsPerRequest)) {
    retryAfter.set(key, policy.retryAfterSeconds.budget)
  }

  const failed: CacheKey[] = []
  const outcomes = await mapBounded(
    attempts,
    policy.concurrency,
    async ({ key, input, failures }): Promise<CachedEnrichment | undefined> => {
      const verdict = await deps.model.classifySport(input)
      if (!verdict.ok) {
        if (isAttemptFailure(verdict.error)) {
          failed.push(key)
          retryAfter.set(key, Math.ceil(backoffMs(failures + 1, policy) / 1000))
        } else {
          retryAfter.set(key, policy.retryAfterSeconds.model_unavailable)
        }
        return undefined
      }
      return {
        key,
        state: verdict.value.confidence >= deps.confidenceThreshold ? 'ready' : 'unknown',
        sport: verdict.value.sport,
        confidence: verdict.value.confidence,
        model: deps.model.modelId,
        promptVersion: deps.model.promptVersion,
        classifiedAt: now.toISOString(),
      }
    },
  )
  const answers = outcomes.filter((entry) => entry !== undefined)
  if (answers.length > 0 || failed.length > 0) {
    await deps.cache.record({ answers, failed, failedAt: now.toISOString() })
  }
  for (const entry of answers) {
    known.set(entry.key, entry)
  }

  return located.map(({ item, key }): Enrichment => {
    if (key === undefined) {
      return { key: item.key, state: 'rejected' }
    }
    const entry = known.get(key)
    if (entry === undefined) {
      return {
        key: item.key,
        state: 'pending',
        retryAfterSeconds: retryAfter.get(key) ?? policy.retryAfterSeconds.budget,
      }
    }
    switch (entry.state) {
      case 'ready':
        return { key: item.key, state: 'ready', sport: entry.sport, confidence: entry.confidence }
      case 'unknown':
        return { key: item.key, state: 'unknown' }
    }
  })
}

/** Whether an error counts toward a key's failure backoff: a real attempt that failed. */
function isAttemptFailure(error: DecisionModelError): boolean {
  switch (error._tag) {
    case 'DecisionModelUnavailable':
      return false
    case 'DecisionModelTimeout':
    case 'DecisionModelTransportError':
    case 'DecisionModelRejected':
    case 'DecisionModelMalformed':
      return true
  }
}
