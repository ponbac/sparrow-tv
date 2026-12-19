import { env } from 'cloudflare:workers'
import { handleRequest, type HubDeps } from '../src/app'
import { parseHubConfig } from '../src/config'
import type { DecisionModel, DecisionModelError, SportVerdict } from '../src/decision-model'
import type { ClassifierInput } from '../src/event'
import type { Result } from '../src/result'

/** Synthetic token whose digest is in the test HUB_TOKEN_DIGESTS binding. */
export const TOKEN = 'device-token-one'

export const FIXED_NOW = new Date('2026-12-05T18:00:00.000Z')

/** A decision model fake that records the classifier inputs it saw and its peak concurrency. */
export interface FakeModel extends DecisionModel {
  readonly seen: ClassifierInput[]
  readonly peakInFlight: () => number
}

/** Builds a fake answering with `answer`, after one macrotask so calls overlap. */
export function fakeModel(
  answer: (input: ClassifierInput) => Result<SportVerdict, DecisionModelError>,
): FakeModel {
  const seen: ClassifierInput[] = []
  let inFlight = 0
  let peak = 0
  return {
    cacheIdentity: 'fake/decisions\nquestion-1',
    available: true,
    seen,
    peakInFlight: () => peak,
    async classifySport(input) {
      seen.push(input)
      inFlight += 1
      peak = Math.max(peak, inFlight)
      await new Promise((resolve) => setTimeout(resolve, 1))
      inFlight -= 1
      return answer(input)
    },
  }
}

/** Sends a request to the Hub application with the test configuration and `model`. */
export function hub(model: DecisionModel, overrides: Partial<HubDeps> = {}) {
  const config = parseHubConfig(env)
  if (config instanceof Error) {
    throw config
  }
  return (path: string, init: RequestInit = {}): Promise<Response> => {
    const headers = new Headers(init.headers)
    if (!headers.has('authorization')) {
      headers.set('authorization', `Bearer ${TOKEN}`)
    }
    if (init.body !== undefined && !headers.has('content-type')) {
      headers.set('content-type', 'application/json')
    }
    return handleRequest(new Request(`https://hub.test${path}`, { ...init, headers }), () => ({
      config,
      db: env.DB,
      model,
      now: () => FIXED_NOW,
      ...overrides,
    }))
  }
}

/** Reads a JSON body without trusting its shape; tests assert on it with `toEqual`. */
export async function body(response: Response): Promise<unknown> {
  return response.json()
}
