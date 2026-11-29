# Release maintainer setup

The release workflow is intentionally unusable until the repository owner completes these
one-time controls. Do not push a release tag while any item is incomplete.

1. Restore the long-lived Android release keystore from its encrypted offline backup. Record
   its lowercase, colon-free SHA-256 certificate digest in
   `release/android-signing-identity.json`. Never commit the keystore or its passwords.
2. Create the `release-signing` GitHub environment. Make the repository owner its sole required
   reviewer, allow that owner to review a run they initiated, disable administrator bypass, and
   select custom deployment policies consisting of exactly the `master` branch and stable `v*`
   tags. Create these environment-scoped secrets:
   `ANDROID_RELEASE_KEYSTORE_BASE64`, `ANDROID_RELEASE_KEYSTORE_PASSWORD`,
   `ANDROID_RELEASE_KEY_ALIAS`, and `ANDROID_RELEASE_KEY_PASSWORD`.
3. Create the `release-publish` GitHub environment. Use the same sole owner reviewer,
   self-review, and disabled-administrator-bypass settings, but select exactly one custom
   deployment policy: stable `v*` tags. The workflow queries each environment and its typed
   deployment-policy list, then fails closed on any missing, extra, or unreadable protection.
4. Protect stable `v*` tags from deletion or movement and enable immutable GitHub Releases.
   These repository controls close the race between the workflow's final remote-ref check and
   GitHub Release creation.
5. Before the first public APK, build two successively versioned candidates with the restored
   key and prove an in-place update on the physical Android device.

For a release, commit the version bump to `master`, push the matching
`vMAJOR.MINOR.PATCH` tag, and wait for the candidate bundle. Download that exact bundle and
complete the repository-owned gate in [personal release acceptance](personal-acceptance.md).
The ordinary blank environment approval is rejected: only the generated authenticated receipt
authorizes the exact artifact and workflow attempt. Rejecting or rerunning a candidate invalidates
earlier acceptance.

Manual workflow dispatch is rehearsal-only. It can build candidates but cannot publish, and it
must be dispatched from the current `master` commit.

## Android signing keys

Two Android packages exist with separate application IDs and signing keys:

- **Development (`xyz.ponbac.sparrow.shield`)**: built via `just build-shield-host` (uses a
  `--release`-optimized Rust library signed with the local Android debug keystore). Installs
  side-by-side with the production package and updates in place without release credentials.
- **Release (`xyz.ponbac.sparrow`)**: built via `bash scripts/debug/build-shield-host.sh release`
  (or `just build-android-release`) and signed with the long-lived release keystore whose public
  SHA-256 certificate digest is pinned in `release/android-signing-identity.json`.

The release keystore (`sparrow-release.jks`), alias (`sparrow-release`), and signing passwords
are stored in 1Password in the `Personal` vault under the item
**`Sparrow TV Android Release Keystore`** (fields: `keystore_password`, `key_password`, `alias`,
`certificate_sha256`; file attachment: `sparrow-release.jks`). Never commit the keystore or its
passwords to Git.

To run a local signed release build without leaving passwords on disk, fetch the binary attachment
with `op read --out-file` (preserving exact bytes without a trailing newline) into a `0600` temp
file and export the four Gradle signing variables:

```sh
umask 077
ks="$(mktemp /tmp/sparrow-release.XXXXXX.jks)"
trap 'rm -f -- "$ks"' EXIT
op read --out-file "$ks" 'op://Personal/Sparrow TV Android Release Keystore/sparrow-release.jks'
export SPARROW_ANDROID_KEYSTORE_PATH="$ks"
export SPARROW_ANDROID_KEY_ALIAS="$(op read 'op://Personal/Sparrow TV Android Release Keystore/alias')"
export SPARROW_ANDROID_KEYSTORE_PASSWORD="$(op read 'op://Personal/Sparrow TV Android Release Keystore/keystore_password')"
export SPARROW_ANDROID_KEY_PASSWORD="$(op read 'op://Personal/Sparrow TV Android Release Keystore/key_password')"
bash scripts/debug/build-shield-host.sh release
```
