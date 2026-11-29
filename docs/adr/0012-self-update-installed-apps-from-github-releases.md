# Self-update installed apps from GitHub Releases

Installed Sparrow clients on Linux Desktop (x86_64 AppImage), Android TV (Shield), and Android handhelds and tablets (universal APK) check the public `ponbac/sparrow-tv` GitHub Releases for newer stable versions and update themselves on explicit user request. This lifts the automatic-updates exclusion in [ADR 0005](0005-build-candidates-on-tags-and-publish-after-device-acceptance.md) without changing the immutable GitHub Release pipeline, manual device-acceptance gate, or three-asset release contract (`AppImage`, `APK`, `SHA256SUMS`).

## Discovery and integrity

A shared crate, `sparrow-updater`, owns release discovery, SemVer comparison, streaming download, and SHA-256 verification for all installed clients:

- Clients check the fixed public permalink `https://github.com/ponbac/sparrow-tv/releases/latest/download/SHA256SUMS` over HTTPS. Using the immutable release asset directly avoids unauthenticated GitHub REST API rate limits and requires no new release assets.
- Transport follows [ADR 0010](0010-load-channel-icons-in-the-shield-client.md): `rustls` with `webpki-roots`, anonymous GET requests with no cookies, credentials, referrer, or proxy, explicit decompression disabled, hard byte caps and timeouts, and a manual redirect loop (at most five redirects) restricted strictly to HTTPS on `github.com`, `objects.githubusercontent.com`, and `release-assets.githubusercontent.com`.
- `SHA256SUMS` parsing matches the repository release contract: trailing newline, exactly two entries (`Sparrow_<X.Y.Z>_x86_64.AppImage` and `Sparrow_<X.Y.Z>_universal.apk`) in either order, identical strict `MAJOR.MINOR.PATCH` version across both filenames (each component under 1,000, no leading zeros, greater than `0.0.0`), and 64-character lowercase SHA-256 digests.
- When the latest published version is strictly newer than the running product version from `app/package.json`, the download location is derived deterministically as `https://github.com/ponbac/sparrow-tv/releases/download/v<X.Y.Z>/<asset>`.
- Downloads stream into a temporary file while computing SHA-256 and delete the temporary file immediately on digest mismatch, cancellation, or transport failure.
- Production binaries keep the GitHub release origin fixed with no runtime override. An opt-in compile-time feature (`loopback-update`), rejected by release builds, permits loopback-only (`127.0.0.1` / `[::1]`) manifest URLs for local end-to-end verification.

## Desktop AppImage replacement and restart

Desktop enables self-updates only when it proves it is running from the AppImage it will replace:

- Both `APPDIR` and `APPIMAGE` must be absolute paths, `current_exe()` canonicalized must equal `$APPDIR/usr/bin/sparrow-desktop` canonicalized, `$APPIMAGE` must be an owner-owned regular file with ELF and AppImage type 2 (`AI\x02`) magic inside a parent directory whose entries cannot be swapped by other users (owner-only writable or root-owned sticky directory), and the running AppImage runtime must match `$APPIMAGE`'s `(device, inode)` — via `/proc/<ppid>/exe` in `--appimage-extract-and-run` mode, or via the same-UID FUSE daemon holding `/dev/fuse`, sharing a single-endpoint keepalive pipe, and executing `$APPIMAGE` in FUSE mode. Unpackaged development runs or a Sparrow binary launched from another AppImage stay disabled.
- Downloads acquire an exclusive flock on a UID-scoped sibling lockfile beside `$APPIMAGE`, write to a sibling temporary file on the same filesystem, verify SHA-256, inspect AppImage ELF/`AI\x02` headers and apply the destination's live ordinary permission bits (`(mode & 0o777) | 0o100`, never widening a private `0700` install to `0755`) directly on the verified file descriptor, pin the parent directory descriptor (`O_DIRECTORY | O_NOFOLLOW`), re-verify the parent directory, destination, and temporary file `(device, inode)` via `fstat`/`fstatat` immediately before atomic `renameat`, and record the replacement's `(device, inode)` and expected SHA-256 for restart.
- Clicking **Restart to update** opens the replaced path with `O_NOFOLLOW | O_CLOEXEC`, verifies `(device, inode)`, execute bit, AppImage header, and expected SHA-256 on that open descriptor while the UI can still report failure, triggers normal shutdown so Agent Control and embedded playback release cleanly, marks non-stdio descriptors `FD_CLOEXEC` so the pinned type 2 runtime's FUSE keepalive pipe closes and unmounts the old image, scrubs AppImage runtime variables, preserves user arguments and extract-and-run mode when the current `$APPDIR` is not on FUSE, and executes the verified descriptor via `execveat`.

## Android TV and handheld installation

Shield TV, Android phones, and Android tablets share the single universal APK (`xyz.ponbac.sparrow`) and the same `PackageInstaller.Session` update path:

- `AndroidManifest.xml` declares `REQUEST_INSTALL_PACKAGES` and an unexported `UpdateInstallReceiver`. Debug builds (`xyz.ponbac.sparrow.shield`) disable self-updates unless explicitly built with the development loopback feature.
- Android's OS enforces release signing-key continuity ([android-signing-identity.json](../../release/android-signing-identity.json)) and strictly increasing `versionCode` in addition to the SHA-256 check.
- One process-scoped Rust worker owns the cached APK under `<cacheDir>/updates/`, serializes download/install attempts, performs startup cleanup once per process (not in `Activity.onCreate`), and reconciles or abandons leftover `PackageInstaller` sessions after process death. A cold-started receiver exits safely without requiring `ShieldActivity` to have loaded `libsparrow_shield.so`.
- Downloads transition to `ReadyToInstall` once verified. Install sessions register their session ID before `commit()`, use an explicit mutable `PendingIntent` for `targetSdk = 36`, and check foreground eligibility (resumed Activity, not Watch, fullscreen, or picture-in-picture) before launching `STATUS_PENDING_USER_ACTION`. If confirmation must wait or the user lacks unknown-sources permission, the verified APK stays ready for the next **Install** action. On handhelds, `Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES` opens Sparrow's permission toggle directly; when Android TV lacks that settings intent, the UI shows the TV Settings path instead.

## Guide presentation

- Startup triggers one silent background check shortly after first paint (skipped in fixture mode). Automatic check failures stay silent; manual checks report status in the `Sources` sheet.
- Update indicators never steal focus, never cover live video, and are hidden in fullscreen, Pocket Watch, and picture-in-picture.
- Full-band layouts with room beside inline Search show a quiet focusable pill beside `Sources` when an update is available, downloading, or ready; compact Pocket toolbars and narrow docked tablet toolbars fall back to an ice-accent badge dot on the `Sources` button so inline Search stays usable. Activating the pill opens `Sources` focused on the Update control. Inline Search geometry, live editor bounds, and pointer routing share the same width check.
- The `Sources` sheet holds the current version, status/progress, and contextual update action directly below `Ambient` and above source status so expanding diagnostics never shifts it. Checking and downloading never interrupt an active Playback Session.

## Revisit gates

Revisit this design if `ponbac/sparrow-tv` becomes private, if Desktop requires offline cryptographic signatures beyond HTTPS + `SHA256SUMS` (such as Ed25519/minisign verification), or if Android distribution expands to a store that restricts `REQUEST_INSTALL_PACKAGES`.
