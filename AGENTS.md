# Sparrow TV: notes for agents

Checks: `just check-rust` and `just check-app`. While iterating on Rust, run `cargo nextest run -p <crate>`, not `cargo test`.

Driving the installed app on Linux: use Agent Control (`just agent --help`). Do not click Hyprland windows, inject compositor keys, or OCR the screen. The app runs under scaled XWayland and that path wastes the session. A screenshot shows that a picture moved; it is not a way to steer.

Privacy: never copy Playback Sources, provider URLs, tokens, or `SPARROW_AGENT_TOKEN` into issues, chats, or commit messages. An Agent Control `snapshot` is safe to paste.

Releases, the hosted cutover, and device checks have operator runbooks under `docs/`.

## When an agent gets something wrong

Fix it as high in this list as it will go:

1. Code: change the API or structure so the mistake cannot be written.
2. A type, lint, test, or CI step that fails, with an error that names the fix.
3. Prose: one line here, only for what no check can see.

Docs that restate code go stale and then mislead. Delete them instead of updating them.
