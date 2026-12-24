# Release maintainer setup

- Restore the long-lived Android release keystore from the trusted encrypted backup or
  the owner's 1Password vault. Keep the keystore and passwords outside Git.
- Configure the `release-signing` and `release-publish` environments in GitHub and
  provision the signing secrets. Use the [release workflow](../../.github/workflows/release.yml).
- Protect stable release tags from movement and deletion before publication. Enable
  immutable releases in GitHub to protect published artifacts and tags.
- Before the first public APK, build two increasing versions with the restored key
  and rehearse an in-place update on the physical phone.
  See [personal release acceptance](personal-acceptance.md).

GitHub's `release-publish` environment settings determine whether a tagged run
waits for review. Configure a required reviewer before tagging if you want to examine
the exact candidate before publication.

## Android build inputs

The native jobs build one library per [supported ABI](../../release/toolchain.json).
The signing job packages them into a universal APK and one APK per ARM ABI.
`SHA256SUMS` lists only the AppImage and the universal APK, because installed
apps up to 0.11.30 reject anything else. `SHA256SUMS.android` lists the other two.
The signing job needs the [Rust toolchain](../../rust-toolchain.toml)
even with prebuilt libraries. Run `./gradlew :app:stageGuideAssets` from
`app/src-shield/android` before restoring the key to check locked Cargo resolution
and the packaged licences. See the [Android build notes](../../app/src-shield/android/README.md).

## Android signing keys

The `Personal` vault item **Sparrow TV Android Release Keystore** holds the
`sparrow-release.jks` attachment and the `alias`, `keystore_password`,
`key_password`, and `certificate_sha256` fields.
Compare the recovered certificate digest with the
[repository pin](../../release/android-signing-identity.json) before a local release build.

Run from the repository root in Bash. The private temporary directory keeps the
binary attachment outside the checkout and is removed when the build exits.

```bash
(
  set -eu
  umask 077
  signing_dir="$(mktemp -d)"
  trap 'rm -rf -- "$signing_dir"' EXIT
  item='op://Personal/Sparrow TV Android Release Keystore'
  SPARROW_ANDROID_KEYSTORE_PATH="$signing_dir/sparrow-release.jks"
  op read --out-file "$SPARROW_ANDROID_KEYSTORE_PATH" "$item/sparrow-release.jks"
  SPARROW_ANDROID_KEY_ALIAS="$(op read "$item/alias")"
  SPARROW_ANDROID_KEYSTORE_PASSWORD="$(op read "$item/keystore_password")"
  SPARROW_ANDROID_KEY_PASSWORD="$(op read "$item/key_password")"
  export SPARROW_ANDROID_KEYSTORE_PATH SPARROW_ANDROID_KEY_ALIAS
  export SPARROW_ANDROID_KEYSTORE_PASSWORD SPARROW_ANDROID_KEY_PASSWORD
  just build-android-release
)
```
