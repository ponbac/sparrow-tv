import { env, exports } from 'cloudflare:workers'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { handleRequest } from '../src/app'
import { parseHubConfig } from '../src/config'

// These go through the real Worker entry point and composition root.
const worker = (path: string, init: RequestInit = {}) =>
  exports.default.fetch(new Request(`https://hub.test${path}`, init))

const enrichBody = JSON.stringify({
  events: [
    {
      key: 'event-1',
      title: 'Örebro SK ‧ Gefle IF XYZ 1',
      home: 'Örebro SK',
      away: 'Gefle IF',
      group: 'XYZ Sport',
    },
  ],
})

afterEach(() => {
  vi.restoreAllMocks()
})

describe('Hub entry point', () => {
  it('answers /health without a token', async () => {
    const response = await worker('/health')
    expect(response.status).toBe(200)
    expect(await response.json()).toEqual({ status: 'ok' })
  })

  it.each([
    ['no header', undefined],
    ['an unknown token', 'Bearer not-a-device-token'],
    ['another scheme', 'Basic device-token-one'],
    ['a bare token', 'device-token-one'],
  ])('rejects %s with 401 unauthorized', async (_case, authorization) => {
    const response = await worker('/v1/follows', {
      headers: authorization === undefined ? {} : { authorization },
    })
    expect(response.status).toBe(401)
    expect(await response.json()).toEqual({
      error: { code: 'unauthorized', message: 'a valid Bearer token is required' },
    })
  })

  it('accepts every configured device token', async () => {
    for (const token of ['device-token-one', 'device-token-two']) {
      const response = await worker('/v1/follows', { headers: { authorization: `Bearer ${token}` } })
      expect(response.status).toBe(200)
    }
  })

  it('returns pending and caches nothing when the decision model has no API key', async () => {
    const response = await worker('/v1/events/enrich', {
      method: 'POST',
      headers: { authorization: 'Bearer device-token-one', 'content-type': 'application/json' },
      body: enrichBody,
    })
    expect(response.status).toBe(200)
    expect(await response.json()).toEqual({
      results: [{ key: 'event-1', state: 'pending', retryAfterSeconds: 3600 }],
    })
    const cached = await env.DB.prepare('SELECT count(*) AS n FROM event_enrichment').first('n')
    expect(cached).toBe(0)
  })

  it('logs a defect with enough detail to tell a missing table, and no request content', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    await env.DB.prepare('DROP TABLE follows').run()
    const response = await worker('/v1/follows', { headers: { authorization: 'Bearer device-token-one' } })
    expect(response.status).toBe(500)
    expect(await response.json()).toEqual({ error: { code: 'internal', message: 'internal error' } })
    expect(log.mock.calls.map(([line]) => JSON.parse(String(line)) as unknown)).toEqual([
      { event: 'unhandled', route: '/v1/follows', error: 'Error', detail: ['no such table: follows', 'SQLITE_ERROR'] },
    ])
  })

  it('distinguishes unknown routes from unsupported methods after authentication', async () => {
    const authorization = 'Bearer device-token-one'
    const missing = await worker('/v1/playlists', { headers: { authorization } })
    expect(missing.status).toBe(404)
    expect(await missing.json()).toMatchObject({ error: { code: 'not_found' } })

    const wrongMethod = await worker('/v1/events/enrich', { headers: { authorization } })
    expect(wrongMethod.status).toBe(405)
    expect(wrongMethod.headers.get('allow')).toBe('POST')
    expect(await wrongMethod.json()).toMatchObject({ error: { code: 'method_not_allowed' } })
  })
})

describe('configuration', () => {
  const digest = 'd9c51d6b096656868a0a771beab0a36f278e46ca1cdf951e26e8e217558ba4b3'

  it.each([
    ['token digests are invalid', { HUB_TOKEN_DIGESTS: 'not-a-digest' }],
    ['classifications exceed the subrequest-safe cap', { HUB_TOKEN_DIGESTS: digest, ENRICH_MAX_CLASSIFICATIONS: '41' }],
    ['the endpoint is not HTTPS', { HUB_TOKEN_DIGESTS: digest, DECISION_ENDPOINT: 'http://gateway.test/v1/decisions' }],
  ])('keeps /health up but refuses protected routes when %s', async (_case, environment) => {
    const misconfigured = () => {
      const config = parseHubConfig(environment)
      if (config instanceof Error) {
        return config
      }
      throw new Error('expected the configuration to be rejected')
    }
    const health = await handleRequest(new Request('https://hub.test/health'), misconfigured)
    expect(health.status).toBe(200)

    const response = await handleRequest(
      new Request('https://hub.test/v1/follows', { headers: { authorization: 'Bearer x' } }),
      misconfigured,
    )
    expect(response.status).toBe(500)
    expect(await response.json()).toEqual({
      error: { code: 'misconfigured', message: 'the Hub is not configured' },
    })
  })
})
