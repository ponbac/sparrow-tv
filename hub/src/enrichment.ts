/**
 * Event enrichment: answer from the cache, classify a bounded number of classifier
 * inputs inline, and leave the rest pending so the device asks again later.
 *
 * Inline only, with no queue or Cron drain: at the default budget a device sending a
 * day's ~700 listings fills the cache in about 70 requests, a few minutes in all.
 */
import { mapBounded } from './concurrency'
import type { DecisionModel, DecisionModelError, SportVerdict } from './decision-model'
import { classifierInput, type ClassifierInput, type ScreenedEvent } from './event'
import type { SportId } from './sport'

declare const cacheKeyBrand: unique symbol

/**
 * The enrichment cache key: SHA-256 hex of the model's cache identity (model id and
 * the exact question) and the exact classifier input. Build it only with {@link cacheKeyOf}.
 */
export type CacheKey = string & { readonly [cacheKeyBrand]: true }

async function sha256Hex(text: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text)))
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

/** Returns a function computing the cache key of an input for `model`. */
export async function cacheKeyOf(
  model: DecisionModel,
): Promise<(input: ClassifierInput) => Promise<CacheKey>> {
  const identity = await sha256Hex(model.cacheIdentity)
  // SAFETY: this is the only constructor of CacheKey.
  return async (input) => (await sha256Hex(`${identity}\n${input}`)) as CacheKey
}

/** Per-request limits, cache lifetime, failure backoff and retry hints for enrichment. */
export interface EnrichmentPolicy {
  /** Most model calls one request may make; each call is one gateway attempt, never retried. */
  readonly maxClassificationsPerRequest: number
  /** Most model calls in flight at once. */
  readonly concurrency: number
  /** How long an answer below the confidence threshold, or naming no Sport, counts as a hit. */
  readonly unknownTtlMs: number
  /** Wait after the first consecutive model failure of a key; doubles per failure. */
  readonly failureBackoffBaseMs: number
  /** Longest wait after consecutive model failures. */
  readonly failureBackoffMaxMs: number
  /** `retryAfterSeconds` when the budget ran out, or when the model is unavailable. */
  readonly retryAfterSeconds: { readonly budget: number; readonly modelUnavailable: number }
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
 * measured 330 ms median). Low-confidence answers are retried after a day; a failing
 * input waits 1, 2, 4, 8 then 15 minutes so it cannot take the budget on every request.
 */
export const ENRICHMENT_POLICY: EnrichmentPolicy = {
  maxClassificationsPerRequest: 10,
  concurrency: 6,
  unknownTtlMs: 24 * 60 * 60 * 1000,
  failureBackoffBaseMs: 60 * 1000,
  failureBackoffMaxMs: 15 * 60 * 1000,
  retryAfterSeconds: { budget: 5, modelUnavailable: 3600 },
}

/**
 * A model answer as cached. Whether it is `ready` or `unknown` is decided when
 * answering, from `confidence` and the current threshold.
 */
export interface StoredAnswer {
  readonly key: CacheKey
  /**
   * `undefined` when the model said the listing does not say which sport. Such an answer
   * is stored at confidence 0 and is never `ready`, whatever the threshold; it is asked
   * again after `unknownTtlMs` like any answer below the threshold, and any answer naming
   * a Sport replaces it, at any confidence.
   */
  readonly sport: SportId | undefined
  readonly confidence: number
  /**
   * Canonical UTC timestamp of the latest classification of this key, whichever
   * answer it gave. It schedules the retry of an answer below the threshold.
   */
  readonly lastClassifiedAt: string
}

/** Consecutive model failures for a key since its last answer. */
export interface FailureRecord {
  readonly failures: number
  /** Canonical UTC timestamp of the latest failure. */
  readonly lastFailedAt: string
}

/** What the cache holds for a set of keys. */
export interface CacheSnapshot {
  readonly answers: ReadonlyMap<CacheKey, StoredAnswer>
  readonly failures: ReadonlyMap<CacheKey, FailureRecord>
}

/** Persistence port for answers and failure counts, keyed by {@link CacheKey}. */
export interface EnrichmentCache {
  /** Reads answers and failure records for `keys` in one round trip. */
  lookup(keys: readonly CacheKey[]): Promise<CacheSnapshot>
  /**
   * Records outcomes in one atomic round trip and returns what is stored afterwards for
   * each key of `attempted`, answers and failure records alike, which may include
   * other requests' writes. Merges `answers` and
   * clears their failure records, and adds one failure at `failedAt` for each of
   * `failed`. A key keeps the most confident answer ever stored for it (on equal
   * confidence one naming a Sport over one naming none, then the lower Sport id), and
   * `lastClassifiedAt` keeps the latest time.
   */
  record(outcome: {
    readonly answers: readonly StoredAnswer[]
    readonly failed: readonly CacheKey[]
    readonly failedAt: string
    readonly attempted: readonly CacheKey[]
  }): Promise<CacheSnapshot>
}

/** The enrichment of one requested item, echoing the client's `key`. */
export type Enrichment =
  | { readonly key: string; readonly state: 'ready'; readonly sport: SportId; readonly confidence: number }
  | { readonly key: string; readonly state: 'unknown' }
  | { readonly key: string; readonly state: 'pending'; readonly retryAfterSeconds: number }
  | { readonly key: string; readonly state: 'rejected' }

/** Counts for the one log line per enrich request. Never carries listing text. */
export interface EnrichmentReport {
  readonly items: number
  readonly rejected: number
  /** Distinct classifier inputs answered from the cache. */
  readonly hits: number
  /** Distinct classifier inputs waiting out a failure backoff. */
  readonly backingOff: number
  readonly attempts: number
  readonly answered: number
  /** Failed attempts by kind, with the HTTP status for `rejected` and `refused`. */
  readonly failures: Readonly<Record<string, number>>
  readonly modelUnavailable: boolean
}

/** Dependencies and policy for {@link enrichEvents}. */
export interface EnrichmentDeps {
  readonly cache: EnrichmentCache
  readonly model: DecisionModel
  /** Answers below this confidence are `unknown`. */
  readonly confidenceThreshold: number
  readonly now: () => Date
  /** Usually {@link ENRICHMENT_POLICY} with the configured classification budget. */
  readonly policy: EnrichmentPolicy
}

/** What a request decided for one classifier input. */
type Outcome =
  | { readonly kind: 'answer'; readonly answer: StoredAnswer }
  | { readonly kind: 'pending'; readonly retryAfterSeconds: number }

interface Miss {
  readonly key: CacheKey
  readonly input: ClassifierInput
  readonly failures: number
}

type Attempt =
  | { readonly kind: 'answered'; readonly verdict: SportVerdict }
  | { readonly kind: 'failed'; readonly error: DecisionModelError }
  | { readonly kind: 'skipped' }

/** Wait after `failures` consecutive model failures. */
function backoffMs(failures: number, policy: EnrichmentPolicy): number {
  return Math.min(policy.failureBackoffBaseMs * 2 ** Math.max(0, failures - 1), policy.failureBackoffMaxMs)
}

/**
 * Whether a failure is about the service rather than the input. Such a failure does not
 * count toward the input's backoff and makes the model unavailable for the request.
 */
function isServiceFailure(error: DecisionModelError): boolean {
  switch (error._tag) {
    case 'DecisionModelUnavailable':
    case 'DecisionModelRefused':
      return true
    case 'DecisionModelTimeout':
    case 'DecisionModelTransportError':
    case 'DecisionModelRejected':
    case 'DecisionModelMalformed':
      return false
  }
}

/** The log name of a failure, with the HTTP status where there is one. */
function failureKind(error: DecisionModelError): string {
  switch (error._tag) {
    case 'DecisionModelUnavailable':
      return 'unavailable'
    case 'DecisionModelRefused':
      return `refused_${error.status}`
    case 'DecisionModelRejected':
      return `rejected_${error.status}`
    case 'DecisionModelTimeout':
      return 'timeout'
    case 'DecisionModelTransportError':
      return 'transport'
    case 'DecisionModelMalformed':
      return 'malformed'
  }
}

/**
 * Enriches items, one result per item in request order.
 *
 * Items with the same classifier input share one answer and at most one model call.
 * A stored answer at or above the threshold is a hit; one below it is a hit for
 * `unknownTtlMs`. A key whose recent attempts failed is skipped until its backoff ends,
 * and keys with fewer recorded failures are attempted first, so a persistently failing
 * input cannot starve the others. Every key this request tried is reported as stored at
 * its commit, so an answer another device committed first wins over a local failure or
 * a less confident local answer. Once the model is known to be unavailable, no pending
 * item gets less than the long hint. Persistence failures are defects and reject.
 */
export async function enrichEvents(
  items: readonly ScreenedEvent[],
  deps: EnrichmentDeps,
): Promise<{ readonly results: Enrichment[]; readonly report: EnrichmentReport }> {
  const { policy, model, confidenceThreshold } = deps
  const now = deps.now()
  const keyOf = await cacheKeyOf(model)
  const located = await Promise.all(
    items.map(async (item) => {
      if (item.kind === 'located') {
        return { item, key: undefined, input: undefined }
      }
      const input = classifierInput(item.text)
      return { item, key: await keyOf(input), input }
    }),
  )
  // Filled after hashing so the map keeps request order, which budget and fairness follow.
  const inputs = new Map<CacheKey, ClassifierInput>()
  for (const { key, input } of located) {
    if (key !== undefined && !inputs.has(key)) {
      inputs.set(key, input)
    }
  }

  /** Seconds left in a key's failure backoff, or `undefined` when it may be attempted now. */
  const backoffLeftSeconds = (failure: FailureRecord | undefined): number | undefined => {
    const waitUntil =
      failure === undefined ? 0 : Date.parse(failure.lastFailedAt) + backoffMs(failure.failures, policy)
    return waitUntil > now.getTime() ? Math.ceil((waitUntil - now.getTime()) / 1000) : undefined
  }

  /** Whether a stored answer labels its Event: it names a Sport at or above the threshold. */
  const labels = (answer: StoredAnswer): answer is StoredAnswer & { readonly sport: SportId } =>
    answer.sport !== undefined && answer.confidence >= confidenceThreshold

  /** A stored answer that labels is used; any other until it is due for a retry. */
  const usable = (answer: StoredAnswer | undefined): answer is StoredAnswer =>
    answer !== undefined &&
    (labels(answer) || now.getTime() - Date.parse(answer.lastClassifiedAt) < policy.unknownTtlMs)

  const snapshot = await deps.cache.lookup([...inputs.keys()])
  const outcomes = new Map<CacheKey, Outcome>()
  const misses: Miss[] = []
  for (const [key, input] of inputs) {
    const answer = snapshot.answers.get(key)
    if (usable(answer)) {
      outcomes.set(key, { kind: 'answer', answer })
      continue
    }
    const failure = snapshot.failures.get(key)
    const waiting = backoffLeftSeconds(failure)
    if (waiting !== undefined) {
      outcomes.set(key, { kind: 'pending', retryAfterSeconds: waiting })
      continue
    }
    misses.push({ key, input, failures: failure?.failures ?? 0 })
  }
  const hits = [...outcomes.values()].filter((outcome) => outcome.kind === 'answer').length
  const backingOff = outcomes.size - hits

  // Stable sort: request order within the same failure count.
  misses.sort((left, right) => left.failures - right.failures)
  // Decided before the budget split, so every miss gets the same hint without a key.
  let unavailable = !model.available
  const attempts = await mapBounded(
    misses.slice(0, policy.maxClassificationsPerRequest),
    policy.concurrency,
    async (miss): Promise<Attempt> => {
      if (unavailable) {
        return { kind: 'skipped' }
      }
      const verdict = await model.classifySport(miss.input)
      if (verdict.ok) {
        return { kind: 'answered', verdict: verdict.value }
      }
      if (isServiceFailure(verdict.error)) {
        unavailable = true
      }
      return { kind: 'failed', error: verdict.error }
    },
  )

  const answers: StoredAnswer[] = []
  const attempted: CacheKey[] = []
  const failed = new Set<CacheKey>()
  const failures: Record<string, number> = {}
  attempts.forEach((attempt, index) => {
    const miss = misses[index]
    if (miss === undefined || attempt.kind === 'skipped') {
      return
    }
    attempted.push(miss.key)
    if (attempt.kind === 'answered') {
      const { verdict } = attempt
      const answer = verdict.sport === undefined ? { sport: undefined, confidence: 0 } : verdict
      answers.push({ key: miss.key, ...answer, lastClassifiedAt: now.toISOString() })
      return
    }
    const kind = failureKind(attempt.error)
    failures[kind] = (failures[kind] ?? 0) + 1
    if (!isServiceFailure(attempt.error)) {
      failed.add(miss.key)
    }
  })
  const stored =
    attempted.length > 0
      ? await deps.cache.record({ answers, failed: [...failed], failedAt: now.toISOString(), attempted })
      : { answers: new Map<CacheKey, StoredAnswer>(), failures: new Map<CacheKey, FailureRecord>() }

  // The one place each miss's outcome is decided, from what is committed: a hint for a
  // failed input is the backoff D1 now enforces, which counts other devices' failures.
  for (const miss of misses) {
    const answer = stored.answers.get(miss.key)
    const waiting = backoffLeftSeconds(stored.failures.get(miss.key))
    if (usable(answer)) {
      outcomes.set(miss.key, { kind: 'answer', answer })
    } else if (waiting !== undefined) {
      outcomes.set(miss.key, { kind: 'pending', retryAfterSeconds: waiting })
    } else {
      const { budget, modelUnavailable } = policy.retryAfterSeconds
      outcomes.set(miss.key, { kind: 'pending', retryAfterSeconds: unavailable ? modelUnavailable : budget })
    }
  }

  const results = located.map(({ item, key }): Enrichment => {
    if (key === undefined) {
      return { key: item.key, state: 'rejected' }
    }
    const outcome = outcomes.get(key)
    if (outcome === undefined) {
      throw new Error('an enrich item has no outcome')
    }
    if (outcome.kind === 'pending') {
      // An unavailable model never gets a short hint, not even for an input in backoff.
      const retryAfterSeconds = unavailable
        ? Math.max(outcome.retryAfterSeconds, policy.retryAfterSeconds.modelUnavailable)
        : outcome.retryAfterSeconds
      return { key: item.key, state: 'pending', retryAfterSeconds }
    }
    const { answer } = outcome
    return labels(answer)
      ? { key: item.key, state: 'ready', sport: answer.sport, confidence: answer.confidence }
      : { key: item.key, state: 'unknown' }
  })
  return {
    results,
    report: {
      items: items.length,
      rejected: located.filter(({ key }) => key === undefined).length,
      hits,
      backingOff,
      attempts: attempts.filter((attempt) => attempt.kind !== 'skipped').length,
      answered: answers.length,
      failures,
      modelUnavailable: unavailable,
    },
  }
}
