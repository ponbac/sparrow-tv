import { env } from 'cloudflare:workers'
import { describe, expect, it } from 'vitest'
import { createD1EnrichmentCache } from '../src/d1-enrichment-cache'
import { DecisionModelMalformed, DecisionModelTimeout } from '../src/decision-model'
import { cacheKey, ENRICHMENT_POLICY, type CachedEnrichment } from '../src/enrichment'
import { classifierInput } from '../src/event'
import { err, ok } from '../src/result'
import { SPORT_IDS } from '../src/sport'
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

  it.each([
    ['another model', { modelId: 'other/decisions' }],
    ['another prompt version', { promptVersion: 2 }],
  ])('does not reuse a ready answer from %s', async (_case, change) => {
    await enrich(hub(fakeModel(() => ok({ sport: 'handball', confidence: 0.9 }))), [event('k')])
    const next = { ...fakeModel(() => ok({ sport: 'football', confidence: 0.8 })), ...change }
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

  it('answers rejected for an item carrying a location, without sending or storing its text', async () => {
    const canary = 'canary-7f3a.invalid/live/1.ts'
    const model = fakeModel(() => ok({ sport: 'football', confidence: 0.9 }))
    const send = hub(model)
    const response = await enrich(send, [
      event('clean'),
      event('in-title', { title: `Live https://${canary}`, home: undefined }),
      event('in-group', { group: `rtmp://${canary}` }),
      event('in-key', { key: `http://${canary}` }),
    ])
    expect(await body(response)).toEqual({
      results: [
        { key: 'clean', state: 'ready', sport: 'football', confidence: 0.9 },
        { key: 'in-title', state: 'rejected' },
        { key: 'in-group', state: 'rejected' },
        { key: `http://${canary}`, state: 'rejected' },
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
    ['an unknown field', { events: [event('a', { streamUrl: 'x' })] }],
    ['a start time, which is not part of the contract', { events: [event('a', { startsAt: '2026-12-05T19:00:00Z' })] }],
    ['repeated keys', { events: [event('a'), event('a')] }],
    ['no events', { events: [] }],
    ['too many events', { events: Array.from({ length: 201 }, (_, index) => event(`k${index}`)) }],
    ['a title over 300 bytes', { events: [event('a', { title: 'x'.repeat(301) })] }],
    ['a title over 300 bytes in multi-byte text', { events: [event('a', { title: 'ö'.repeat(151) })] }],
    ['a control character', { events: [event('a', { group: 'XYZ\nSport' })] }],
  ])('rejects %s with 400 invalid_request', async (_case, request) => {
    const model = fakeModel(() => ok({ sport: 'football', confidence: 1 }))
    const response = await hub(model)('/v1/events/enrich', { method: 'POST', body: JSON.stringify(request) })
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
    expect(model.seen).toHaveLength(0)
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

describe('D1 enrichment cache', () => {
  const model = fakeModel(() => ok({ sport: 'football', confidence: 1 }))
  const keyOf = (title: string) => cacheKey(classifierInput({ title, group: 'XYZ' }), model)
  const entry = async (overrides: Partial<CachedEnrichment> = {}): Promise<CachedEnrichment> => ({
    key: await keyOf('A ‧ B'),
    state: 'unknown',
    sport: 'football',
    confidence: 0.3,
    model: 'fake/decisions',
    promptVersion: 1,
    classifiedAt: '2026-12-05T18:00:00.000Z',
    ...overrides,
  })
  const record = (cache: ReturnType<typeof createD1EnrichmentCache>, answers: CachedEnrichment[]) =>
    cache.record({ answers, failed: [], failedAt: '2026-12-05T18:00:00.000Z' })

  it('never downgrades a ready answer to unknown, whichever device writes last', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    const ready = await entry({ state: 'ready', confidence: 0.95 })
    await record(cache, [ready])
    await record(cache, [await entry({ sport: 'handball', classifiedAt: '2026-12-05T18:00:01.000Z' })])
    expect([...(await cache.lookup([ready.key])).answers.values()]).toEqual([ready])
  })

  it('upgrades an unknown answer when a ready one arrives later', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    await record(cache, [await entry()])
    const ready = await entry({ state: 'ready', sport: 'bandy', confidence: 0.9 })
    await record(cache, [ready])
    expect([...(await cache.lookup([ready.key])).answers.values()]).toEqual([ready])
  })

  it('accepts every Sport id the Hub can return', async () => {
    const cache = createD1EnrichmentCache(env.DB)
    const entries = await Promise.all(SPORT_IDS.map(async (sport) => entry({ key: await keyOf(sport), sport })))
    await record(cache, entries)
    const { answers } = await cache.lookup(entries.map(({ key }) => key))
    expect([...answers.values()].map(({ sport }) => sport).sort()).toEqual([...SPORT_IDS].sort())
  })
})
