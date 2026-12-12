import type { D1Migration } from 'cloudflare:test'

declare global {
  namespace Cloudflare {
    interface Env {
      TEST_MIGRATIONS: D1Migration[]
      HUB_TOKEN_DIGESTS: string
      HUB_LIVE_GATEWAY_TEST: string
      LIVE_AI_GATEWAY_API_KEY: string
    }
  }
}
