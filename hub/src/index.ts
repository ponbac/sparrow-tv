/**
 * Composition root of the Sparrow Hub Worker: parses configuration and binds the
 * D1 database, the gateway decision model and the clock.
 */
import { handleRequest } from './app'
import { parseHubConfig } from './config'
import { createGatewayDecisionModel } from './decision-model'

export default {
  fetch(request, env): Promise<Response> {
    return handleRequest(request, () => {
      const config = parseHubConfig(env)
      if (config instanceof Error) {
        return config
      }
      return {
        config,
        db: env.DB,
        model: createGatewayDecisionModel(config.decision, (outbound) => fetch(outbound)),
        now: () => new Date(),
      }
    })
  },
} satisfies ExportedHandler<Env>
