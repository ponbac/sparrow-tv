import { env } from 'cloudflare:workers'
import { describe, expect, it } from 'vitest'
import { ok } from '../src/result'
import { body, fakeModel, hub } from './support'

const send = hub(fakeModel(() => ok({ sport: 'football', confidence: 1 })))
const post = (follows: readonly unknown[]) =>
  send('/v1/follows', { method: 'POST', body: JSON.stringify({ follows }) })
const merged = async (follows: readonly unknown[]) =>
  (await (await post(follows)).json<{ follows: unknown[] }>()).follows
const list = async () => (await (await send('/v1/follows')).json<{ follows: unknown[] }>()).follows

const follow = (kind: string, value: string, state: string, revision: number, extra: Record<string, unknown> = {}) => ({
  kind,
  ...extra,
  value,
  state,
  revision,
  updatedAt: '2026-12-01T10:00:00.000Z',
})

describe('/v1/follows', () => {
  it('starts empty', async () => {
    const response = await send('/v1/follows')
    expect(response.status).toBe(200)
    expect(await body(response)).toEqual({ follows: [] })
  })

  it('returns the stored item for each posted item and keeps other devices’ additions', async () => {
    await post([follow('team', 'Färjestad BK', 'active', 1)])
    expect(await merged([follow('sport', 'bandy', 'active', 1), follow('team', 'FARJESTAD BK', 'active', 1)])).toEqual([
      follow('sport', 'bandy', 'active', 1),
      follow('team', 'Färjestad BK', 'active', 1),
    ])
    expect(await list()).toEqual([follow('sport', 'bandy', 'active', 1), follow('team', 'Färjestad BK', 'active', 1)])
  })

  it('orders edits by revision, not by device clock', async () => {
    const unfollow = follow('phrase', 'Allsvenskan', 'removed', 2)
    await post([unfollow])
    const fastClock = { ...follow('phrase', 'Allsvenskan', 'active', 1), updatedAt: '2030-01-01T00:00:00.000Z' }
    expect(await merged([fastClock])).toEqual([unfollow])
    const refollow = follow('phrase', 'Allsvenskan', 'active', 3)
    expect(await merged([refollow])).toEqual([refollow])
  })

  it.each([
    ['only in updatedAt', { updatedAt: '2026-12-01T10:00:00.000Z' }, { updatedAt: '2026-12-02T10:00:00.000Z' }],
    ['only in display value', { value: 'AIK' }, { value: 'aik' }],
  ])('converges on equal revision and state differing %s, in either order', async (_case, lower, higher) => {
    const loser = { ...follow('team', 'AIK', 'active', 5), ...lower }
    const winner = { ...follow('team', 'AIK', 'active', 5), ...higher }
    expect(await merged([winner])).toEqual([winner])
    expect(await merged([loser])).toEqual([winner])
    await env.DB.prepare('DELETE FROM follows').run()
    expect(await merged([loser])).toEqual([loser])
    expect(await merged([winner])).toEqual([winner])
  })

  it('lets removed win an equal revision whatever order the writes arrive in', async () => {
    const added = follow('team', 'AIK', 'active', 4)
    const removed = follow('team', 'aik', 'removed', 4)
    await post([added, removed])
    const forward = await list()
    expect(forward).toEqual([removed])

    await post([follow('team', 'Djurgården', 'removed', 4)])
    await post([follow('team', 'Djurgården', 'active', 4)])
    expect(await list()).toContainEqual(follow('team', 'Djurgården', 'removed', 4))
  })

  it('identifies a channel Follow by its exact group and normalized value', async () => {
    await post([
      follow('channel', 'xyz sport 1', 'active', 1, { group: 'XYZ SE' }),
      follow('channel', 'XYZ Sport 1', 'active', 1, { group: 'XYZ NO' }),
      follow('channel', 'XYZ  SPORT 1', 'removed', 2, { group: 'XYZ SE' }),
    ])
    expect(await list()).toEqual([
      follow('channel', 'XYZ Sport 1', 'active', 1, { group: 'XYZ NO' }),
      follow('channel', 'XYZ  SPORT 1', 'removed', 2, { group: 'XYZ SE' }),
    ])
  })

  it('keeps a channel Follow without a Channel Group apart from every other Follow', async () => {
    const ungrouped = follow('channel', 'Wimbledon', 'active', 1, { group: '' })
    const team = follow('team', 'Wimbledon', 'removed', 3)
    const phrase = follow('phrase', 'Wimbledon', 'active', 2)
    expect(await merged([ungrouped, team, phrase])).toEqual([ungrouped, team, phrase])
    expect(await list()).toEqual([ungrouped, phrase, team])
  })

  it('reads stored Follows without applying the wire limits', async () => {
    // A row that a later, tighter wire limit would reject must still be listed.
    await env.DB.prepare(
      `INSERT INTO follows (kind, channel_group, value_key, value, state, revision, updated_at)
       VALUES ('phrase', '', 'long', ?1, 'active', 1, '2026-12-01T10:00:00.000Z')`,
    )
      .bind('x'.repeat(400))
      .run()
    expect(await list()).toEqual([follow('phrase', 'x'.repeat(400), 'active', 1)])
  })

  it.each([
    ['a sport Follow outside the Sport set', follow('sport', 'quidditch', 'active', 1)],
    ['an unknown kind', follow('competition', 'Allsvenskan', 'active', 1)],
    ['a channel Follow without a group', follow('channel', 'XYZ Sport 1', 'active', 1)],
    ['a group on a team Follow', follow('team', 'AIK', 'active', 1, { group: 'XYZ' })],
    ['a missing revision', { kind: 'team', value: 'AIK', state: 'active', updatedAt: '2026-12-01T10:00:00Z' }],
    ['a negative revision', follow('team', 'AIK', 'active', -1)],
    ['a C1 control character', follow('team', 'AIK\u0085', 'active', 1)],
    ['an unknown state', follow('team', 'AIK', 'paused', 1)],
    ['an unknown field', { ...follow('team', 'AIK', 'active', 1), source: 'x' }],
  ])('rejects %s with 400 invalid_request and stores nothing', async (_case, invalid) => {
    const response = await post([follow('team', 'Djurgården', 'active', 1), invalid])
    expect(response.status).toBe(400)
    expect(await body(response)).toMatchObject({ error: { code: 'invalid_request' } })
    expect(await list()).toEqual([])
  })
})
