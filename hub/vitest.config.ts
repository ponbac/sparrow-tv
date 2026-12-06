import path from 'node:path'
import { cloudflareTest, readD1Migrations } from '@cloudflare/vitest-plugin'
import { defineConfig } from 'vitest/config'

export default defineConfig({
  plugins: [
    cloudflareTest(async () => ({
      wrangler: { configPath: './wrangler.jsonc' },
      miniflare: {
        bindings: {
          TEST_MIGRATIONS: await readD1Migrations(path.join(import.meta.dirname, 'migrations')),
          // SHA-256 of the synthetic test tokens "device-token-one" and "device-token-two".
          HUB_TOKEN_DIGESTS: [
            'd9c51d6b096656868a0a771beab0a36f278e46ca1cdf951e26e8e217558ba4b3',
            '5c39abff6e0628a1f0d776da4276bc8ca7d898d6c71ab62eb1476633b1e8da2f',
          ].join(','),
          // Overrides any developer .dev.vars so tests never reach the real model.
          AI_GATEWAY_API_KEY: '',
          // The live gateway test runs only with HUB_LIVE_GATEWAY_TEST=1, never just
          // because AI_GATEWAY_API_KEY happens to be exported.
          HUB_LIVE_GATEWAY_TEST: process.env.HUB_LIVE_GATEWAY_TEST ?? '',
          LIVE_AI_GATEWAY_API_KEY:
            process.env.HUB_LIVE_GATEWAY_TEST === '1' ? (process.env.AI_GATEWAY_API_KEY ?? '') : '',
        },
      },
    })),
  ],
  test: {
    setupFiles: ['./test/apply-migrations.ts'],
  },
})
