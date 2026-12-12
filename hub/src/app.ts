/**
 * The Hub's HTTP application: routing, authentication and the translation between
 * wire requests and the enrichment, Follows and Watch History modules.
 */
import { z } from 'zod'
import { isAuthorized } from './auth'
import type { HubConfig, HubMisconfigured } from './config'
import { createD1EnrichmentCache } from './d1-enrichment-cache'
import type { DecisionModel } from './decision-model'
import { ENRICHMENT_POLICY, enrichEvents } from './enrichment'
import { enrichRequestSchema } from './event'
import { listFollows, mergeFollows, postFollowsSchema } from './follows'
import {
  HISTORY_LIMITS,
  appendHistory,
  decodeCursor,
  encodeCursor,
  postHistorySchema,
  readHistory,
} from './history'
import { errorResponse, json, readJsonBody } from './http'

/** Everything a request needs, built at the composition root. */
export interface HubDeps {
  readonly config: HubConfig
  readonly db: D1Database
  readonly model: DecisionModel
  readonly now: () => Date
}

type Handler = (request: Request, url: URL, deps: HubDeps) => Promise<Response>

const routes: ReadonlyMap<string, ReadonlyMap<string, Handler>> = new Map([
  ['/v1/events/enrich', new Map([['POST', enrich]])],
  ['/v1/follows', new Map([['GET', getFollows], ['POST', postFollows]])],
  ['/v1/history', new Map([['GET', getHistory], ['POST', postHistory]])],
])

/**
 * What a defect's message may say about its cause, without request content: SQLite
 * reports a missing table or column by name and a constraint failure by kind.
 */
const SAFE_DEFECT_DETAIL =
  /no such (?:table|column): [\w.]+|(?:CHECK|UNIQUE|NOT NULL|PRIMARY KEY|FOREIGN KEY) constraint failed|SQLITE_[A-Z_]+/g

/** Error name plus the identifier-only parts of its message, for the defect log line. */
function describeDefect(cause: unknown): { readonly error: string; readonly detail: readonly string[] } {
  if (!(cause instanceof Error)) {
    return { error: typeof cause, detail: [] }
  }
  return { error: cause.name, detail: [...new Set(cause.message.match(SAFE_DEFECT_DETAIL) ?? [])] }
}

/**
 * Handles one request. `compose` is called only for authenticated routes, so
 * `/health` answers even when the Hub is misconfigured. Never rejects: defects
 * become a 500 `internal` response, logged by error name and identifier-only detail.
 */
export async function handleRequest(
  request: Request,
  compose: () => HubDeps | HubMisconfigured,
): Promise<Response> {
  const url = new URL(request.url)
  if (url.pathname === '/health') {
    return request.method === 'GET'
      ? json({ status: 'ok' })
      : errorResponse(405, 'method_not_allowed', 'use GET', {}, { allow: 'GET' })
  }
  const deps = compose()
  if (deps instanceof Error) {
    console.error(JSON.stringify({ event: 'misconfigured', settings: deps.settings }))
    return errorResponse(500, 'misconfigured', 'the Hub is not configured')
  }
  if (!(await isAuthorized(request.headers.get('authorization'), deps.config.tokenDigests))) {
    return errorResponse(401, 'unauthorized', 'a valid Bearer token is required', {}, {
      'www-authenticate': 'Bearer',
    })
  }
  const route = routes.get(url.pathname)
  if (route === undefined) {
    return errorResponse(404, 'not_found', 'no such route')
  }
  const handler = route.get(request.method)
  if (handler === undefined) {
    const allow = [...route.keys()].join(', ')
    return errorResponse(405, 'method_not_allowed', `use ${allow}`, {}, { allow })
  }
  try {
    return await handler(request, url, deps)
  } catch (cause) {
    console.error(JSON.stringify({ event: 'unhandled', route: url.pathname, ...describeDefect(cause) }))
    return errorResponse(500, 'internal', 'internal error')
  }
}

async function enrich(request: Request, _url: URL, deps: HubDeps): Promise<Response> {
  const body = await readJsonBody(request, enrichRequestSchema)
  if (!body.ok) {
    return body.error
  }
  const { results, report } = await enrichEvents(body.value.events, {
    cache: createD1EnrichmentCache(deps.db),
    model: deps.model,
    confidenceThreshold: deps.config.confidenceThreshold,
    now: deps.now,
    policy: {
      ...ENRICHMENT_POLICY,
      maxClassificationsPerRequest: deps.config.maxClassificationsPerRequest,
    },
  })
  console.log(JSON.stringify({ event: 'enrich', ...report }))
  return json({ results })
}

async function getFollows(_request: Request, url: URL, deps: HubDeps): Promise<Response> {
  if (url.search !== '') {
    return errorResponse(400, 'invalid_request', 'this route takes no query parameters')
  }
  return json({ follows: await listFollows(deps.db) })
}

async function postFollows(request: Request, _url: URL, deps: HubDeps): Promise<Response> {
  const body = await readJsonBody(request, postFollowsSchema)
  if (!body.ok) {
    return body.error
  }
  return json({ follows: await mergeFollows(deps.db, body.value.follows) })
}

async function postHistory(request: Request, _url: URL, deps: HubDeps): Promise<Response> {
  const body = await readJsonBody(request, postHistorySchema)
  if (!body.ok) {
    return body.error
  }
  return json({ results: await appendHistory(deps.db, body.value.records) })
}

const historyQuerySchema = z.strictObject({
  after: z.string().optional(),
  limit: z
    .string()
    .regex(/^[1-9]\d{0,2}$/, `must be an integer from 1 to ${HISTORY_LIMITS.maxPage}`)
    .transform(Number)
    .pipe(z.number().max(HISTORY_LIMITS.maxPage, `must be at most ${HISTORY_LIMITS.maxPage}`))
    .optional(),
})

async function getHistory(_request: Request, url: URL, deps: HubDeps): Promise<Response> {
  const params = [...url.searchParams]
  const query = historyQuerySchema.safeParse(Object.fromEntries(params))
  if (!query.success || new Set(params.map(([name]) => name)).size !== params.length) {
    return errorResponse(400, 'invalid_request', 'query must be at most one after and one limit')
  }
  const limit = query.data.limit ?? HISTORY_LIMITS.defaultPage
  const after = query.data.after === undefined ? undefined : decodeCursor(query.data.after)
  const page =
    query.data.after !== undefined && after === undefined
      ? undefined
      : await readHistory(deps.db, after, limit)
  if (page === undefined) {
    return errorResponse(400, 'invalid_request', 'after is not a cursor this database issued; read again without it')
  }
  return json({ records: page.records, cursor: encodeCursor(page.cursor), hasMore: page.hasMore })
}
