import { env } from 'cloudflare:workers'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { parseHubConfig } from '../src/config'
import { createD1EnrichmentCache } from '../src/d1-enrichment-cache'
import {
  createGatewayDecisionModel,
  DecisionModelMalformed,
  DecisionModelRefused,
  DecisionModelRejected,
  DecisionModelTimeout,
  type SportVerdict,
} from '../src/decision-model'
import {
  cacheKeyOf,
  ENRICHMENT_POLICY,
  enrichEvents,
  type EnrichmentCache,
  type StoredAnswer,
} from '../src/enrichment'
import { classifierInput } from '../src/event'
import { err, ok } from '../src/result'
import { body, fakeModel, FIXED_NOW, hub } from './support'

const event = (key: string, overrides: Record<string, unknown> = {}) => ({
  key,
  title: `Team ${key} ‧ Rivals ${key}`,
  home: `Team ${key}`,
  away: `Rivals ${key}`,
  group: 'XYZ Sport',
  ...overrides,
})

const enrich = (send: ReturnType<typeof hub>, events: readonly unknown[]) =>
  send('/v1/events/enrich', { method: 'POST', body: JSON.stringify({ events }) })

const results = async (response: Response) =>
  (await response.json<{ results: { key: string; state: string }[] }>()).results

const testConfig = () => {
  const config = parseHubConfig(env)
  if (config instanceof Error) {
    throw config
  }
  return config
}

afterEach(() => {
  vi.restoreAllMocks()
})

describe('POST /v1/events/enrich', () => {
  it('classifies one listing once across devices, echoing each correlation key', async () => {
    const model = fakeModel(() => ok({ sport: 'ice_hockey', confidence: 0.97 }))
    const send = hub(model)
    const listing = { title: 'Färjestad BK ‧ Skellefteå AIK XYZ 1', home: 'Färjestad BK', away: 'Skellefteå AIK', label: 'SHL', group: 'XYZ Sport' }

    expect(await body(await enrich(send, [{ key: 'device-1', ...listing }, { key: 'same-request', ...listing, title: 'other title noise' }]))).toEqual({
      results: [
        { key: 'device-1', state: 'ready', sport: 'ice_hockey', confidence: 0.97 },
        { key: 'same-request', state: 'ready', sport: 'ice_hockey', confidence: 0.97 },
      ],
    })
    expect(await body(await enrich(send, [{ key: 'device-2', ...listing }]))).toEqual({
      results: [{ key: 'device-2', state: 'ready', sport: 'ice_hockey', confidence: 0.97 }],
    })
    expect(model.seen).toEqual([classifierInput(listing)])
  })

  it('classifies the same sides separately when the label tells two sports apart', async () => {
    const model = fakeModel((input) =>
      ok(input.includes('Hockey') ? { sport: 'ice_hockey', confidence: 0.9 } : { sport: 'football', confidence: 0.9 }),
    )
    const sides = { home: 'Sweden', away: 'Finland', title: 'Sweden ‧ Finland', group: 'XYZ Sport' }
    const response = await enrich(hub(model), [
      { key: 'a', ...sides, label: 'Hockey World Championship' },
      { key: 'b', ...sides, label: 'World Cup qualifier' },
    ])
    expect(await body(response)).toEqual({
      results: [
        { key: 'a', state: 'ready', sport: 'ice_hockey', confidence: 0.9 },
        { key: 'b', state: 'ready', sport: 'football', confidence: 0.9 },
      ],
    })
  })

  it('caches a low-confidence answer as unknown for a day, then asks again', async () => {
    let now = new Date('2026-12-05T18:00:00.000Z')
    let confidence = 0.4
    const model = fakeModel(() => ok({ sport: 'bandy', confidence }))
    const send = hub(model, { now: () => now })

    for (let attempt = 0; attempt < 2; attempt += 1) {
      expect(await body(await enrich(send, [event('k')]))).toEqual({ results: [{ key: 'k', state: 'unknown' }] })
    }
    now = new Date('2026-12-06T17:59:59.000Z')
    await enrich(send, [event('k')])
    expect(model.seen).toHaveLength(1)

    now = new Date('2026-12-06T18:00:00.000Z')
    confidence = 0.9
    expect(await body(await enrich(send, [event('k')]))).toEqual({
      results: [{ key: 'k', state: 'ready', sport: 'bandy', confidence: 0.9 }],
    })
    now = new Date('2027-06-01T00:00:00.000Z')
    await enrich(send, [event('k')])
    expect(model.seen).toHaveLength(2)
  })

  it('accepts Events without a Channel Group alongside grouped ones', async () => {
    const model = fakeModel(() => ok({ sport: 'tennis', confidence: 0.9 }))
    const response = await enrich(hub(model), [event('grouped'), event('ungrouped', { group: '' })])
    expect(await body(response)).toEqual({
      results: [
        { key: 'grouped', state: 'ready', sport: 'tennis', confidence: 0.9 },
        { key: 'ungrouped', state: 'ready', sport: 'tennis', confidence: 0.9 },
      ],
    })
    expect(model.seen).toEqual([
      classifierInput(event('grouped')),
      classifierInput(event('ungrouped', { group: '' })),
    ])
  })

  it('decides ready or unknown from the stored confidence and the current threshold', async () => {
    let now = FIXED_NOW
    const model = fakeModel(() => ok({ sport: 'floorball', confidence: 0.7 }))
    const answer = { key: 'k', state: 'ready', sport: 'floorball', confidence: 0.7 }
    expect(await body(await enrich(hub(model), [event('k')]))).toEqual({ results: [answer] })

    const stricter = hub(model, { config: { ...testConfig(), confidenceThreshold: 0.8 }, now: () => now })
    expect(await body(await enrich(stricter, [event('k')]))).toEqual({ results: [{ key: 'k', state: 'unknown' }] })
    expect(model.seen).toHaveLength(1)

    // Below the new threshold the stored answer expires like any unknown answer.
    now = new Date(FIXED_NOW.getTime() + ENRICHMENT_POLICY.unknownTtlMs)
    await enrich(stricter, [event('k')])
    expect(model.seen).toHaveLength(2)
  })

  it('answers unknown when the listing does not say which sport, stores no Sport, and asks again after a day', async () => {
    let now = FIXED_NOW
    let verdict: SportVerdict = { sport: undefined }
    const model = fakeModel(() => ok(verdict))
    // Even a threshold of 0, which labels every answer naming a Sport, does not label it.
    const send = hub(model, { config: { ...testConfig(), confidenceThreshold: 0 }, now: () => now })
    const countries = event('k', { home: 'Alphaland', away: 'Betaland', title: 'Alphaland ‧ Betaland' })

    expect(await body(await enrich(send, [countries]))).toEqual({ results: [{ key: 'k', state: 'unknown' }] })
    const { results: rows } = await env.DB.prepare('SELECT sport, confidence FROM event_enrichment').run()
    expect(rows).toEqual([{ sport: '', confidence: 0 }])

    now = new Date(FIXED_NOW.getTime() + ENRICHMENT_POLICY.unknownTtlMs - 1000)
    expect(await body(await enrich(send, [countries]))).toEqual({ results: [{ key: 'k', state: 'unknown' }] })
    expect(model.seen).toHaveLength(1)

    // Asked again after a day, the same answer stays unknown and restarts the day.
    now = new Date(FIXED_NOW.getTime() + ENRICHMENT_POLICY.unknownTtlMs)
    expect(await body(await enrich(send, [countries]))).toEqual({ results: [{ key: 'k', state: 'unknown' }] })
    expect(model.seen).toHaveLength(2)
    const stored = await env.DB.prepare('SELECT sport, confidence, last_classified_at FROM event_enrichment').run()
    expect(stored.results).toEqual([{ sport: '', confidence: 0, last_classified_at: now.toISOString() }])

    now = new Date(now.getTime() + ENRICHMENT_POLICY.unknownTtlMs)
    verdict = { sport: 'handball', confidence: 0.9 }
    expect(await body(await enrich(send, [countries]))).toEqual({
      results: [{ key: 'k', state: 'ready', sport: 'handball', confidence: 0.9 }],
    })
    expect(model.seen).toHaveLength(3)
  })

  it.each([
    ['another model', 'other/decisions\nquestion-1'],
    ['another question', 'fake/decisions\nquestion-2'],
  ])('does not reuse a ready answer from %s', async (_case, cacheIdentity) => {
    await enrich(hub(fakeModel(() => ok({ sport: 'handball', confidence: 0.9 }))), [event('k')])
    const next = { ...fakeModel(() => ok({ sport: 'football', confidence: 0.8 })), cacheIdentity }
    expect(await body(await enrich(hub(next), [event('k')]))).toEqual({
      results: [{ key: 'k', state: 'ready', sport: 'football', confidence: 0.8 }],
    })
  })

  it('leaves a failed classification pending with a backoff hint and retries after it', async () => {
    let now = FIXED_NOW
    let failing = true
    const model = fakeModel(() =>
      failing ? err(new DecisionModelTimeout(4000)) : ok({ sport: 'handball', confidence: 0.8 }),
    )
    const send = hub(model, { now: () => now })
    expect(await body(await enrich(send, [event('flaky')]))).toEqual({
      results: [{ key: 'flaky', state: 'pending', retryAfterSeconds: 60 }],
    })
    failing = false
    now = new Date(FIXED_NOW.getTime() + 30_000)
    expect(await body(await enrich(send, [event('flaky')]))).toEqual({
      results: [{ key: 'flaky', state: 'pending', retryAfterSeconds: 30 }],
    })
    expect(model.seen).toHaveLength(1)

    now = new Date(FIXED_NOW.getTime() + 60_000)
    expect(await body(await enrich(send, [event('flaky')]))).toEqual({
      results: [{ key: 'flaky', state: 'ready', sport: 'handball', confidence: 0.8 }],
    })
    expect(model.seen).toHaveLength(2)
  })

  it('does not let inputs that keep failing take the budget from the items behind them', async () => {
    const budget = ENRICHMENT_POLICY.maxClassificationsPerRequest
    const failing = Array.from({ length: budget }, (_, index) => event(`bad${index}`))
    const healthy = Array.from({ length: 3 }, (_, index) => event(`good${index}`))
    const model = fakeModel((input) =>
      input.includes('bad') ? err(new DecisionModelMalformed()) : ok({ sport: 'golf', confidence: 0.9 }),
    )
    let now = FIXED_NOW
    const send = hub(model, { now: () => now })

    const first = await results(await enrich(send, [...failing, ...healthy]))
    expect(first.map((result) => result.state)).toEqual([...failing.map(() => 'pending'), ...healthy.map(() => 'pending')])
    expect(model.seen).toHaveLength(budget)

    const second = await results(await enrich(send, [...failing, ...healthy]))
    expect(second.slice(budget).map((result) => result.state)).toEqual(['ready', 'ready', 'ready'])
    expect(model.seen).toHaveLength(budget + 3)

    // After the backoff ends, the failing inputs are tried again, behind any fresh input.
    now = new Date(FIXED_NOW.getTime() + 61_000)
    await enrich(send, [...failing, event('fresh')])
    expect(model.seen.at(budget + 3)).toBe(classifierInput(event('fresh')))
    expect(model.seen).toHaveLength(2 * budget + 3)
  })

  it('classifies at most the budget per request, in request order, with bounded concurrency', async () => {
    const model = fakeModel(() => ok({ sport: 'football', confidence: 0.9 }))
    const send = hub(model)
    const events = Array.from({ length: 15 }, (_, index) => event(`e${index}`))
    const budget = ENRICHMENT_POLICY.maxClassificationsPerRequest

    const first = await results(await enrich(send, events))
    expect(first.slice(0, budget)).toEqual(
      events.slice(0, budget).map(({ key }) => ({ key, state: 'ready', sport: 'football', confidence: 0.9 })),
    )
    expect(first.slice(budget)).toEqual(
      events.slice(budget).map(({ key }) => ({ key, state: 'pending', retryAfterSeconds: 5 })),
    )
    expect(model.seen).toHaveLength(budget)
    expect(model.peakInFlight()).toBe(ENRICHMENT_POLICY.concurrency)

    const second = await results(await enrich(send, events))
    expect(second.every((result) => result.state === 'ready')).toBe(true)
    expect(model.seen).toHaveLength(15)
  })

  it('gives every uncached item the same long hint when the model has no key', async () => {
    const model = { ...fakeModel(() => ok({ sport: 'football', confidence: 1 })), available: false }
    const events = Array.from({ length: ENRICHMENT_POLICY.maxClassificationsPerRequest + 3 }, (_, index) =>
      event(`e${index}`),
    )
    expect(await results(await enrich(hub(model), events))).toEqual(
      events.map(({ key }) => ({
        key,
        state: 'pending',
        retryAfterSeconds: ENRICHMENT_POLICY.retryAfterSeconds.modelUnavailable,
      })),
    )
    expect(model.seen).toHaveLength(0)
  })

  it('never lets a less confident answer replace a stored one while the threshold changes', async () => {
    let now = FIXED_NOW
    let answer: SportVerdict = { sport: 'football', confidence: 0.7 }
    const model = fakeModel(() => ok(answer))
    const current = hub(model, { now: () => now })
    const stricter = hub(model, { config: { ...testConfig(), confidenceThreshold: 0.8 }, now: () => now })
    expect(await results(await enrich(current, [event('k')]))).toMatchObject([{ state: 'ready', sport: 'football' }])

    // At the stricter threshold the stored 0.7 is due for a retry after a day, which answers 0.2.
    now = new Date(FIXED_NOW.getTime() + ENRICHMENT_POLICY.unknownTtlMs)
    answer = { sport: 'handball', confidence: 0.2 }
    expect(await results(await enrich(stricter, [event('k')]))).toEqual([{ key: 'k', state: 'unknown' }])
    expect(model.seen).toHaveLength(2)
    expect(await body(await enrich(current, [event('k')]))).toEqual({
      results: [{ key: 'k', state: 'ready', sport: 'football', confidence: 0.7 }],
    })
    // The retry still counts as the latest classification, so the next one waits a day.
    await enrich(stricter, [event('k')])
    expect(model.seen).toHaveLength(2)
  })

  it('never gives a short hint once it knows the model has no key, even to an input in backoff', async () => {
    const failing = fakeModel(() => err(new DecisionModelTimeout(4000)))
    expect(await results(await enrich(hub(failing), [event('backing-off')]))).toEqual([
      { key: 'backing-off', state: 'pending', retryAfterSeconds: 60 },
    ])
    const keyless = { ...fakeModel(() => ok({ sport: 'golf', confidence: 1 })), available: false }
    expect(await results(await enrich(hub(keyless), [event('backing-off'), event('fresh')]))).toEqual([
      { key: 'backing-off', state: 'pending', retryAfterSeconds: 3600 },
      { key: 'fresh', state: 'pending', retryAfterSeconds: 3600 },
    ])
  })

  it('gives every pending item the long hint when a refusal and an input failure meet', async () => {
    const model = fakeModel((input) =>
      input.includes('slow') ? err(new DecisionModelTimeout(4000)) : err(new DecisionModelRefused(429)),
    )
    expect(await results(await enrich(hub(model), [event('slow'), event('other')]))).toEqual([
      { key: 'slow', state: 'pending', retryAfterSeconds: 3600 },
      { key: 'other', state: 'pending', retryAfterSeconds: 3600 },
    ])
    // The input's own failure is still recorded; the refusal is not.
    const { results: rows } = await env.DB.prepare('SELECT failures FROM enrichment_failure').run()
    expect(rows).toEqual([{ failures: 1 }])
  })

  it('treats a refusal of the Hub as the model being unavailable, not as a bad input', async () => {
    let refusing = true
    const model = fakeModel(() =>
      refusing ? err(new DecisionModelRefused(429)) : ok({ sport: 'golf', confidence: 0.9 }),
    )
    const send = hub(model)
    const events = Array.from({ length: ENRICHMENT_POLICY.maxClassificationsPerRequest + 2 }, (_, index) =>
      event(`e${index}`),
    )
    expect(await results(await enrich(send, events))).toEqual(
      events.map(({ key }) => ({ key, state: 'pending', retryAfterSeconds: 3600 })),
    )
    // Calls already in flight finish; no new call starts after the refusal.
    expect(model.seen.length).toBeLessThanOrEqual(ENRICHMENT_POLICY.concurrency)
    const failures = await env.DB.prepare('SELECT count(*) AS n FROM enrichment_failure').first('n')
    expect(failures).toBe(0)

    // No backoff was recorded, so the next request tries again at once.
    refusing = false
    expect((await results(await enrich(send, [events[0]]))).map((result) => result.state)).toEqual(['ready'])
  })

  it('logs one line per request with failure counts by kind and no listing text', async () => {
    const log = vi.spyOn(console, 'log').mockImplementation(() => undefined)
    const model = fakeModel((input) =>
      input.includes('slow') ? err(new DecisionModelTimeout(4000)) : err(new DecisionModelRejected(502)),
    )
    await enrich(hub(model), [event('slow'), event('broken'), event('also-broken')])
    expect(log).toHaveBeenCalledTimes(1)
    const line = String(log.mock.calls[0]?.[0])
    expect(JSON.parse(line)).toEqual({
      event: 'enrich',
      items: 3,
      rejected: 0,
      hits: 0,
      backingOff: 0,
      attempts: 3,
      answered: 0,
      failures: { timeout: 1, rejected_502: 2 },
      modelUnavailable: false,
    })
    expect(line).not.toContain('slow')
  })

  it('logs a gateway 402 as a refusal, hints the long wait and records no failure', async () => {
    const log = vi.spyOn(console, 'log').mockImplementation(() => undefined)
    const spent = createGatewayDecisionModel(
      { endpoint: new URL('https://gateway.test/v1/decisions'), modelId: 'test/decisions', apiKey: 'test-key', timeoutMs: 1000 },
      () => Promise.resolve(new Response(null, { status: 402 })),
    )
    expect(await results(await enrich(hub(spent), [event('k')]))).toEqual([
      { key: 'k', state: 'pending', retryAfterSeconds: ENRICHMENT_POLICY.retryAfterSeconds.modelUnavailable },
    ])
    expect(JSON.parse(String(log.mock.calls[0]?.[0]))).toMatchObject({
      attempts: 1,
      failures: { refused_402: 1 },
      modelUnavailable: true,
    })
    expect(await env.DB.prepare('SELECT count(*) AS n FROM enrichment_failure').first('n')).toBe(0)
  })

  it('answers rejected for an item carrying a location, without sending or storing its text', async () => {
    const canary = 'canary-7f3a.invalid/live/1.ts'
    const model = fakeModel(() => ok({ sport: 'football', confidence: 0.9 }))
    const send = hub(model)
    const response = await enrich(send, [
      event('clean'),
      event('in-title', { title: `Live https://${canary}`, home: undefined }),
      event('in-group', { group: `rtmp://${canary}` }),
      event('in-key', { key: `http://${canary}` }),
      event('in-label', { label: `srt://${canary}` }),
    ])
    expect(await body(response)).toEqual({
      results: [
        { key: 'clean', state: 'ready', sport: 'football', confidence: 0.9 },
        { key: 'in-title', state: 'rejected' },
        { key: 'in-group', state: 'rejected' },
        { key: `http://${canary}`, state: 'rejected' },
        { key: 'in-label', state: 'rejected' },
      ],
    })

    const history = await send('/v1/history', {
      method: 'POST',
      body: JSON.stringify({
        records: [
          {
            id: '00000000-0000-4000-8000-000000000001',
            deviceId: 'shield',
            startedAt: '2026-12-05T19:00:00Z',
            endedAt: '2026-12-05T20:00:00Z',
            watchedSeconds: 3600,
            channelName: `https://${canary}`,
            group: 'XYZ',
          },
        ],
      }),
    })
    expect(history.status).toBe(400)
    const follows = await send('/v1/follows', {
      method: 'POST',
      body: JSON.stringify({
        follows: [{ kind: 'phrase', value: `udp://${canary}`, state: 'active', revision: 1, updatedAt: '2026-12-05T10:00:00Z' }],
      }),
    })
    expect(follows.status).toBe(400)

    expect(JSON.stringify(model.seen)).not.toContain(canary)
    for (const table of ['event_enrichment', 'enrichment_failure', 'follows', 'watch_history']) {
      const { results: rows } = await env.DB.prepare(`SELECT * FROM ${table}`).run()
      expect(JSON.stringify(rows)).not.toContain(canary)
    }
  })

  it.each([
    ['an unknown field', { events: [event('a', { startsAt: '2026-12-05T19:00:00Z' })] }],
    ['repeated keys', { events: [event('a'), event('a')] }],
    ['no events', { events: [] }],
    ['too many events', { events: Array.from({ length: 201 }, (_, index) => event(`k${index}`)) }],
    ['a title over 300 bytes', { events: [event('a', { title: 'x'.repeat(301) })] }],
    ['a title over 300 bytes in multi-byte text', { events: [event('a', { title: 'ö'.repeat(151) })] }],
    ['a control character', { events: [event('a', { group: 'XYZ\nSport' })] }],
    ['a C1 control character', { events: [event('a', { title: 'XYZ\u0085Sport' })] }],
    ['an empty title', { events: [event('a', { title: '' })] }],
  ])('rejects %s with 400 invalid_request', async (_case, request) => {
    const model = fakeModel(() => ok({ sport: 'football', confidence: 1 }))
    const response = await hub(model)('/v1/events/enrich', { method: 'POST', body: JSON.stringify(request) })
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
    expect(model.seen).toHaveLength(0)
  })

  it('never echoes the name of an unknown field', async () => {
    const response = await enrich(hub(fakeModel(() => ok({ sport: 'golf', confidence: 1 }))), [
      event('a', { 'canary-4b1d': 'x' }),
    ])
    expect(response.status).toBe(400)
    const text = await response.text()
    expect(text).not.toContain('canary-4b1d')
    expect(JSON.parse(text)).toEqual({
      error: {
        code: 'invalid_request',
        message: 'body does not match the contract',
        issues: [{ path: 'events.0', message: 'has a field that is not in the contract' }],
      },
    })
  })

  it('accepts a title of exactly 300 bytes in multi-byte text', async () => {
    const response = await enrich(hub(fakeModel(() => ok({ sport: 'golf', confidence: 1 }))), [
      event('a', { title: 'ö'.repeat(150) }),
    ])
    expect(response.status).toBe(200)
  })

  it('rejects bodies that are not JSON, not declared as JSON, or too large', async () => {
    const send = hub(fakeModel(() => ok({ sport: 'football', confidence: 1 })))
    const notJson = await send('/v1/events/enrich', { method: 'POST', body: '{' })
    expect(notJson.status).toBe(400)
    expect(await body(notJson)).toMatchObject({ error: { code: 'invalid_json' } })

    const wrongType = await send('/v1/events/enrich', {
      method: 'POST',
      headers: { 'content-type': 'text/plain' },
      body: '{}',
    })
    expect(wrongType.status).toBe(415)

    const huge = await send('/v1/events/enrich', { method: 'POST', body: ' '.repeat(300 * 1024) })
    expect(huge.status).toBe(413)
    expect(await body(huge)).toMatchObject({ error: { code: 'payload_too_large' } })
  })
})

describe('enrichment cache races', () => {
  const model = fakeModel(() => ok({ sport: 'football', confidence: 1 }))
  const keyOf = async (title: string) => (await cacheKeyOf(model))(classifierInput({ title, group: 'XYZ' }))
  const answer = async (overrides: Partial<StoredAnswer> = {}): Promise<StoredAnswer> => ({
    key: await keyOf('A ‧ B'),
    sport: 'football',
    confidence: 0.3,
    lastClassifiedAt: '2026-12-05T18:00:00.000Z',
    ...overrides,
  })
  const record = (cache: EnrichmentCache, answers: StoredAnswer[]) =>
    cache.record({
      answers,
      failed: [],
      failedAt: '2026-12-05T18:00:00.000Z',
      attempted: answers.map(({ key }) => key),
    })
  const storedValues = async (cache: EnrichmentCache, key: StoredAnswer['key']) =>
    [...(await cache.lookup([key])).answers.values()]
  const item = { kind: 'event', key: 'mine', text: { title: 'A ‧ B', group: 'XYZ' } } as const

  /** A cache where `other` is committed after this request's lookup and before its record. */
  const racingWith = (cache: EnrichmentCache, other: StoredAnswer): EnrichmentCache => ({
    async lookup(keys) {
      const snapshot = await cache.lookup(keys)
      await record(cache, [other])
      return snapshot
    },
    record: (outcome) => cache.record(outcome),
  })

  it('reports the stored answer when another request stored a more confident one first', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    const winner = await answer({ sport: 'ice_hockey', confidence: 0.95 })
    const { results } = await enrichEvents([item], {
      cache: racingWith(cache, winner),
      model: fakeModel(() => ok({ sport: 'football', confidence: 0.7 })),
      confidenceThreshold: 0.6,
      now: () => FIXED_NOW,
      policy: ENRICHMENT_POLICY,
    })
    expect(results).toEqual([{ key: 'mine', state: 'ready', sport: 'ice_hockey', confidence: 0.95 }])
  })

  it('reports an answer another device committed when this request’s attempt failed', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    const winner = await answer({ sport: 'bandy', confidence: 0.9 })
    const { results } = await enrichEvents([item], {
      cache: racingWith(cache, winner),
      model: fakeModel(() => err(new DecisionModelTimeout(4000))),
      confidenceThreshold: 0.6,
      now: () => FIXED_NOW,
      policy: ENRICHMENT_POLICY,
    })
    expect(results).toEqual([{ key: 'mine', state: 'ready', sport: 'bandy', confidence: 0.9 }])
  })

  it('hints the backoff D1 enforces after two requests time out on one key at once', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    const key = await keyOf('A ‧ B')
    // The other device's timeout is committed after this request's lookup.
    const racing: EnrichmentCache = {
      async lookup(keys) {
        const snapshot = await cache.lookup(keys)
        await cache.record({ answers: [], failed: [key], failedAt: FIXED_NOW.toISOString(), attempted: [key] })
        return snapshot
      },
      record: (outcome) => cache.record(outcome),
    }
    const timingOut = fakeModel(() => err(new DecisionModelTimeout(4000)))
    const deps = (overrides: { cache: EnrichmentCache; now: Date }) => ({
      cache: overrides.cache,
      model: timingOut,
      confidenceThreshold: 0.6,
      now: () => overrides.now,
      policy: ENRICHMENT_POLICY,
    })
    const second = await enrichEvents([item], deps({ cache: racing, now: FIXED_NOW }))
    // Two consecutive failures: the second backoff step, 120 s.
    expect(second.results).toEqual([{ key: 'mine', state: 'pending', retryAfterSeconds: 120 }])

    // A device that waits exactly that long is attempted; one second sooner it is held.
    const held = await enrichEvents([item], deps({ cache, now: new Date(FIXED_NOW.getTime() + 119_000) }))
    expect(held.results).toEqual([{ key: 'mine', state: 'pending', retryAfterSeconds: 1 }])
    expect(timingOut.seen).toHaveLength(1)
    await enrichEvents([item], deps({ cache, now: new Date(FIXED_NOW.getTime() + 120_000) }))
    expect(timingOut.seen).toHaveLength(2)
  })

  it('keeps the most confident answer ever stored and the latest time, in either write order', async () => {
    const confident = { sport: 'football', confidence: 0.7, lastClassifiedAt: '2026-12-05T18:00:00.000Z' } as const
    const weaker = { sport: 'handball', confidence: 0.2, lastClassifiedAt: '2026-12-06T18:00:00.000Z' } as const
    const expected = { sport: 'football', confidence: 0.7, lastClassifiedAt: '2026-12-06T18:00:00.000Z' }
    for (const [title, order] of [
      ['A', [confident, weaker]],
      ['B', [weaker, confident]],
    ] as const) {
      const cache = createD1EnrichmentCache(env.DB)
      const key = await keyOf(title)
      for (const write of order) {
        await record(cache, [{ key, ...write }])
      }
      expect(await storedValues(cache, key)).toEqual([{ key, ...expected }])
    }
  })

  it('keeps an answer naming a Sport over one naming none, in either write order, even at confidence 0', async () => {
    const none = { sport: undefined, confidence: 0, lastClassifiedAt: '2026-12-06T18:00:00.000Z' } as const
    for (const confidence of [0.4, 0]) {
      const named = { sport: 'bandy', confidence, lastClassifiedAt: '2026-12-05T18:00:00.000Z' } as const
      for (const order of [
        [named, none],
        [none, named],
      ] as const) {
        const title = `A ${confidence} ${order[0].sport ?? 'none'} first`
        const cache = createD1EnrichmentCache(env.DB)
        const key = await keyOf(title)
        for (const write of order) {
          await record(cache, [{ key, ...write }])
        }
        expect(await storedValues(cache, key)).toEqual([{ key, ...named, lastClassifiedAt: none.lastClassifiedAt }])
        // At a threshold of 0 the stored Sport labels the Event, with no model call.
        const unused = fakeModel(() => ok({ sport: 'golf', confidence: 1 }))
        const { results } = await enrichEvents([{ ...item, text: { title, group: 'XYZ' } }], {
          cache,
          model: unused,
          confidenceThreshold: 0,
          now: () => FIXED_NOW,
          policy: ENRICHMENT_POLICY,
        })
        expect(results).toEqual([{ key: 'mine', state: 'ready', sport: 'bandy', confidence }])
        expect(unused.seen).toHaveLength(0)
      }
    }
  })

  it('breaks a confidence tie by the lower Sport id, in either write order', async () => {
    for (const [title, first, second] of [
      ['A', 'tennis', 'golf'],
      ['B', 'golf', 'tennis'],
    ] as const) {
      const cache = createD1EnrichmentCache(env.DB)
      const key = await keyOf(title)
      await record(cache, [await answer({ key, sport: first, confidence: 0.8 })])
      const [stored] = (await record(cache, [await answer({ key, sport: second, confidence: 0.8 })])).answers.values()
      expect(stored?.sport).toBe('golf')
    }
  })
})
