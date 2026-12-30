# Android mobile review

Use the installed APK to check native picture placement, system bars, the soft
keyboard, rotation, and background/resume. Judge video pacing and decoder behavior
on physical hardware at the display's resolution.

## Phone setup

Set `ANDROID_HOME` to your SDK. Use an isolated AVD to keep personal Source
Configuration out of the review. With the phone system image installed, run:

```sh
avdmanager create avd --name sparrow-mobile-review \
  --package 'system-images;android-36;google_apis;x86_64' --device pixel_6
emulator -avd sparrow-mobile-review -no-snapshot -gpu swiftshader
```

Select the target with `adb devices` and set `ANDROID_SERIAL`. From the
repository root, build and install on the x86-64 emulator:

```sh
SPARROW_SHIELD_ABI=x86_64 just build-android-debug
adb install -r app/src-shield/android/app/build/outputs/apk/debug/app-debug.apk
```

For an arm64 phone, use `SPARROW_SHIELD_OPTIMIZED=1 just build-android-debug`
with the default ABI.
Configure generated M3U and EPG Sources. For a local test feed, run
[`shield-fixture.py`](../../scripts/debug/shield-fixture.py) and map its port
with `adb reverse tcp:18108 tcp:18108`. Use a fixture with two Audio Tracks
when checking track selection. Capture the device with `adb exec-out screencap -p`.
Keep Source Configuration and private playback data out of captures and logs.

## Phone checklist

- Check initial setup and a populated Guide in portrait and landscape. Tune
  from the portrait Guide and verify Watch shows moving video, playback
  details, and the channel bar. Open **More** and check that the picture
  leaves the menu and controls clear.
- Return to the Guide and back to Watch. Check the picture follows its slot.
  Repeat while paused and while a disconnected feed recovers. Confirm the
  still, status and controls stay aligned with the picture.
- Use previous and next in the channel bar, including quick presses and a
  hidden Channel Group. Check that the final Channel matches the selection
  and the lower third settles when it tunes.
- Open Search from Watch, then **Choose groups** and **Settings** while
  playing. Verify that controls remain reachable with the keyboard up in
  both orientations. Scroll the Guide and the Watch description and check
  picture placement. Fail and restore a refresh to check placement when
  the retained-catalog banner appears and clears.
- Pick a later hour in the time chip and verify the Programme times. Tune a
  Channel while browsing that hour and return the time chip to **Now**.
- Rotate from live portrait Watch to fullscreen and back. Check Back from
  fullscreen and repeat with paused playback and with manually selected
  fullscreen. The rotated Guide and paused Watch use the split layout.
  Manually selected fullscreen persists across rotation. Check control hiding,
  touch to reveal, and system bar restoration on exit.
- Switch Audio Tracks and Channels, pause and resume, and background and
  return. Check recovery and Stop for overlapping Playback Sessions. On
  a device without the relevant codec, try a fixture with only AC-3,
  E-AC-3, or MPEG audio layer II and verify audible output through the
  bundled decoder. An active track can be checked with
  `adb shell dumpsys media.audio_flinger`.
- On a device that supports picture-in-picture, go Home during playback.
  Check the picture advances, try Pause and Play in the window, expand it,
  and dismiss it. Lock and unlock the device while the window is open.
  Repeat with system picture-in-picture permission disabled and check that
  hidden playback suspends.

## Android TV and NVIDIA Shield

Use the [Shield emulator setup](../../app/src-shield/android/README.md) for a
synthetic run. Drive focus with `adb shell input keyevent KEYCODE_DPAD_DOWN`,
`adb shell input keyevent KEYCODE_DPAD_CENTER`, and
`adb shell input keyevent KEYCODE_BACK`. Repeat with the physical remote and
controller on Shield.

- Switch between Now and Timeline and check D-pad focus on the Guide,
  Channel Groups, and Settings. Check keyboard dismissal.
- Center or gamepad **A** tunes a Channel in the dock. A fresh press on the
  playing Channel opens fullscreen. Back returns to the Guide, restores focus,
  and leaves playback docked. Try it with a paused picture.
- In fullscreen, reveal the controls and use Up/Down from the picture to
  change Channels. Try L1/R1 or the dedicated Channel keys in the Guide and
  fullscreen. Check focus and the picture after returning with Back.
- Check that Search and sheet veils leave the docked picture clear and that
  Channel Icon locations stay out of logcat.
- With a 4K feed, compare the video buffer, crop, and display frame in
  `adb shell dumpsys SurfaceFlinger` with the active HDMI mode. Check that
  the Guide stays aligned across fullscreen and after closing the keyboard.

## Catalog startup

Use Source Snapshots from a large synthetic catalog, for example 1,000 Channels
and 96,000 Programmes. Force-stop the app and measure from the next launch
request to the first usable Guide and to the first Guide with restored
Programmes. An incompatible update may show Channels while Programmes restore.
Repeat after the processed cache is rebuilt and offline with the same snapshots.
Check Channel and Programme search offline, then resume playback after reconnecting.
