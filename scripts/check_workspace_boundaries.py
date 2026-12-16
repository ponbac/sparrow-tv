"""Check dependency declarations across workspace members without fetching crates."""

import json
import subprocess
import sys
from collections import deque


INSTALLED = (
    "sparrow-desktop",
    "sparrow-desktop-host",
    "sparrow-guide-rune",
    "sparrow-guide-ui",
    "sparrow-guide-session",
    "sparrow-installed-catalog",
    "sparrow-installed-playback",
    "sparrow-mpv-player",
    "sparrow-shield",
    "sparrow-tv-guide",
)
NORMAL_AND_BUILD = (None, "build")


def dependency_paths(workspace, root, kinds):
    """Follow workspace declarations across all target and feature tables."""
    pending = deque([(root,)])
    visited = {root}
    while pending:
        path = pending.popleft()
        for edge in workspace[path[-1]]:
            name = edge["name"]
            if edge["kind"] not in kinds or name in visited:
                continue
            visited.add(name)
            dependency_path = (*path, name)
            yield dependency_path
            if name in workspace:
                pending.append(dependency_path)


def diagnostic(path, reason, fix):
    return f"{' -> '.join(path)}\n  {reason}\n  {fix}"


def violations(workspace):
    core = "sparrow-core"
    server = "sparrow-server"

    for edge in workspace[core]:
        name = edge["name"]
        if (
            name in workspace
            or name in {"axum", "reqwest", "tauri"}
            or name.startswith(("gpui", "rune"))
        ):
            yield diagnostic(
                (core, name),
                "The domain is shared by Hosted Web and installed clients.",
                "Move the dependency to the adapter or test the integration in its owning crate.",
            )

    for client in INSTALLED:
        for path in dependency_paths(workspace, client, NORMAL_AND_BUILD):
            if path[-1] in {server, "axum"}:
                yield diagnostic(
                    path,
                    "Installed clients own their catalog and playback without the Hosted Web server.",
                    "Use sparrow-installed-catalog for catalog access or sparrow-source-http for source HTTP.",
                )

    for path in dependency_paths(workspace, server, NORMAL_AND_BUILD):
        if path[-1] in INSTALLED or path[-1] == "sparrow-snapshot-store":
            yield diagnostic(
                path,
                "Hosted Web owns an in-memory Snapshot Store and runs independently of installed clients.",
                "Use the server's Snapshot Store or share domain behavior through sparrow-core.",
            )

    for path in dependency_paths(workspace, "sparrow-guide-rune", NORMAL_AND_BUILD):
        if path[-1] in {
            "sparrow-desktop",
            "sparrow-desktop-host",
            "sparrow-shield",
            "sparrow-mpv-player",
            "sparrow-updater",
            "sparrow-guide-ui",
            "android-activity",
            "jni",
            "ndk",
            "raw-window-handle",
            "winit",
        } or path[-1].startswith(("gpui", "libmpv", "mpv", "wayland-", "x11")):
            yield diagnostic(
                path,
                "The Rune Guide must run independently of the desktop and Android hosts.",
                "Keep native playback and platform integration in the host.",
            )

    for guide in ("sparrow-tv-guide", "sparrow-guide-session"):
        for path in dependency_paths(workspace, guide, NORMAL_AND_BUILD):
            if path[-1].startswith(("gpui", "rune")):
                yield diagnostic(
                    path,
                    "Guide state must be testable without a renderer.",
                    "Keep rendering dependencies in the UI crates.",
                )


def self_test():
    workspace = {name: [] for name in (*INSTALLED, "sparrow-core", "sparrow-server")}
    workspace["sparrow-desktop"] = [{"name": "sparrow-updater", "kind": None}]
    axum = {"name": "axum", "rename": "test_http", "kind": "dev"}
    workspace["sparrow-updater"] = [axum]
    if list(violations(workspace)):
        raise RuntimeError("Boundary checker self-test rejected a transitive dev dependency")

    axum["kind"] = "build"
    errors = list(violations(workspace))
    expected_path = "sparrow-desktop -> sparrow-updater -> axum"
    if len(errors) != 1 or errors[0].splitlines()[0] != expected_path:
        raise RuntimeError("Boundary checker self-test missed a transitive build dependency")

    axum["kind"] = "dev"
    workspace["sparrow-guide-rune"] = [{"name": "sparrow-desktop-host", "kind": None}]
    workspace["sparrow-tv-guide"] = [{"name": "rune", "kind": None}]
    if {error.splitlines()[0] for error in violations(workspace)} != {
        "sparrow-guide-rune -> sparrow-desktop-host",
        "sparrow-tv-guide -> rune",
    }:
        raise RuntimeError("Boundary checker self-test missed a host or renderer dependency")


def main():
    self_test()
    workspace = {}
    for directory in (".", "rune"):
        metadata = subprocess.check_output(
            ["cargo", "metadata", "--offline", "--locked", "--no-deps", "--format-version", "1"],
            cwd=directory,
        )
        for package in json.loads(metadata)["packages"]:
            workspace[package["name"]] = package["dependencies"]
    errors = list(violations(workspace))
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print("Workspace dependency boundaries and self-test passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
