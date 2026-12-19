import { env } from 'cloudflare:workers'
import { describe, expect, it } from 'vitest'
import {
  createGatewayDecisionModel,
  type Fetch,
  type GatewayDecisionModelSettings,
} from '../src/decision-model'
import { classifierInput } from '../src/event'
import { SPORT_IDS } from '../src/sport'

const settings: GatewayDecisionModelSettings = {
  endpoint: new URL('https://gateway.test/v1/decisions'),
  modelId: 'openai/gpt-6-luna-decisions',
  apiKey: 'test-gateway-key',
  timeoutMs: 50,
}

const event = classifierInput({
  title: 'Paris FC ‧ Le Mans XYZ 5',
  home: 'Paris FC',
  away: 'Le Mans',
  group: 'XYZ SE',
})

const answering = (status: number, payload: unknown) => {
  const requests: Request[] = []
  const fetch: Fetch = (request) => {
    requests.push(request)
    return Promise.resolve(Response.json(payload, { status }))
  }
  return { fetch, requests }
}

const sportAnswer = (choice: string, confidence: number) => ({
  answers: [{ type: 'choice', name: 'sport', choice, confidence, probabilities: [] }],
  model: 'openai/gpt-6-luna-decisions',
  usage: { input_tokens: 495, output_tokens: 0, total_tokens: 495 },
})

describe('gateway decision model', () => {
  it('posts the classifier input as data and one sport question with fixed instructions', async () => {
    const transport = answering(200, sportAnswer('football', 0.93))
    const model = createGatewayDecisionModel(settings, transport.fetch)
    const result = await model.classifySport(event)

    expect(result).toEqual({ ok: true, value: { sport: 'football', confidence: 0.93 } })
    const [request] = transport.requests
    expect(request?.method).toBe('POST')
    expect(request?.url).toBe('https://gateway.test/v1/decisions')
    expect(request?.headers.get('authorization')).toBe('Bearer test-gateway-key')
    expect(request?.redirect).toBe('manual')
    const sent = await request?.json<{
      model: string
      input: string
      questions: { type: string; name: string; choices: { value: string; description: string }[] }[]
    }>()
    expect(sent?.model).toBe('openai/gpt-6-luna-decisions')
    expect(sent?.input).toBe(event)
    expect(sent?.questions).toHaveLength(1)
    expect(sent?.questions[0]?.type).toBe('choice')
    expect(JSON.stringify(sent?.questions)).not.toContain('Paris FC')
    // Every Sport, then the one choice that is not a Sport.
    expect(sent?.questions[0]?.choices.map((choice) => choice.value)).toEqual([...SPORT_IDS, 'unstated'])
    // The cache identity is exactly what was sent apart from the input, so any change to
    // the model id, instructions or a choice description changes every cache key.
    expect(sent).toEqual({ ...(JSON.parse(model.cacheIdentity) as object), input: event })
  })

  it('reads the unstated choice as an answer that names no Sport', async () => {
    const transport = answering(200, sportAnswer('unstated', 0.97))
    const result = await createGatewayDecisionModel(settings, transport.fetch).classifySport(event)
    expect(result).toEqual({ ok: true, value: { sport: undefined } })
  })

  it('has a new cache identity since the unstated choice, so every listing is asked again', async () => {
    const model = createGatewayDecisionModel(settings, answering(200, {}).fetch)
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(model.cacheIdentity)))
    const hex = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('')
    // The identity of the question before the unstated choice, with these settings.
    expect(hex).not.toBe('4426ddaac8a3683af0f32acff8eb79ff0ac9b341ad14da0076e1bb0e785213da')
  })

  it.each([
    ['a non-success status', answering(503, { error: 'busy' }), 'DecisionModelRejected'],
    ['a redirect, which is not followed', answering(302, {}), 'DecisionModelRejected'],
    ['an invalid key', answering(401, {}), 'DecisionModelRefused'],
    ['a key without access', answering(403, {}), 'DecisionModelRefused'],
    ['a rate limit', answering(429, {}), 'DecisionModelRefused'],
    ['a choice outside the Sport set', answering(200, sportAnswer('quidditch', 0.9)), 'DecisionModelMalformed'],
    ['no sport answer', answering(200, { answers: [] }), 'DecisionModelMalformed'],
    ['a confidence above 1', answering(200, sportAnswer('football', 1.5)), 'DecisionModelMalformed'],
    ['a confidence that is not a number', answering(200, { answers: [{ type: 'choice', name: 'sport', choice: 'football', confidence: '0.9' }] }), 'DecisionModelMalformed'],
    ['an answer of another type', answering(200, { answers: [{ type: 'predicate', name: 'sport', choice: 'football', confidence: 0.9 }] }), 'DecisionModelMalformed'],
    ['a body that is not JSON', { fetch: () => Promise.resolve(new Response('<html>', { status: 200 })), requests: [] }, 'DecisionModelMalformed'],
  ])('returns an error value for %s', async (_case, transport, tag) => {
    const result = await createGatewayDecisionModel(settings, transport.fetch).classifySport(event)
    expect(result.ok ? undefined : result.error._tag).toBe(tag)
  })

  it('refuses the Hub, with the status, when credits are spent or a spend cap is hit', async () => {
    const result = await createGatewayDecisionModel(settings, answering(402, {}).fetch).classifySport(event)
    expect(result.ok ? undefined : result.error).toMatchObject({ _tag: 'DecisionModelRefused', status: 402 })
  })

  it('classifies a refusal by its status even when the response body is broken', async () => {
    const broken: Fetch = () =>
      Promise.resolve(
        new Response(new ReadableStream({
          start(controller) {
            controller.error(new Error('reset'))
          },
        }), {
          status: 429,
        }),
      )
    const result = await createGatewayDecisionModel(settings, broken).classifySport(event)
    expect(result.ok ? undefined : result.error._tag).toBe('DecisionModelRefused')
  })

  it('returns a timeout error when the gateway does not answer in time', async () => {
    const hanging: Fetch = (request) =>
      new Promise((_resolve, reject) => {
        request.signal.addEventListener('abort', () => {
          reject(new DOMException('The operation was aborted due to timeout', 'TimeoutError'))
        })
      })
    const result = await createGatewayDecisionModel(settings, hanging).classifySport(event)
    expect(result.ok ? undefined : result.error._tag).toBe('DecisionModelTimeout')
  })

  it('returns a transport error when the request cannot be sent', async () => {
    const failing: Fetch = () => Promise.reject(new TypeError('network down'))
    const result = await createGatewayDecisionModel(settings, failing).classifySport(event)
    expect(result.ok ? undefined : result.error._tag).toBe('DecisionModelTransportError')
  })

  it('makes no request without an API key', async () => {
    const transport = answering(200, sportAnswer('football', 1))
    const model = createGatewayDecisionModel({ ...settings, apiKey: undefined }, transport.fetch)
    const result = await model.classifySport(event)
    expect(result.ok ? undefined : result.error._tag).toBe('DecisionModelUnavailable')
    expect(transport.requests).toHaveLength(0)
  })

  // Opt-in: runs only with HUB_LIVE_GATEWAY_TEST=1, and then requires AI_GATEWAY_API_KEY.
  it.skipIf(env.HUB_LIVE_GATEWAY_TEST !== '1')(
    'classifies a real listing through the live gateway',
    async () => {
      expect(env.LIVE_AI_GATEWAY_API_KEY, 'HUB_LIVE_GATEWAY_TEST=1 needs AI_GATEWAY_API_KEY').not.toBe('')
      const live = createGatewayDecisionModel(
        { ...settings, endpoint: new URL('https://ai-gateway.vercel.sh/v1/decisions'), apiKey: env.LIVE_AI_GATEWAY_API_KEY, timeoutMs: 10_000 },
        (request) => fetch(request),
      )
      const result = await live.classifySport(
        classifierInput({
          title: 'Arsenal ‧ Chelsea XYZ 1',
          home: 'Arsenal',
          away: 'Chelsea',
          label: 'Premier League',
          group: 'XYZ Sport',
        }),
      )
      expect(result).toMatchObject({ ok: true, value: { sport: 'football' } })
    },
    15_000,
  )
})
