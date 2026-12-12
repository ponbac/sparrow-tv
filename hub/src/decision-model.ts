/**
 * The decision model port: answers "which sport is this Event?" with a probability.
 *
 * The one production implementation is {@link createGatewayDecisionModel} (Vercel AI
 * Gateway decisions endpoint). Tests supply fakes through this same interface.
 */
import { z } from 'zod'
import type { ClassifierInput } from './event'
import { err, ok, type Result } from './result'
import { SPORTS, SPORT_IDS, type SportId } from './sport'

/**
 * A model's answer: its most likely Sport and that choice's probability in `[0, 1]`, or
 * `sport: undefined` when it chose {@link UNSTATED_CHOICE}, which is never a Sport.
 */
export type SportVerdict =
  | { readonly sport: SportId; readonly confidence: number }
  | { readonly sport: undefined }

/** No API key is configured, so no call was made. */
export class DecisionModelUnavailable extends Error {
  readonly _tag = 'DecisionModelUnavailable'
  constructor() {
    super('decision model is not configured')
  }
}

/** The call did not finish within its timeout. */
export class DecisionModelTimeout extends Error {
  readonly _tag = 'DecisionModelTimeout'
  constructor(readonly timeoutMs: number) {
    super(`decision model did not answer within ${timeoutMs} ms`)
  }
}

/** The request could not be sent or the response could not be read. */
export class DecisionModelTransportError extends Error {
  readonly _tag = 'DecisionModelTransportError'
  constructor(options: { readonly cause: unknown }) {
    super('decision model request failed', options)
  }
}

/**
 * The endpoint refused the Hub itself (HTTP 401, 402, 403 or 429): a bad key, spent
 * credits or a spend cap, a key without access, or a rate limit. It says nothing about
 * the input, so it does not count toward the input's backoff; the model is treated as
 * unavailable for the rest of the request. The next request tries again.
 */
export class DecisionModelRefused extends Error {
  readonly _tag = 'DecisionModelRefused'
  constructor(readonly status: number) {
    super(`decision model refused the Hub with HTTP ${status}`)
  }
}

/** The endpoint answered with another non-success status, including a redirect, which is not followed. */
export class DecisionModelRejected extends Error {
  readonly _tag = 'DecisionModelRejected'
  constructor(readonly status: number) {
    super(`decision model answered HTTP ${status}`)
  }
}

/** The endpoint answered, but not with a usable sport answer. */
export class DecisionModelMalformed extends Error {
  readonly _tag = 'DecisionModelMalformed'
  constructor() {
    super('decision model answer was not a usable sport choice')
  }
}

/** Every expected failure of a classification. All are retryable and never cached. */
export type DecisionModelError =
  | DecisionModelUnavailable
  | DecisionModelRefused
  | DecisionModelTimeout
  | DecisionModelTransportError
  | DecisionModelRejected
  | DecisionModelMalformed

/** Classifies Event text into a Sport. Implementations never throw for expected failures. */
export interface DecisionModel {
  /**
   * Everything a call sends except the input: the model id and the exact question,
   * instructions and choices. It is part of every cache key, so changing any of them
   * makes earlier answers miss.
   */
  readonly cacheIdentity: string
  /** Whether calls can be made at all; `false` when no API key is configured. */
  readonly available: boolean
  /**
   * Classifies one classifier input with exactly one call to the model, never
   * retried. Resolves to an error value on timeout, transport, HTTP or format
   * failure; rejects only on defects.
   */
  classifySport(input: ClassifierInput): Promise<Result<SportVerdict, DecisionModelError>>
}

/** Settings for the gateway decision model, parsed from configuration. */
export interface GatewayDecisionModelSettings {
  readonly endpoint: URL
  readonly modelId: string
  /** `undefined` means not configured: every call returns {@link DecisionModelUnavailable}. */
  readonly apiKey: string | undefined
  readonly timeoutMs: number
}

/** The HTTP transport the gateway model sends through; `globalThis.fetch` in production. */
export type Fetch = (request: Request) => Promise<Response>

const SPORT_QUESTION = 'sport'

/** `T`, unless it is a Sport id. */
type NotASport<T extends string> = T extends SportId ? never : T

/**
 * The model-only choice for "the listing does not say which sport". Without it the model
 * must pick a Sport, and two countries with no sport named came back as a confident
 * football. It is not a Sport, so it never reaches the wire or a stored Sport: the
 * answer parser maps it to `sport: undefined`, and the type fails if a Sport takes its id.
 */
const UNSTATED_CHOICE: NotASport<'unstated'> = 'unstated'

/**
 * HTTP statuses that refuse the Hub rather than the input. The gateway answers 402 when
 * the team's credits are spent or a spend cap is hit; counted against the input, it
 * would spend the request's budget and record a failure streak for every listing tried.
 */
const REFUSAL_STATUSES: ReadonlySet<number> = new Set([401, 402, 403, 429])

/**
 * Fixed instructions; listing text never enters them (it travels only in `input`). Tuned
 * on a day's real listings: the unstated sentence took wrong labels from about one in ten
 * to none with as many correct ones, and the sentence before it keeps a sport named in
 * the group (a hockey service listing two countries) deciding.
 */
const SPORT_INSTRUCTIONS =
  'Which sport is this live TV broadcast listing about? The listing is a channel name that ' +
  'announces one fixture or event; the channel group and label name the service and may name the ' +
  'sport or competition. A sport or competition named anywhere in the listing decides, even when the ' +
  `sides are countries. Choose ${UNSTATED_CHOICE} when the listing does not say which sport: two national ` +
  'teams or countries, or names that exist in several sports, with no sport or competition named ' +
  'in the group, label or title. Clubs known for one sport get that sport, including lower-league ' +
  'Nordic clubs. Choose not_sport only for programmes that are clearly not sport.'

const UNSTATED_DESCRIPTION =
  'The listing does not say which sport: it names no sport or competition, and its names, such as ' +
  'two countries or national teams, could be teams in more than one sport'

const decisionResponseSchema = z.object({
  answers: z.array(
    z.object({
      type: z.string(),
      name: z.string(),
      choice: z.unknown().optional(),
      confidence: z.unknown().optional(),
    }),
  ),
})

const sportAnswerSchema = z.object({
  type: z.literal('choice'),
  name: z.literal(SPORT_QUESTION),
  choice: z.union([z.enum(SPORT_IDS), z.literal(UNSTATED_CHOICE)]),
  confidence: z.number().min(0).max(1),
})

/**
 * Creates the Vercel AI Gateway decision model. Each call is one POST with one
 * `input` and one `choice` question, aborted after `timeoutMs`. Redirects are not
 * followed, so a call reaches only the configured endpoint.
 */
export function createGatewayDecisionModel(
  settings: GatewayDecisionModelSettings,
  fetch: Fetch,
): DecisionModel {
  const fixed = {
    model: settings.modelId,
    questions: [
      {
        type: 'choice',
        name: SPORT_QUESTION,
        instructions: SPORT_INSTRUCTIONS,
        choices: [
          ...SPORT_IDS.map((value) => ({ value, description: SPORTS[value] })),
          { value: UNSTATED_CHOICE, description: UNSTATED_DESCRIPTION },
        ],
      },
    ],
  }
  return {
    cacheIdentity: JSON.stringify(fixed),
    available: settings.apiKey !== undefined,
    async classifySport(input) {
      const apiKey = settings.apiKey
      if (apiKey === undefined) {
        return err(new DecisionModelUnavailable())
      }
      const signal = AbortSignal.timeout(settings.timeoutMs)
      const request = new Request(settings.endpoint, {
        method: 'POST',
        headers: { authorization: `Bearer ${apiKey}`, 'content-type': 'application/json' },
        body: JSON.stringify({ ...fixed, input }),
        redirect: 'manual',
        signal,
      })
      let body: unknown
      try {
        const response = await fetch(request)
        if (!response.ok) {
          // The status decides the error; discarding the body is best effort and can
          // neither fail nor delay the result, so a broken body cannot hide a refusal.
          response.body?.cancel().catch(() => undefined)
          return err(
            REFUSAL_STATUSES.has(response.status)
              ? new DecisionModelRefused(response.status)
              : new DecisionModelRejected(response.status),
          )
        }
        body = await response.json()
      } catch (cause) {
        if (signal.aborted) {
          return err(new DecisionModelTimeout(settings.timeoutMs))
        }
        if (cause instanceof SyntaxError) {
          return err(new DecisionModelMalformed())
        }
        return err(new DecisionModelTransportError({ cause }))
      }
      const parsed = decisionResponseSchema.safeParse(body)
      const answer = parsed.success
        ? sportAnswerSchema.safeParse(parsed.data.answers.find((a) => a.name === SPORT_QUESTION))
        : undefined
      if (answer === undefined || !answer.success) {
        return err(new DecisionModelMalformed())
      }
      const { choice, confidence } = answer.data
      return ok(choice === UNSTATED_CHOICE ? { sport: undefined } : { sport: choice, confidence })
    },
  }
}
