# Sparrow Hub

The Hub is an optional Cloudflare Worker for one owner with a few devices. It adds two things a device cannot or should not do alone:

1. **Event enrichment.** It labels Events with a Sport using a hosted decision model, and caches the answer so a listing is classified once, whichever device sent it.
2. **Sync.** It keeps the owner's Follows as a set every device converges on, and an append-only Watch History every device can pull.

Devices keep fetching their own M3U and EPG Sources and work fully without the Hub. The Hub never fetches a Source, never holds a Source Configuration, and never resolves or proxies playback.

## Local development

Tools come from mise: bun and just from the repository's `mise.toml`, and Node 24 for wrangler and vitest (they need Node 22.12 or later) from `hub/mise.toml`, which applies only inside `hub/`. Everything runs locally; nothing here deploys or creates remote resources.

```sh
cd hub
bun install
cp .dev.vars.example .dev.vars   # then put a real digest in HUB_TOKEN_DIGESTS
bun run migrate:local            # applies migrations/ to the local D1 under .wrangler/
bun run dev                      # wrangler dev on http://localhost:8787
```

Create a device token and its digest:

```sh
token="$(openssl rand -hex 32)"                       # give this to the device
printf '%s' "$token" | sha256sum | cut -d' ' -f1      # put this in HUB_TOKEN_DIGESTS
```

To rotate a device's token, add its new digest to `HUB_TOKEN_DIGESTS` and remove the old one.

Checks, the same as CI (`just check-hub` from the repository root):

```sh
bun run typecheck   # regenerates src/worker-configuration.d.ts with `wrangler types`, then tsc
bun run lint
bun run test        # vitest in the Workers runtime; each test gets a fresh local D1 with migrations/ applied
```

Tests replace the decision model with a fake through its interface. One opt-in test calls the real gateway: it runs only with `HUB_LIVE_GATEWAY_TEST=1` in the shell that starts vitest, and then fails unless `AI_GATEWAY_API_KEY` is exported too. An exported key alone does not run it.

## Configuration

| Name | Kind | Default | Meaning |
| --- | --- | --- | --- |
| `HUB_TOKEN_DIGESTS` | secret, required | none | Comma-separated lowercase SHA-256 hex digests of the accepted device tokens. |
| `AI_GATEWAY_API_KEY` | secret, optional | none | Vercel AI Gateway key. Without it no model call is made and every uncached item is `pending`. |
| `DECISION_MODEL` | var | `openai/gpt-6-luna-decisions` | Decision model id sent to the gateway. |
| `DECISION_ENDPOINT` | var | `https://ai-gateway.vercel.sh/v1/decisions` | HTTPS endpoint of the decisions API. |
| `DECISION_CONFIDENCE_THRESHOLD` | var | `0.6` | Answers below this confidence are `unknown`, and so is an answer that the listing does not say which sport, at any threshold. A decimal from 0 to 1. Applied when answering, so a change also applies to answers already cached. |
| `ENRICH_MAX_CLASSIFICATIONS` | var | `10` | Gateway attempts one enrich request may make, 1 to 40. The cap keeps a request inside the Workers Free limit of 50 subrequests. |
| `DB` | D1 binding | | The Hub database. Schema in `migrations/`. |

Defaults live only in `src/config.ts`; `wrangler.jsonc` sets no vars, so add one there (or with `--var`) only to override. If any setting is missing or invalid, every route except `/health` answers `500 misconfigured`; the log names the setting, never its value. Secrets are read from `.dev.vars` locally (ignored by git) and set with `wrangler secret put` when deployed. `wrangler.jsonc` holds a placeholder `database_id` that must be replaced with the remote database's id at deploy time.

### Keeping inference on the owner's provider key (BYOK)

As of the gateway docs updated 2026-12-02, the decisions endpoint uses a team's BYOK credential for the model's provider automatically ("Decision requests work with BYOK"). Whether the gateway may fall back to Vercel's own provider keys, paid from gateway credits, is a **team setting, not a request option**: AI Gateway → Settings → turn off **Fallback to Vercel Keys**. With it off, a request with no usable BYOK credential fails with `403` instead of spending credits. The Hub treats `401`, `402` (credits spent or a spend cap hit), `403` and `429` as a refusal of the Hub, not of the listing: it starts no more model calls in that request, answers `pending` with the long retry hint, records nothing for the refused calls, and tries the gateway again on the next request. A call already in flight when the refusal arrives can still answer, and that answer is cached and returned as usual. The docs note that BYOK requests still need a positive credit balance and that turning fallback off adds a small per-request fee. The Hub has no configuration for this because the API offers no per-request switch; per-request `providerOptions.gateway.byok` credentials are documented for the chat, messages and responses endpoints but not for decisions, and would put the provider key in the Hub.
