/**
 * Hub configuration, parsed once per request at the composition root from the
 * Worker environment (vars and secrets).
 */
import { z } from 'zod'
import { parseTokenDigests, type TokenDigest } from './auth'
import type { GatewayDecisionModelSettings } from './decision-model'
import { ENRICHMENT_POLICY, MAX_CLASSIFICATIONS_LIMIT } from './enrichment'

/** Typed Hub configuration. */
export interface HubConfig {
  readonly tokenDigests: readonly TokenDigest[]
  readonly decision: GatewayDecisionModelSettings
  readonly confidenceThreshold: number
  /** Model calls one enrich request may make, 1 to {@link MAX_CLASSIFICATIONS_LIMIT}. */
  readonly maxClassificationsPerRequest: number
}

/** Defaults applied when a var is absent; the only place they are set (not in `wrangler.jsonc`). */
const CONFIG_DEFAULTS = {
  model: 'openai/gpt-6-luna-decisions',
  endpoint: 'https://ai-gateway.vercel.sh/v1/decisions',
  confidenceThreshold: 0.6,
  timeoutMs: 4000,
} as const

const optionalText = z
  .string()
  .transform((value) => value.trim())
  .optional()
  .transform((value) => (value === '' ? undefined : value))

const envSchema = z.object({
  HUB_TOKEN_DIGESTS: z.string(),
  AI_GATEWAY_API_KEY: optionalText,
  DECISION_MODEL: optionalText.pipe(z.string().max(200).optional()),
  DECISION_ENDPOINT: optionalText.pipe(z.url({ protocol: /^https$/ }).optional()),
  DECISION_CONFIDENCE_THRESHOLD: optionalText.pipe(
    z
      .string()
      .regex(/^(0(\.\d+)?|1(\.0+)?)$/)
      .transform(Number)
      .optional(),
  ),
  ENRICH_MAX_CLASSIFICATIONS: optionalText.pipe(
    z
      .string()
      .regex(/^[1-9]\d?$/)
      .transform(Number)
      .pipe(z.number().max(MAX_CLASSIFICATIONS_LIMIT))
      .optional(),
  ),
})

/** The configuration is missing or invalid. Names only the offending settings. */
export class HubMisconfigured extends Error {
  readonly _tag = 'HubMisconfigured'
  constructor(readonly settings: readonly string[]) {
    super(`invalid Hub configuration: ${settings.join(', ')}`)
  }
}

/** Parses the Worker environment. Never includes secret values in the error. */
export function parseHubConfig(env: unknown): HubConfig | HubMisconfigured {
  const parsed = envSchema.safeParse(env)
  if (!parsed.success) {
    return new HubMisconfigured([...new Set(parsed.error.issues.map((issue) => String(issue.path[0])))])
  }
  const tokenDigests = parseTokenDigests(parsed.data.HUB_TOKEN_DIGESTS)
  if (tokenDigests === undefined) {
    return new HubMisconfigured(['HUB_TOKEN_DIGESTS'])
  }
  return {
    tokenDigests,
    decision: {
      endpoint: new URL(parsed.data.DECISION_ENDPOINT ?? CONFIG_DEFAULTS.endpoint),
      modelId: parsed.data.DECISION_MODEL ?? CONFIG_DEFAULTS.model,
      apiKey: parsed.data.AI_GATEWAY_API_KEY,
      timeoutMs: CONFIG_DEFAULTS.timeoutMs,
    },
    confidenceThreshold:
      parsed.data.DECISION_CONFIDENCE_THRESHOLD ?? CONFIG_DEFAULTS.confidenceThreshold,
    maxClassificationsPerRequest:
      parsed.data.ENRICH_MAX_CLASSIFICATIONS ?? ENRICHMENT_POLICY.maxClassificationsPerRequest,
  }
}
