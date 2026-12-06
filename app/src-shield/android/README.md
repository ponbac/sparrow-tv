# Shield development APK

The GPUI backend requires Android API 26 for `libnativewindow`. Verify
launcher icons at launcher size with circle, rounded-square, and themed masks.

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

Guide rendering and GPUI layout live in [sparrow-guide-ui](../../../crates/sparrow-guide-ui).
The Android host and JNI bridge live in [sparrow-shield](../../../crates/sparrow-shield).
