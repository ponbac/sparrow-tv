import { applyD1Migrations } from 'cloudflare:test'
import { env } from 'cloudflare:workers'
import { describe, expect, it } from 'vitest'
import { ok } from '../src/result'
import { body, fakeModel, hub } from './support'

const send = hub(fakeModel(() => ok({ sport: 'football', confidence: 1 })))

const record = (n: number, overrides: Record<string, unknown> = {}) => ({
  id: `abcdef00-0000-4000-8000-${String(n).padStart(12, '0')}`,
  deviceId: 'shield-livingroom',
  startedAt: '2026-12-05T19:00:00Z',
  endedAt: '2026-12-05T20:45:00Z',
  watchedSeconds: 5400,
  channelName: `XYZ Sport ${n}`,
  group: 'XYZ Sport',
  ...overrides,
})

// The Hub returns whole-second inputs in millisecond form.
const millis = (timestamp: string) => timestamp.replace(/Z$/, '.000Z')
const stored = (n: number, overrides: Record<string, unknown> = {}) => {
  const sent = record(n, overrides)
  return { ...sent, startedAt: millis(sent.startedAt), endedAt: millis(sent.endedAt) }
}

const post = (records: readonly unknown[]) =>
  send('/v1/history', { method: 'POST', body: JSON.stringify({ records }) })

type Page = { records: unknown[]; cursor: string; hasMore: boolean }
const page = async (query = '') => (await send(`/v1/history${query}`)).json<Page>()

describe('/v1/history', () => {
  it('appends immutably by id and serves each record once in insertion order', async () => {
    const withEvent = {
      subject: {
        title: 'Malmö FF ‧ AIK XYZ 1',
        home: 'Malmö FF',
        away: 'AIK',
        label: 'Allsvenskan',
        sport: 'football',
        startsAt: '2026-12-05T19:00:00Z',
      },
    }
    const storedEvent = { subject: { ...withEvent.subject, startsAt: '2026-12-05T19:00:00.000Z' } }
    expect(await body(await post([record(1), record(2, withEvent)]))).toEqual({
      results: [
        { status: 'inserted', record: stored(1) },
        { status: 'inserted', record: stored(2, storedEvent) },
      ],
    })
    // A re-post never updates: it returns the record as first stored.
    const changed = record(2, { watchedSeconds: 10, channelName: 'Changed' })
    expect(
      await body(await post([changed, record(3), { ...record(1), id: record(1).id.toUpperCase() }])),
    ).toEqual({
      results: [
        { status: 'duplicate', record: stored(2, storedEvent) },
        { status: 'inserted', record: stored(3) },
        { status: 'duplicate', record: stored(1) },
      ],
    })

    const all = await page()
    expect(all.records).toEqual([stored(1), stored(2, storedEvent), stored(3)])
    expect(all.hasMore).toBe(false)
  })

  it('accepts a record from a Channel without a Channel Group alongside grouped ones', async () => {
    expect(await body(await post([record(1), record(2, { group: '' })]))).toEqual({
      results: [
        { status: 'inserted', record: stored(1) },
        { status: 'inserted', record: stored(2, { group: '' }) },
      ],
    })
  })

  it('rejects a well-formed cursor past the newest record, as after a database reset', async () => {
    await post([1, 2, 3].map((n) => record(n)))
    const caughtUp = await page()
    expect(caughtUp.records).toHaveLength(3)
    await env.DB.prepare('DELETE FROM watch_history').run()
    await post([record(4)])
    // The kept cursor points at a position this database never issued.
    const response = await send(`/v1/history?after=${caughtUp.cursor}`)
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
  })

  it('refuses a cursor from before the database was recreated, though its position is reused', async () => {
    await post([record(1)])
    const kept = await page()
    expect(kept.records).toEqual([stored(1)])

    // Recreate the database from scratch, sequence counter included, as a new D1 would be.
    const { results: tables } = await env.DB.prepare(
      `SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_cf_%'`,
    ).run<{ name: string }>()
    await env.DB.batch([
      ...tables.map(({ name }) => env.DB.prepare(`DROP TABLE "${name}"`)),
      env.DB.prepare('DELETE FROM sqlite_sequence'),
    ])
    await applyD1Migrations(env.DB, env.TEST_MIGRATIONS)
    await post([record(2), record(3)])

    // Position 1 exists again, but it is record 2 in a new generation.
    const response = await send(`/v1/history?after=${kept.cursor}`)
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
    expect((await page()).records).toEqual([stored(2), stored(3)])
  })

  it('pages with an opaque cursor that a device can keep to pull only new records', async () => {
    await post([1, 2, 3, 4, 5].map((n) => record(n)))
    const first = await page('?limit=2')
    expect(first.records).toEqual([stored(1), stored(2)])
    expect(first.hasMore).toBe(true)

    const second = await page(`?after=${first.cursor}&limit=2`)
    expect(second.records).toEqual([stored(3), stored(4)])
    const third = await page(`?after=${second.cursor}&limit=2`)
    expect(third.records).toEqual([stored(5)])
    expect(third.hasMore).toBe(false)

    const caughtUp = await page(`?after=${third.cursor}`)
    expect(caughtUp).toEqual({ records: [], cursor: third.cursor, hasMore: false })

    // Uploaded days late: still after the cursor, because paging follows server insertion.
    const late = { startedAt: '2026-11-28T19:00:00Z', endedAt: '2026-11-28T20:00:00Z', watchedSeconds: 3000 }
    await post([record(6, late)])
    expect((await page(`?after=${third.cursor}`)).records).toEqual([stored(6, late)])
  })

  it.each([
    ['a cursor the Hub did not issue', '?after=bm90LWEtY3Vyc29y'],
    ['a well-formed cursor past the newest record', '?after=aDEuOTk'],
    ['a zero limit', '?limit=0'],
    ['a limit above 500', '?limit=501'],
    ['an unknown parameter', '?since=2026-12-01'],
    ['a repeated parameter', '?limit=1&limit=2'],
  ])('rejects %s with 400 invalid_request', async (_case, query) => {
    const response = await send(`/v1/history${query}`)
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
  })

  it.each([
    ['an end before the start', record(1, { endedAt: '2026-12-05T18:00:00Z' })],
    ['more watched seconds than the span', record(1, { watchedSeconds: 6301 })],
    ['fractional watched seconds', record(1, { watchedSeconds: 10.5 })],
    ['a subject without a title', record(1, { subject: { home: 'A', away: 'B' } })],
    ['a URL in the subject', record(1, { subject: { title: 'A', label: 'see rtsp://x' } })],
    ['a Channel name over 300 bytes', record(1, { channelName: 'ö'.repeat(151) })],
    ['an id that is not a UUID', record(1, { id: 'watch-1' })],
    ['a URL in the Channel name', record(1, { channelName: 'http://provider.test/live/1.ts' })],
    ['an unknown field', record(1, { playbackSource: 'x' })],
    ['a sport outside the Sport set', record(1, { subject: { title: 'A', sport: 'quidditch' } })],
    ['a C1 control character', record(1, { channelName: 'XYZ\u009bSport' })],
  ])('rejects a record with %s and stores nothing', async (_case, invalid) => {
    const response = await post([record(2), invalid])
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
    expect((await page()).records).toEqual([])
  })
})
