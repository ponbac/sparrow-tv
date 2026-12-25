# Shield development APK

Verify launcher icons at launcher size with circle, rounded-square, and themed masks.

## Build and check

Set `ANDROID_HOME` and install the [pinned SDK packages](../../../release/toolchain.json).
Run `just check-shield-host` to check Rust for Android and run the JVM tests.
Gradle runs `cargo metadata --locked` at the repository root to locate Rune’s
Kotlin sources and MIT licence. Even when assembling prebuilt native libraries, allow Cargo to fetch dependencies
on the first run. The Guide requires Vulkan.

Debug builds optimize native code less than release builds do. Set
`SPARROW_SHIELD_OPTIMIZED=1` before measuring performance or judging motion.

## Android TV emulator

Use Python 3 and FFmpeg with libx264 and drawtext for the fixtures. Install
ImageMagick if extracting a contact sheet. For parallel reviews, use separate
worktrees and free emulator serials. Run from the repository root:

```sh
SPARROW_SHIELD_ABI=x86_64 SPARROW_SHIELD_FIXTURE=1 just build-android-debug
scripts/debug/shield-emulator.py create
```

Run `scripts/debug/shield-fixture.py` in a separate terminal. With a free serial:

```sh
emu() { scripts/debug/shield-emulator.py --serial emulator-5576 "$@"; }
emu start
emu install
emu seed
```

Wait for the Channel Catalog and validated EPG Source before review. Keep the
fixture reachable for playback and remove the reverse mapping for offline checks.
Use `emu stop` when done. See `scripts/debug/shield-emulator.py --help` for controls.

Check that Home and return reattach the picture and that Back followed by
relaunch reopens the Guide while the catalog process survives. In non-fixture
builds, check that dumps omit Source locations, Search terms, and Channel names.

Guide rendering lives in [sparrow-guide-rune](../../../crates/sparrow-guide-rune).
The Android host and JNI bridge live in [sparrow-shield](../../../crates/sparrow-shield).

## Local update rehearsal

Build two debug APKs with the same ABI and debug key. Set
`SPARROW_SHIELD_VERSION_OVERRIDE` to increasing stable versions and save the
first APK before building the second. For the first build set
`SPARROW_SHIELD_LOOPBACK_UPDATE=1` and
`SPARROW_LOOPBACK_UPDATE_BASE_URL=http://127.0.0.1:18109/releases`.
Serve the release’s two-entry `SHA256SUMS` at `releases/latest/download/SHA256SUMS`
and the APK at `releases/download/v<version>/Sparrow_<version>_universal.apk`.
ARM builds first ask for `SHA256SUMS.android` beside the APK and use the
universal APK when the server answers 404. To rehearse a split APK, serve that
file and the APK it lists as well.
Use `adb reverse tcp:18109 tcp:18109` and install the first APK. Check for an
update in Sources. Cancel a download, retry, allow installation in Android
settings, and return to the Guide to confirm. Check the installed version and
saved catalog after relaunch. Release builds exclude this transport.
