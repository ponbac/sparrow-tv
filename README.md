<p align="center">
  <img src="release/icons/sparrow-desktop.png" width="92" alt="">
</p>
<h1 align="center">Zippa</h1>
<p align="center">
  <strong>A fast, native live TV guide for Android TV, Android phones and Linux.</strong><br>
  Browse your whole M3U playlist without missing a minute of the match.
</p>
<p align="center">
  <a href="https://github.com/ponbac/sparrow-tv/releases/latest"><strong>Download Zippa</strong></a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#controls">Controls</a> ·
  <a href="#build-and-explore">Build and explore</a>
</p>

![Browsing thousands of channels, searching for barc, opening Barcelona v Madrid in fullscreen and switching back to Wild North](docs/images/guide-navigation.gif)

**10,000 channels. 40,000 programmes.** Jump from channel 1 to 3,001 to 9,001 and back while *Wild North* keeps playing. Type `barc`, pick *Barcelona v Madrid* and take the match fullscreen.

Recorded at **1× speed** on a 1080p Android TV emulator with scripted remote and keyboard input. The 18-second loop uses a preloaded guide, 10,000 cached channel icons and two original animations streamed locally.

[View the Guide in high resolution](docs/images/guide.webp) · [See the fullscreen player](docs/images/fullscreen.webp)

## Find something worth watching

**See what’s worth watching.** When your playlist lists matches and other events, the installed apps open on **Home**. It joins every service that shows a match, tells you which competition it is, and puts the teams you follow first. Your viewing stays on the device and moves what you like up the list.

**Catch the start.** The **Now** grid shows what’s on, how far along it is and what comes next. Switch to **Timeline** to see whether the film ends before kick-off. Search by programme or channel name, or hide whole groups you never watch.

**Keep your place.** Bring the match back into the Guide while you look around. In fullscreen, **Pause** and **More** sit in the corner, leaving the bottom-right scoreboard clear. Older Android devices using OpenGL get a slim control strip. Change channels and a dial briefly shows the neighbouring stations.

**Take it with you.** On a phone, watch in portrait with the schedule underneath the picture, rotate for fullscreen or use picture in picture on supported devices. Switch audio tracks or choose a different quality when your source offers them.

**Put it on a friend’s TV.** Tap the cast button on an Android phone and pick a Chromecast, Google TV or other TV with Google Cast on the same Wi-Fi. The phone feeds the TV and becomes its remote, even with the screen off. The TV never sees your playlist or its address. HEVC channels switch to a lower quality when there is one.

<p align="center">
  <img src="docs/images/timeline.webp" width="76%" alt="TV timeline comparing the current and upcoming programmes across seven channels while Wild North plays">
  <img src="docs/images/phone.webp" width="19.25%" alt="Android phone in portrait showing Wild North, playback controls and the next three programmes">
</p>

*The screenshots use fictional channels and an AI-generated wildlife still.*

## Get started

Download the [latest release](https://github.com/ponbac/sparrow-tv/releases/latest). Zippa is a player. You supply the channels and any subscription they require.

| Device | What to install |
| --- | --- |
| Android TV, NVIDIA Shield or Android phone | Install the universal APK on Android 8.0 or later. It works on every supported device. To save space, choose the `arm64-v8a` APK for a recent phone or a 64-bit Shield, or `armeabi-v7a` for a 32-bit Shield. Updates pick the right one for you. |
| Linux on x86-64 | Download the AppImage, make it executable in the file’s properties and open it. |

1. Paste your provider’s **M3U** address and choose **Next**.
2. Enter an **XMLTV** address for programme times and descriptions and select **Load channels**. Alternatively, choose **Skip for now** and add it later under **Settings**.
3. Choose **Open the guide** and select a channel to start watching.

Zippa speaks English and Swedish. Choose under **Settings** → **Language**.

To get new versions without looking for them, open **Settings** and turn on **Automatic updates**. Linux runs the new version the next time you start Zippa. Android 12 and later normally install it after you leave the app. On Android 11 and earlier, including Shield, Android asks you to confirm each one. Android downloads updates automatically only on networks without a data limit, such as Wi-Fi.

Keep your playlist link private. It can contain your account credentials.

## Controls

| Input | Browse | Watch |
| --- | --- | --- |
| **TV remote** | Move with the D-pad. Press OK to tune, then OK again on the same channel for fullscreen. | Press OK to show controls. With no button focused, Up and Down change channels. Back closes a menu or returns to the Guide. |
| **Keyboard** | Use arrows and Enter. Press `/` to search or Page Up and Page Down to move a screen at a time. | `F` fullscreen · `Space` pause or resume · `M` mute · `G` Guide |
| **Touch** | Tap a channel. Switch between Watch and Guide to browse during playback. | Tap the picture for controls. Open **More** for stream options. |

When you resume a paused channel, you rejoin the live broadcast. **Restart stream** reconnects to the channel.

## Why the guide feels fast

The installed apps keep a local copy of the channel list and schedule. Search runs against that copy, and the Guide loads channels in pages. If a refresh fails, you can still browse the last saved listings. Live playback still needs a working stream.

Moving the highlight leaves the current stream alone. When you change channels rapidly, Zippa waits briefly for you to settle on one before opening it. That way, scrolling past ten stations doesn’t start ten streams.

## Build and explore

The installed apps share a [Rust catalogue](crates/sparrow-core), [Guide state](crates/sparrow-guide-session) and [Rune Guide](crates/sparrow-guide-rune). Linux uses [libmpv](crates/sparrow-mpv-player). Android uses [Media3](app/android-playback). [Casting](crates/sparrow-cast) uses Google's own receiver app. The repository also contains a [web client](app) and [server](crates/sparrow-server).

For a local demo on Linux, use the [pinned tools](mise.toml), the [Rust toolchain](rust-toolchain.toml) and the [Linux build dependencies](.github/workflows/ci.yml). With Python 3 and FFmpeg installed, run these in separate terminals from the repository root.

```sh
python3 scripts/debug/shield-fixture.py
```

```sh
just run-desktop --fixture
```

The demo uses a generated lineup and a temporary data directory. For live editing with the [pinned Rune CLI](.rune-pin.json) and Dioxus CLI 0.7.10, run `just dev-desktop -- --fixture` instead.

For Android, follow the [TV emulator setup](app/src-shield/android/README.md) or the [phone setup](docs/debug/android-mobile-review.md). Run `just check` for the Rust and app checks.
