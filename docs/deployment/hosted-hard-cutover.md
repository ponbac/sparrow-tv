# Hosted hard cutover

An authorized operator handles the production change. Arrange merge and cutover
authorization, access to the production Docker host, and registry promotion before
scheduling the change. See [hosted contract](../../deployment/hosted-contract.json).

1. Run `just hosted-candidate-accept` for the immutable replacement image. Use only
   synthetic rehearsal data and credentials because Docker inspection can expose the environment.
   Arrange owner approval of the image evidence on issue #23.
2. While the baseline is live, capture rendered baseline and candidate Compose JSON,
   the exact environment backup, and the observed Caddy route. Run
   `just hosted-cutover-prepare`, then `just hosted-cutover-rehearse`.
   Keep the backups and evidence key private.
3. After merge authorization, fast-forward the reviewed stack and tag the current
   master. Arrange GitHub review before tagging. For cutover readiness, complete the
   physical checks and submit the receipt while publication is pending. See
   [personal release acceptance](../release/personal-acceptance.md).
4. After the release succeeds, run `just hosted-cutover-readiness` and then
   `just hosted-cutover-observe-start` immediately before the authorized change.
5. Recreate the service to apply the image or environment change. Compose
   `restart` retains the existing container settings. Keep the Caddy route
   intact and keep `SPARROW_AUTH_MODE=basic` on rollback. Older images that accept
   `public` can reopen unauthenticated access.
6. Verify the production endpoint with [the endpoint verifier](../../scripts/verify-hosted-endpoint.sh).
   `/health` and a healthy container only mean that the process is running: it answers
   before the first download ends. The verifier waits up to 12 minutes for the channels
   and, when one is configured, for the guide source to load or fail.
   On failure after mutation, restore the pinned rollback image and verify its liveness.
   Record the observed route with `just hosted-cutover-bind-route` for a verified
   candidate, restored rollback, or retained baseline. If recovery is unverified,
   record an open incident. Run `just hosted-cutover-observe-finish`, then promptly
   run `just hosted-cutover-seal`.
