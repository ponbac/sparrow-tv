# Sparrow Hub

The Hub is an optional Cloudflare Worker for one owner with a few devices. It adds two things a device cannot or should not do alone:

1. **Event enrichment.** It labels Events with a Sport using a hosted decision model, and caches the answer so a listing is classified once, whichever device sent it.
2. **Sync.** It keeps the owner's Follows as a set every device converges on, and an append-only Watch History every device can pull.

Devices keep fetching their own M3U and EPG Sources and work fully without the Hub. The Hub never fetches a Source, never holds a Source Configuration, and never resolves or proxies playback. The decision is recorded in [ADR 0014](../docs/adr/0014-add-an-optional-hub-for-enrichment-and-sync.md).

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
| `DECISION_CONFIDENCE_THRESHOLD` | var | `0.6` | Answers below this confidence are `unknown`. A decimal from 0 to 1. Applied when answering, so a change also applies to answers already cached. |
| `ENRICH_MAX_CLASSIFICATIONS` | var | `10` | Gateway attempts one enrich request may make, 1 to 40 (see [Limits](#limits)). |
| `DB` | D1 binding | | The Hub database. Schema in `migrations/`. |

Defaults live only in `src/config.ts`; `wrangler.jsonc` sets no vars, so add one there (or with `--var`) only to override. If any setting is missing or invalid, every route except `/health` answers `500 misconfigured`; the log names the setting, never its value. Secrets are read from `.dev.vars` locally (ignored by git) and set with `wrangler secret put` when deployed. `wrangler.jsonc` holds a placeholder `database_id` that must be replaced with the remote database's id at deploy time.

### Keeping inference on the owner's provider key (BYOK)

As of the gateway docs updated 2026-12-02, the decisions endpoint uses a team's BYOK credential for the model's provider automatically ("Decision requests work with BYOK"). Whether the gateway may fall back to Vercel's own provider keys, paid from gateway credits, is a **team setting, not a request option**: AI Gateway → Settings → turn off **Fallback to Vercel Keys**. With it off, a request with no usable BYOK credential fails with `403` instead of spending credits; the Hub treats that as a model error, so the item is `pending` and nothing is cached. The docs note that BYOK requests still need a positive credit balance and that turning fallback off adds a small per-request fee. The Hub has no configuration for this because the API offers no per-request switch; per-request `providerOptions.gateway.byok` credentials are documented for the chat, messages and responses endpoints but not for decisions, and would put the provider key in the Hub.

## Wire contract, version 1

All bodies are JSON (`content-type: application/json`). Every route except `GET /health` requires `Authorization: Bearer <device token>`.

### Conventions

- **Timestamps** are RFC 3339 in UTC with a `Z` suffix, optionally with fractional seconds: `2026-12-05T19:40:00Z`. Offsets such as `+01:00` are rejected. The Hub returns timestamps in millisecond form: `2026-12-05T19:40:00.000Z`.
- **Text** fields must be non-empty, within their limit in **UTF-8 bytes**, have no leading or trailing whitespace and contain no control characters (Unicode `Cc`, including C1 such as U+0085). A Channel Group field (`group`) may be the empty string: that is how Sparrow represents a Channel without a Channel Group.
- **No locations.** Text containing `://` may be a Playback Source, provider URL or other source location. It is never stored, logged or sent to the model: an enrich item with such text in any field is answered `rejected`; a Follow or watch record with it fails the request with `400 invalid_request`.
- **Unknown fields are rejected** everywhere, at every nesting level, with `400 invalid_request`.
- **Optional fields** are omitted, never `null`, in both directions.
- **Request bodies** are at most 262,144 bytes.
- **`SportId`** is one of `football`, `ice_hockey`, `handball`, `basketball`, `floorball`, `bandy`, `tennis`, `motorsport`, `winter`, `combat`, `golf`, `cue_darts`, `equestrian`, `american`, `volleyball`, `athletics`, `esports`, `other_sport`, `not_sport`. The set is closed; a client should treat a value it does not know as `other_sport`.

### Errors

Every error has the same envelope and a stable `code`:

```json
{ "error": { "code": "invalid_request", "message": "body does not match the contract",
             "issues": [ { "path": "records.0.watchedSeconds", "message": "must not exceed the time from startedAt to endedAt" } ] } }
```

| Status | `code` | When | Extra fields |
| --- | --- | --- | --- |
| 400 | `invalid_json` | Body is not JSON. | |
| 400 | `invalid_request` | Body or query does not match the contract. | `issues` on body errors: up to 20 `{ path, message }`; input values and unknown field names are never echoed |
| 401 | `unauthorized` | Missing, malformed or unknown Bearer token. Also sent with `WWW-Authenticate: Bearer`. | |
| 404 | `not_found` | Unknown path (after authentication). | |
| 405 | `method_not_allowed` | Known path, wrong method. `Allow` lists the methods. | |
| 413 | `payload_too_large` | Body over 262,144 bytes. | |
| 415 | `unsupported_media_type` | Body without `content-type: application/json`. | |
| 500 | `misconfigured` | A setting is missing or invalid. | |
| 500 | `internal` | Unexpected failure, such as a D1 error. Safe to retry. | |

`message` is for humans and may change; clients branch on `code`.

### `GET /health`

Public liveness. `200 { "status": "ok" }`.

### `POST /v1/events/enrich`

Request:

```json
{ "events": [
  { "key": "r1", "title": "Paris FC ‧ Le Mans XYZ 5", "home": "Paris FC", "away": "Le Mans",
    "label": "Ligue 2", "group": "XYZ SE" } ] }
```

| Field | Type | Limit (UTF-8 bytes) |
| --- | --- | --- |
| `events` | array | 1 to 200 items, `key` unique within the request |
| `key` | text | 128; an opaque client correlation id, echoed back; never stored, never part of the cache key, never sent to the model |
| `title` | text | 300 |
| `home`, `away` | text, optional | 150 each |
| `label` | text, optional | 150; competition or other qualifier |
| `group` | text | 150; the Channel Group, `""` when the Channel has none |

Response `200`, one result per item in request order:

```json
{ "results": [
  { "key": "r1", "state": "ready", "sport": "football", "confidence": 0.97 },
  { "key": "r2", "state": "unknown" },
  { "key": "r3", "state": "pending", "retryAfterSeconds": 5 },
  { "key": "r4", "state": "rejected" } ] }
```

| `state` | Meaning | Client action |
| --- | --- | --- |
| `ready` | The model answered at or above the threshold. `sport` and `confidence` (0 to 1) are present. | Final for this listing. |
| `unknown` | The model answered below the threshold. Cached for 24 hours; no `sport`. | Show the Event without a Sport; asking again within a day returns `unknown` without a model call. |
| `pending` | No answer yet. `retryAfterSeconds` is `5` when this request's budget ran out, or the remaining backoff (60 s doubling to at most 900 s) after model errors for this input, computed from the failure record as committed, so it counts other devices' concurrent failures and equals the wait the Hub enforces. When the model is unavailable (the Hub has no model key, or the gateway refused the Hub with HTTP 401, 403 or 429 during this request), every `pending` item in the response gets at least `3600`, including inputs in backoff. | Ask again after `retryAfterSeconds`. |
| `rejected` | A field of the item contains `://`. Not stored, not sent to the model. | Do not resend this item. |

#### Classifier input and cache key

The model receives one **classifier input** per call, built from the item's text with Unicode NFC and every whitespace run collapsed to one space:

```
Channel group: <group>           (left out when the group is "")
Sides: <home> vs <away>          (when both sides are present; otherwise "Listing: <title>")
Label: <label>                   (when present)
```

The cache key is the SHA-256 of the model's **cache identity** and exactly that input. The cache identity is the request body minus `input`: the model id and the question with its instructions and every choice description. Changing any of them, or adding a Sport, changes every key, so no answer to an earlier question is reused. So the same listing from another device hits the cache, while the same sides with a different label or Channel Group (Sweden ‧ Finland in a hockey group and in a football group) are classified separately. A listing from another service with a different group misses, which is accepted. The client's `key` plays no part.

#### Behavior

1. Items with the same classifier input share one answer and at most one model call.
2. All cache keys are looked up in one D1 batch. The cache stores an answer, its confidence and the time of the key's latest classification, not a state: an answer at or above the current `DECISION_CONFIDENCE_THRESHOLD` is `ready` and a hit forever; one below it is `unknown` and a hit for 24 hours after the latest classification. **A key keeps the most confident answer ever stored for it (on equal confidence the lower Sport id), and separately the latest time it was classified.** Both are maxima, so the stored row does not depend on write order or on the threshold, and an answer never gets worse; a retry that comes back less confident only renews the 24 hours.
3. A key whose last attempts failed is skipped until its backoff ends: 60 s after the first consecutive failure, doubling to at most 15 minutes. Remaining misses are attempted with the fewest recorded failures first, then in request order, so an input that keeps failing cannot take the budget from items behind it on every request.
4. At most `ENRICH_MAX_CLASSIFICATIONS` (default 10) gateway attempts per request, at most 6 at a time, each aborted after 4 s. An attempt is never retried within a request, and redirects are not followed (a redirect is a model error). The rest are `pending`. Send the Events you care about most first.
5. Whether the model is available is decided before the budget is split: without a model key no attempt is made. If the gateway refuses the Hub (401, 403 or 429), no further attempt starts in that request, and the refusal does not count toward any input's backoff, because it says nothing about the input. Either way every `pending` item in the response gets at least the `3600` hint; failures of individual inputs are still recorded for their backoff. The status decides a refusal, even when the response body is broken.
6. Answers and failures are written in one D1 batch, which ends by reading back the answers and failure records of every key the request attempted, failed ones included. The response reports what is stored at that commit, after the same confidence and freshness rules: an attempt that failed is still answered `ready` when another device committed a confident answer first. Several devices may classify the same input at once. Each one that succeeds returns the answer stored at its own commit, so two devices can briefly hold different answers (one commits `football` at 0.7 and returns it before another commits `ice_hockey` at 0.95); later reads return the most confident one. Model errors never fail the request and are never cached as answers.

The question's instructions are a fixed constant and never contain listing text; the listing travels only as data in `input`. Model output is untrusted: only a `choice` answer named `sport` whose value is a `SportId` and whose `confidence` is a number from 0 to 1 is accepted. Anything else, including a non-JSON body, is a model error for that item.

### `GET /v1/follows`

Response `200` with every Follow, tombstones included, ordered by `kind`, `group` and normalized `value`:

```json
{ "follows": [
  { "kind": "channel", "group": "XYZ SE", "value": "XYZ Sport 1", "state": "active", "revision": 1, "updatedAt": "2026-12-01T10:00:00.000Z" },
  { "kind": "phrase", "value": "Allsvenskan", "state": "removed", "revision": 2, "updatedAt": "2026-12-02T10:00:00.000Z" },
  { "kind": "sport", "value": "bandy", "state": "active", "revision": 1, "updatedAt": "2026-12-01T09:00:00.000Z" } ] }
```

No query parameters are accepted.

### `POST /v1/follows`

Request: `{ "follows": [ … ] }` with 1 to 500 Follows. Response `200 { "follows": [ … ] }` with the **stored** Follow for each posted one, in request order, so a device learns the current revision even when its edit lost.

| Field | Limit |
| --- | --- |
| `kind` | `team` (matches an Event side), `phrase` (matches title, label or Channel Group text; covers competitions and one-sided Events), `sport` (a Sport), `channel` (a Channel) |
| `group` | `channel` only, and required there: the exact Channel Group, text, 150 bytes; `""` for a Channel without a Channel Group |
| `value` | text, 300 bytes; for `sport` a `SportId`; for `channel` the Channel's base title (its name without a picture-quality token) |
| `state` | `active` or `removed`; a removal is kept as a tombstone |
| `revision` | integer from 0; orders edits of one Follow |
| `updatedAt` | UTC timestamp; informational only, except as a tie-break below |

**Identity.** A Follow is identified by `kind`, the exact `group` (channel only) and its normalized `value`: Unicode NFKD, diacritics removed, lowercased, runs of other characters than letters and digits collapsed to one space. `Färjestad BK` and `FARJESTAD BK` are one team Follow; `XYZ Sport 1` in group `XYZ SE`, in group `XYZ NO` and in the empty group `""` are three channel Follows. A Sport's value is its id.

**Merging.** A device writes an edit with a `revision` greater than the greatest it has seen for that Follow. Per identity the Hub keeps the higher `revision`; on an equal revision `removed` beats `active`, then the later `updatedAt`, then the greater `value` by code point. Device clocks therefore never decide an edit, every device converges whatever order merges arrive in, a concurrent addition elsewhere is never lost, and a stale retry cannot resurrect a removal. The batch is atomic: if any Follow is invalid, nothing is stored.

### `POST /v1/history`

A client uploads **one final record per viewing**, after it ends; checkpoints during a viewing stay on the device. Stored records are immutable.

Request: `{ "records": [ … ] }` with 1 to 100 watch records.

| Field | Type | Limit |
| --- | --- | --- |
| `id` | UUID | client-generated; stored and returned lowercase; the idempotency key |
| `deviceId` | string | 1 to 64 of `A-Z a-z 0-9 . _ : -` |
| `startedAt`, `endedAt` | UTC timestamp | `endedAt` not before `startedAt` |
| `watchedSeconds` | integer | confirmed playing time, 0 up to the span from `startedAt` to `endedAt` in seconds, rounded up |
| `channelName` | text | 300 bytes |
| `group` | text | 150 bytes; `""` for a Channel without a Channel Group |
| `subject` | object, optional | what was on, as reusable text; see below |

`subject`: `{ "title": text 300, "home"?: text 150, "away"?: text 150, "label"?: text 150, "sport"?: SportId, "startsAt"?: UTC timestamp }`. Another device matches it against its own Events and Follows by text, so it stays meaningful after the Event that produced it is gone.

Response `200`, one result per posted record in request order, each with the record **as stored**:

```json
{ "results": [ { "status": "inserted", "record": { "id": "…", … } },
               { "status": "duplicate", "record": { "id": "…", … } } ] }
```

`duplicate` means a record with that `id` was already stored: the post is a no-op that returns the stored record unchanged, never an update, so resending a batch after a lost response is safe. The batch is atomic: if any record is invalid, nothing is stored.

### `GET /v1/history?after=<cursor>&limit=<n>`

Both parameters are optional, each at most once; no others are accepted. `limit` is 1 to 500, default 100. Without `after`, reading starts at the first record.

Response `200`:

```json
{ "records": [ { "id": "6f1c2a52-7d1e-4d0a-9a51-0f5d8c3b2a10", "deviceId": "shield-livingroom",
                 "startedAt": "2026-12-05T19:40:00.000Z", "endedAt": "2026-12-05T21:30:00.000Z",
                 "watchedSeconds": 6300, "channelName": "XYZ Sport 5", "group": "XYZ SE",
                 "subject": { "title": "Paris FC ‧ Le Mans", "home": "Paris FC", "away": "Le Mans", "sport": "football" } } ],
  "cursor": "aDEuM2Y5YzJhN2QxMGI0ZTg2NS4x", "hasMore": false }
```

Records come in the order the Hub stored them, not by any client timestamp, so a record uploaded days late is still returned to a device whose cursor is ahead of it in time. `cursor` is opaque; it is always present, and when no records are returned it equals the cursor that was sent (or, without `after`, a cursor for the start). A device stores it and passes it as `after` next time to pull only records it has not seen, including its own.

A cursor this database did not issue is `400 invalid_request`, and for a device that held a valid cursor it means **restart without a cursor**: read again without `after` and keep the new cursor. A cursor carries the database's generation, a random value created with the schema, so this covers a database that was recreated (where positions start again at 1 and an old cursor would otherwise skip the records now stored there) as well as a well-formed cursor past the newest record. Records already applied on the device may then be read again; their `id` identifies them.

## Limits

Current Cloudflare limits (Workers limits page updated 2026-11-25, D1 limits page updated 2026-11-30) and how each route stays inside them:

| Limit (Workers Free / D1 Free) | Value | How the Hub fits |
| --- | --- | --- |
| Subrequests per invocation; `fetch` and D1 calls both count | 50 | Enrich: 1 D1 lookup batch + at most `ENRICH_MAX_CLASSIFICATIONS` gateway attempts (default 10, capped at 40, no retries) + 1 D1 write batch = at most 42. Follows `POST`: 1 batch. History `POST`: 1 batch. `GET /v1/follows`: 1 query. `GET /v1/history`: 1 batch. |
| D1 queries per invocation (a `db.batch()` counts as one) | 50 | At most 2 per request. |
| D1 bound parameters per statement | 100 | Key lists travel as one JSON array expanded with `json_each`; every other statement binds at most 13. |
| D1 SQL statement length | 100 KB | Statements are fixed text; data travels only in bound parameters. |
| D1 string or row size | 2 MB | A row is at most a few KB. The largest bound value is the identity array of a Follows `POST`: 500 identities as JSON. Ordinary Follows make it about 18 to 24 KB, and 500 channel Follows at the byte limits about 234 KB. The worst case is about 1.81 MB, because normalization (NFKD) can grow text: 150-byte groups of `"` (escaped to 300 bytes) and 300-byte values of U+FDFA, which grows 11 times. That fits, so the cap stays at 500. Next largest: the enrich cache-key array, 200 × 67 bytes, about 13 KB. |
| Simultaneous outbound connections waiting for headers | 6 | At most 6 gateway attempts in flight. |
| CPU time per HTTP request | 10 ms | Waiting on `fetch` and D1 does not count. Parsing and normalizing 250 enrich items measured about 5 ms cold and 0.5 ms warm (outside workerd, on JavaScriptCore), so the cap is 200 items; 100 watch records about 2.4 ms cold; 500 Follows about 1.7 ms cold. SHA-256 of the cache keys runs natively. Per-attempt request and response handling is small, which is one reason the default is 10 attempts. |
| Request body | 100 MB on the Free domain plan | The Hub caps bodies at 256 KiB and each text field in UTF-8 bytes (tables above). |
| D1 database size | 500 MB | Enrichment rows are about 200 bytes and a few hundred new listings a day; Follows are a small set; Watch History grows with viewing. Nothing prunes yet. |

Inline classification fits: with the default of 10 attempts a full request is about 2 rounds of model latency (~0.7 s at the measured 330 ms median), and a device that sends a day's ~700 listings fills the cache in about 70 requests, retrying budget-`pending` items after 5 s (a few minutes in all). No queue table, work claims or Cron drain are needed.

## Design notes

- **Auth.** Tokens are never stored or logged. The Hub hashes the presented token once with SHA-256 and compares the 32-byte digest with every configured digest using `crypto.subtle.timingSafeEqual`, without short-circuiting. Rotating a device means adding its new digest and removing the old one.
- **Logging.** The Hub writes three kinds of line, never with bodies, headers, tokens, query strings or Event text:
  - `enrich`, one per enrich request: item, rejected, hit, backoff, attempt and answer counts, failures by kind (`timeout`, `transport`, `malformed`, `rejected_<status>`, `refused_<status>`, `unavailable`) and whether the model was unavailable.
  - `unhandled`, one per defect: the route, the error name and only the identifier-level parts of its message (`no such table: follows`, `UNIQUE constraint failed`, `SQLITE_ERROR`), enough to tell a missing migration from a constraint failure.
  - `misconfigured`: the names of the invalid settings, never their values.

  `wrangler.jsonc` keeps Cloudflare's own logging to that: Workers Logs stay on for these lines, invocation logs (which carry the request URL and metadata) and traces are off, and `redact_query_string` removes query strings from anything Cloudflare does log.
- **Stored rows are not wire input.** Rows are read back with their own parsers that check shape and closed sets only, never the wire's byte limits, so tightening a wire limit cannot make stored data unreadable. Sport ids have no `CHECK` in the schema for the same reason: adding a Sport needs no table rebuild.

## Deliberately not built

- Deployment, remote D1, routes and custom domains.
- The Rust client.
- Fetching or caching M3U or EPG Sources, serving playlists, or any playback path.
- Background classification: no queue table, work claims or Cron drain. Classification is inline only.
- Ranking or recommendations.
- Multi-user accounts, per-device token names, or a web UI.
- A Cloudflare Workers AI implementation of the decision model.
- Pruning of enrichment rows, failure rows or Follow tombstones, deletion of Watch History, and rate limiting.
