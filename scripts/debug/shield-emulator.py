#!/usr/bin/env python3
"""Control an isolated Android TV emulator and capture visual evidence."""
import argparse
import math
import os
import re
import signal
import socket
import subprocess
import tempfile
import time
from pathlib import Path

AVD = "sparrow-tv-api36"
PACKAGE = "xyz.ponbac.sparrow.shield"
ACTIVITY = f"{PACKAGE}/.ShieldActivity"
APK = Path(__file__).resolve().parents[2] / "app/src-shield/android/app/build/outputs/apk/debug/app-debug.apk"


def dump(adb):
    output = subprocess.check_output([*adb, "shell", "dumpsys", "activity", ACTIVITY,
                                      "--sparrow-guide"], text=True)
    return next((line.strip() for line in output.splitlines() if "sparrow-shield-v4 " in line), "")


def start(sdk, adb, port, gpu):
    log = Path(tempfile.gettempdir()) / f"sparrow-emulator-{port}.log"
    with socket.socket() as probe:
        taken = probe.connect_ex(("127.0.0.1", port)) == 0
    if taken or subprocess.run([*adb, "get-state"], capture_output=True).returncode == 0:
        raise SystemExit(f"Emulator port {port} already in use")
    with log.open("w") as output:
        process = subprocess.Popen([sdk / "emulator/emulator", "-avd", AVD, "-port", str(port),
                                    "-gpu", gpu, "-no-window", "-read-only", "-no-snapshot",
                                    "-memory", "2048", "-no-boot-anim"], stdout=output, stderr=subprocess.STDOUT,
                                   start_new_session=True)
    try:
        for _ in range(150):
            if process.poll() is not None:
                raise SystemExit(f"Emulator exited. See {log}")
            try:
                boot = subprocess.run([*adb, "shell", "getprop", "sys.boot_completed"],
                                      capture_output=True, text=True, timeout=10)
            except subprocess.TimeoutExpired:
                continue
            if boot.stdout.strip() == "1":
                # A fresh boot keeps no reverse mappings; the fixture needs this one.
                subprocess.run([*adb, "reverse", "tcp:18108", "tcp:18108"], check=True)
                return
            time.sleep(2)
        raise SystemExit(f"Emulator boot timed out. See {log}")
    except BaseException:
        os.killpg(process.pid, signal.SIGTERM)
        raise


def frames(video, directory, fps):
    if not math.isfinite(fps) or fps <= 0:
        raise SystemExit("fps must be positive")
    directory.mkdir(parents=True, exist_ok=True)
    if any(directory.iterdir()):
        raise SystemExit("Choose an empty frame directory")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-i", video, "-vf", f"fps={fps}",
                    directory / "frame-%05d.png"], check=True)
    images = sorted(directory.glob("frame-*.png"))
    # Keep the sheet readable even for long recordings.
    samples = images[::max(1, math.ceil(len(images) / 24))]
    subprocess.run(["montage", *samples, "-thumbnail", "320x180", "-tile", "4x",
                    "-geometry", "+2+2", directory / "contact.png"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", help="explicit emulator-NNNN serial")
    sub = parser.add_subparsers(dest="command", required=True)
    for command in ("create", "seed", "dump", "stop"):
        sub.add_parser(command)
    sub.add_parser("start").add_argument("--gpu", default="host", choices=["host", "swiftshader"])
    sub.add_parser("install").add_argument("apk", nargs="?", default=APK)
    key = sub.add_parser("key")
    key.add_argument("keys", nargs="+", choices=("UP", "DOWN", "LEFT", "RIGHT", "CENTER", "BACK",
                                                "CHANNEL_UP", "CHANNEL_DOWN", "BUTTON_L1", "BUTTON_R1",
                                                "MEDIA_PLAY", "MEDIA_PAUSE", "MEDIA_PLAY_PAUSE", "MEDIA_STOP"))
    key.add_argument("--delay", type=float, default=0.25,
                     help="seconds between keys, slept on the device in one shell session")
    sub.add_parser("shot").add_argument("png", type=Path)
    record = sub.add_parser("record")
    record.add_argument("mp4", type=Path)
    record.add_argument("seconds", type=int, choices=range(1, 181), metavar="1..180")
    strip = sub.add_parser("frames")
    strip.add_argument("video", type=Path)
    strip.add_argument("directory", type=Path)
    strip.add_argument("fps", type=float)
    args = parser.parse_args()
    if args.command == "frames":
        return frames(args.video, args.directory, args.fps)
    sdk = Path(os.environ["ANDROID_HOME"])
    # avdmanager on this host writes AVDs under $XDG_CONFIG_HOME/.android; point the emulator there.
    config_home = Path(os.environ.get("XDG_CONFIG_HOME", Path.home()))
    android_user_home = os.environ.setdefault("ANDROID_USER_HOME", str(config_home / ".android"))
    avds = Path(os.environ.setdefault("ANDROID_AVD_HOME", str(Path(android_user_home) / "avd")))
    if args.command == "create":
        if (avds / f"{AVD}.ini").is_file():
            return
        manager = sorted((sdk / "cmdline-tools").glob("*/bin/avdmanager"))[-1]
        subprocess.run([manager, "create", "avd", "-n", AVD, "-k",
                        "system-images;android-36;android-tv;x86_64", "-d", "tv_1080p"],
                       input="no\n", text=True, check=True)
        return
    match = re.fullmatch(r"emulator-([0-9]{4})", args.serial or "")
    if not match or int(match[1]) not in range(5554, 5684, 2):
        parser.error("supply --serial emulator-NNNN with an even console port from 5554 to 5682")
    # Use the adb on PATH, like every other Shield command, so one client talks to the shared server.
    adb = ["adb", "-s", args.serial]

    def run(*command, **kwargs):
        subprocess.run([*adb, *command], check=True, **kwargs)

    if args.command == "start":
        start(sdk, adb, int(match[1]), args.gpu)
    elif args.command == "install":
        run("install", "-r", args.apk)
    elif args.command == "seed":
        run("shell", "am", "start", "-S", "-W", "-n", ACTIVITY)
        run("shell", "am", "broadcast", "-n", f"{PACKAGE}/.FixtureReceiver", "-a",
            f"{PACKAGE}.SEED_FIXTURE")
        for _ in range(60):
            state = dump(adb)
            if "seed=Complete" in state:
                if "setup=None " not in state:
                    # A first launch can already be in the first-run wizard.
                    run("shell", "am", "start", "-S", "-W", "-n", ACTIVITY)
                    for _ in range(60):
                        state = dump(adb)
                        if "setup=None " in state and re.search(r"\bhome_state=(ready|empty)\b", state):
                            break
                        time.sleep(1)
                    else:
                        raise SystemExit(f"Home did not open. Last snapshot: {state}")
                print(state)
                return
            if "seed=Failed" in state:
                break
            time.sleep(1)
        raise SystemExit(f"Seed did not complete. Last snapshot: {state}")
    elif args.command == "dump":
        print(dump(adb) or "No Guide snapshot available")
    elif args.command == "key":
        codes = [key if key.startswith(("CHANNEL_", "BUTTON_", "MEDIA_")) or key == "BACK" else f"DPAD_{key}"
                 for key in args.keys]
        if args.delay > 0:
            script = f"; sleep {args.delay}; ".join(f"input keyevent {code}" for code in codes)
        else:
            script = "input keyevent " + " ".join(codes)
        run("shell", script)
    elif args.command == "shot":
        image = subprocess.run([*adb, "exec-out", "screencap", "-p"], check=True,
                               capture_output=True).stdout
        args.png.write_bytes(image)
    elif args.command == "record":
        remote = f"/data/local/tmp/sparrow-{os.getpid()}.mp4"
        try:
            run("shell", "screenrecord", "--time-limit", str(args.seconds), remote)
            run("pull", remote, args.mp4)
        finally:
            run("shell", "rm", "-f", remote)
    elif args.command == "stop":
        run("emu", "kill")


if __name__ == "__main__":
    main()
