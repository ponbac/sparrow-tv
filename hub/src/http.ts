/**
 * HTTP boundary helpers: the uniform JSON error envelope, bounded JSON body
 * reading and request-body parsing into precise types.
 */
import type { z } from 'zod'
import { err, ok, type Result } from './result'

/**
 * Largest accepted request body, in bytes. Workers Free accepts up to 100 MB; this cap
 * bounds what is buffered and parsed before a route's item and text limits apply.
 */
const MAX_BODY_BYTES = 256 * 1024

/** Every stable error `code` the Hub returns. */
export type ErrorCode =
  | 'unauthorized'
  | 'not_found'
  | 'method_not_allowed'
  | 'unsupported_media_type'
  | 'payload_too_large'
  | 'invalid_json'
  | 'invalid_request'
  | 'misconfigured'
  | 'internal'

/** One problem with a request body or query, located by path. */
interface Issue {
  readonly path: string
  readonly message: string
}

/** Responds with a JSON body. */
export function json(body: unknown, status = 200, headers: HeadersInit = {}): Response {
  const response = Response.json(body, { status, headers })
  response.headers.set('cache-control', 'no-store')
  return response
}

/** Responds with the uniform error envelope `{ error: { code, message, ...extra } }`. */
export function errorResponse(
  status: number,
  code: ErrorCode,
  message: string,
  extra: Readonly<Record<string, unknown>> = {},
  headers: HeadersInit = {},
): Response {
  return json({ error: { code, message, ...extra } }, status, headers)
}

/**
 * Projects zod issues to safe paths and messages, never echoing input values. An
 * unknown field gets fixed wording, because zod's own message names the field, and a
 * field name is client input too.
 */
function issuesOf(error: z.ZodError): Issue[] {
  return error.issues.slice(0, 20).map((issue) => ({
    path: issue.path.map(String).join('.'),
    message: issue.code === 'unrecognized_keys' ? 'has a field that is not in the contract' : issue.message,
  }))
}

/**
 * Reads a JSON request body of at most {@link MAX_BODY_BYTES} and parses it with
 * `schema`. Failure is an error {@link Response} ready to return.
 */
export async function readJsonBody<S extends z.ZodType>(
  request: Request,
  schema: S,
): Promise<Result<z.output<S>, Response>> {
  const contentType = request.headers.get('content-type') ?? ''
  if (!/^application\/json\s*(;|$)/i.test(contentType)) {
    await request.body?.cancel()
    return err(errorResponse(415, 'unsupported_media_type', 'Content-Type must be application/json'))
  }
  const text = await readBoundedText(request)
  if (text === undefined) {
    return err(errorResponse(413, 'payload_too_large', `body exceeds ${MAX_BODY_BYTES} bytes`))
  }
  let raw: unknown
  try {
    raw = JSON.parse(text)
  } catch {
    return err(errorResponse(400, 'invalid_json', 'body is not valid JSON'))
  }
  const parsed = schema.safeParse(raw)
  if (!parsed.success) {
    return err(
      errorResponse(400, 'invalid_request', 'body does not match the contract', {
        issues: issuesOf(parsed.error),
      }),
    )
  }
  return ok(parsed.data)
}

async function readBoundedText(request: Request): Promise<string | undefined> {
  const declared = Number(request.headers.get('content-length') ?? '0')
  if (declared > MAX_BODY_BYTES) {
    await request.body?.cancel()
    return undefined
  }
  if (request.body === null) {
    return ''
  }
  const reader = request.body.getReader()
  const chunks: Uint8Array[] = []
  let size = 0
  for (;;) {
    const read = await reader.read()
    if (read.done) {
      break
    }
    const value: unknown = read.value
    if (!(value instanceof Uint8Array)) {
      throw new TypeError('request body chunk is not bytes')
    }
    size += value.byteLength
    if (size > MAX_BODY_BYTES) {
      await reader.cancel()
      return undefined
    }
    chunks.push(value)
  }
  const decoder = new TextDecoder()
  return chunks.map((chunk) => decoder.decode(chunk, { stream: true })).join('') + decoder.decode()
}
