# Sparrow TV — notes for agents

Use the domain language in [`CONTEXT.md`](CONTEXT.md). Channel, Playback Session, Playback Source, and Agent Control are defined there.

## Running Rust tests

Run Rust tests with `cargo nextest run`, not `cargo test`. `mise.toml` pins the version. While iterating, narrow the run with `-p <crate>` or a test-name filter; `just check-rust-test` runs the whole workspace the way CI does. Nextest does not run doctests, and the workspace has none; if you add one, add `cargo test --doc --workspace --locked` to `check-rust-test`.

## Installed playback on Linux

Do **not** drive the in-app player by clicking Hyprland windows, injecting compositor keys, or OCR. That path is scaled XWayland and will waste the session.

Use **Agent Control**: a local Unix-socket CLI that searches the Channel Catalog, starts a Playback Session, and reads diagnostics.

Full procedure, environment, commands, and how to read a snapshot: [`docs/debug/agent-control.md`](docs/debug/agent-control.md).

Screenshots (for example Omarchy capture) are evidence that a picture moved. They are not how you steer Sparrow.

## Android and NVIDIA Shield builds

- **Dev (`xyz.ponbac.sparrow.shield`)**: built with `just build-shield-host` (`--release` Rust binary, local Android debug keystore).
- **Release (`xyz.ponbac.sparrow`)**: signed with the long-lived keystore stored in 1Password (`Personal` vault, item `Sparrow TV Android Release Keystore`); public SHA-256 fingerprint is pinned in `release/android-signing-identity.json`. Full setup and `op read` procedure: [`docs/release/maintainer-setup.md`](docs/release/maintainer-setup.md).

## Privacy

Never copy Playback Sources, provider URLs, tokens, or `SPARROW_AGENT_TOKEN` into issues, chats, or commit messages. Agent Control `snapshot` is allowlisted diagnostics plus a Channel name. **Copy diagnostics** in the UI omits the Channel name.
