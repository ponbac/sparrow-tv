/**
 * The Agent Control CLI's `--help` text and its fixed failure hints. This is
 * the CLI's documentation: cli.test.ts fails when a protocol phase or error
 * tag is missing here. Hints are fixed strings, so they can never carry the
 * token, the socket path or catalog data.
 */
import type {
  AgentErrorTag,
  AgentPhase,
} from "../../app/src/features/agent-control/agent-control-response";

/** Failures the CLI detects itself. Exit code 1. */
export type CliErrorTag =
  | "usage"
  | "invalid-wait"
  | "missing-environment"
  | "no-listener"
  | "transport"
  | "closed"
  | "no-response"
  | "invalid-response"
  | "cli";

export const CLI_HINTS: Record<CliErrorTag, string> = {
  usage:
    "Unknown command or wrong arguments. Run `just -- agent --help` for the commands.",
  "invalid-wait":
    "wait needs --phase <phase> and/or --media-advancing, --timeout-ms between 1 and 900000, and --interval-ms between 50 and 10000.",
  "missing-environment":
    "Export SPARROW_AGENT_SOCKET and SPARROW_AGENT_TOKEN in this shell with the values the app was started with.",
  "no-listener":
    "Nothing listens at SPARROW_AGENT_SOCKET. Start the app from this shell with both variables exported (`just run-desktop`) and look for `sparrow-agent-control: listening` on its stderr.",
  transport:
    "The socket connection failed. Check that SPARROW_AGENT_SOCKET names the app's socket and that this user can open it.",
  closed:
    "The app closed the connection without replying. It may be shutting down; run `just agent ping`.",
  "no-response":
    "The app accepted the connection but did not reply within 20 seconds. Run `just agent ping`; restart the app if that hangs too.",
  "invalid-response":
    "The app's reply did not match this CLI's protocol. Build the app and run the CLI from the same checkout.",
  cli: "Unexpected CLI failure. Details are withheld because they can contain the socket path or token.",
};

/** Error envelopes from the app. Exit code 2; stdout holds the envelope. */
export const APP_HINTS: Record<AgentErrorTag, string> = {
  "invalid-request":
    "The app rejected the request: an empty or overlong term, or a CLI and app from different checkouts.",
  unavailable:
    "The app could not act now: the Guide did not take the request, or another tune or stop is still running. Retry once `just agent ping` reports ready: true.",
  unauthenticated:
    "SPARROW_AGENT_TOKEN in this shell differs from the app's. Export the token the app was started with, or restart the app from this shell.",
  "catalog-not-ready":
    "The Channel Catalog is not loaded yet. Wait until `just agent ping` reports ready: true.",
  "channel-not-found":
    "No Channel name contains this term. Find the full name with `just agent search <term>`.",
  "search-incomplete":
    "The term matches more Channels than one search page holds. Use a longer, more specific name.",
  timeout:
    "The request missed its deadline, or a later stop cancelled it, before it took effect. Run `just agent snapshot` to see what is playing.",
  "cleanup-failed":
    "stop could not confirm that the player was released. Run `just agent snapshot`; restart the app if this repeats.",
  "ambiguous-channel":
    "Several Channels match; `names` lists them. Tune one of those exact names.",
};

/** Printed with exit code 3. */
export const WAIT_TIMEOUT_HINT =
  "wait's conditions did not all hold before --timeout-ms. `last` holds the last response.";

const PHASES: Record<AgentPhase, string> = {
  idle: "No playback is running for the selected Channel.",
  starting: "Opening the Channel. No picture yet.",
  playing: "The player is running. Only this phase has a media object.",
  suspending: "The player is being released to pause.",
  paused:
    "Held by the viewer or because the window is not visible. The player is released.",
  "replacing-audio": "Restarting the player on another Audio Track.",
  recovering:
    "Restarting after a stall or error. recoveryCount rises with each attempt.",
  stopping: "Releasing the player after stop.",
  failed: "Playback gave up. The window shows the failure.",
};

function table(rows: Record<string, string>): string {
  const width = Math.max(...Object.keys(rows).map((key) => key.length)) + 2;
  return Object.entries(rows)
    .map(([key, text]) => `  ${key.padEnd(width)}${text}`)
    .join("\n");
}

export const USAGE = `Drive a running Sparrow desktop on Linux over Agent Control, a local Unix
socket. Search the Channel Catalog, tune a Channel and read playback
diagnostics instead of clicking the window.

Start the app so the socket exists (building needs the system libmpv
development package, libmpv-dev on Debian and Ubuntu):
  export SPARROW_AGENT_SOCKET="$XDG_RUNTIME_DIR/sparrow-agent.sock"
  export SPARROW_AGENT_TOKEN="$(openssl rand -hex 16)"
  just run-desktop &
  just agent ping
For a release build, run \`just build-desktop\` and start
target/release/sparrow-desktop from the same shell.

The app listens only when both variables are valid in its own environment.
It prints "sparrow-agent-control: listening" or "sparrow-agent-control:
unavailable" on stderr. Run this CLI with the same two values. A launcher or
desktop-file start does not inherit them.
  SPARROW_AGENT_SOCKET  Absolute path of at most 100 bytes, without "..", under
                        $XDG_RUNTIME_DIR or /tmp. The app creates it with mode 0600.
  SPARROW_AGENT_TOKEN   16 to 128 printable ASCII characters, no spaces.
The app keeps its data in $XDG_DATA_HOME/xyz.ponbac.sparrow, or
~/.local/share/xyz.ponbac.sparrow. Choose another directory with
SPARROW_DATA_DIR or \`just run-desktop --data-dir DIRECTORY\`.

Commands (\`just agent <command>\`; put flags after \`--\`, as in \`just -- agent --help\`):
  ping           Handshake. ready: true means the Guide is active, its Channel
                 Catalog is loaded and the Playback Runner is available.
  search <term>  Names and groups of Channels whose name contains the term (at most 40).
  tune <term>    Start playing the one Channel the term names.
  snapshot       The current Channel name and playback diagnostics.
  stop           Stop the Playback Session, including a tune that has not taken
                 effect. Succeeds when nothing is playing.
  wait [--phase <phase>] [--media-advancing] [--timeout-ms <n>] [--interval-ms <n>]
                 Poll snapshot until every given condition holds.
                 --timeout-ms is 1 to 900000 (default 30000) and includes socket time.
                 --interval-ms is 50 to 10000 (default 500).
                 --media-advancing needs two consecutive snapshots of the same
                 Channel, both playing and unpaused with the same recoveryCount,
                 in which currentTimeMs and presentedFrames both rise.
search and tune join the remaining arguments into one term, so
\`just agent tune Coral Sound HD\` needs no quotes.

Choosing a Channel with tune:
  Names are compared ignoring case and repeated spaces. A name equal to the term
  wins. Otherwise exactly one name may contain the term: several matches return
  ambiguous-channel with their names, and more matches than one search page
  return search-incomplete. Names include the quality token ("Coral Sound HD"),
  while the Guide shows quality variants as one row under the base name, so
  copy the name from search or ambiguous-channel.

Typical loop:
  just agent search "Coral Sound"
  just agent tune Coral Sound HD
  just agent wait --phase playing --timeout-ms 45000
  just agent wait --media-advancing --timeout-ms 45000
  just agent snapshot        # again after 20 to 60 seconds

Exit codes. stdout always holds one JSON document:
  0  Success. stdout holds the app's response.
  1  CLI failure. stdout holds {"ok":false,"error":{"_tag":<CLI error>}}.
  2  The app returned an error envelope. stdout holds it.
  3  wait timed out. stdout holds {"ok":false,"error":{"_tag":"timeout"},"last":<last response>}.
Every failure also prints one fixed hint line on stderr. Hints never contain
the token, the socket path or catalog data.

CLI errors (exit 1):
${table(CLI_HINTS)}

App errors (exit 2):
${table(APP_HINTS)}

Reading a snapshot:
  {"ok":true,"result":{"_tag":"snapshot","channelName":"Coral Sound HD",
   "diagnostics":{"version":2,"phase":"playing","engine":"embedded-libmpv",
   "recoveryCount":0,"media":{"paused":false,"currentTimeMs":12000,
   "presentedFrames":240,"droppedVideoFrames":0},
   "controls":{"volumePercent":100,"muted":false,"fullscreen":false}}}}
  channelName and diagnostics are both null when no Channel is selected.
  media is null outside playing. presentedFrames counts new pictures the
  renderer published; droppedVideoFrames adds the decoder and video-output
  drop counters. One snapshot proves nothing about motion: compare two, or
  use wait --media-advancing.
  diagnostics never holds a Playback Source, URL or token. channelName comes
  from the viewer's own catalog; keep it out of public issues.
  guide is there unless the app predates it:
   "guide":{"screen":"home","homeState":"ready","focus":"home:nextUp:0",
   "channel":412,"rows":{"forYou":2,"watched":3,"startedRecently":0,"nextUp":5,"later":11},
   "history":"ready","followed":1,"hub":{"state":"ok","contactAgeSeconds":180,
   "sports":2,"sharing":true,"sentAgeSeconds":60,"readAgeSeconds":30,
   "follows":"ok","followsAgeSeconds":45,"followsCounts":{"over":0,"other":0,
   "unresolved":0,"unkept":0,"unreadable":0,"unrepresentable":0}},
   "follows":{"state":"ready","teams":3,"phrases":1,"records":5,"waiting":0}}
  screen is the screen under the toolbar, home or guide. homeState is loading,
  ready, empty or readFailed; rows counts Home's cards per row. On Home, focus
  is a row and card (home:nextUp:0, :more on a "+N" chip), a Carrier sheet
  entry and member (home:carriers:1:0), Follow row (home:carriers:follow:0)
  or its Close (home:carriers:close), a toolbar control (home:toolbar:switch),
  home:openGuide or home:none; on the Guide it is the Guide's focus kind,
  such as Channel, or Dock. In the list of Follows it is follows:close or a
  row's index (follows:row:0). channel is the focused
  Channel Number, on Home the focused card's default Channel. history is
  loading, ready or off. hub is there unless the app predates the Hub: state
  is loading, off (no Hub set up), unchecked, checking, removing, ok,
  unreachable, refused, misconfigured or unexpected, and contactAgeSeconds is
  how long ago a check last succeeded in this run. sports counts Home's cards
  labelled with the Sport the Hub likely gave them; an app from before Sport
  on Home leaves it out. sharing says whether this device shares its Watch
  History with the Hub, sentAgeSeconds how long ago a send last succeeded
  in this run, and readAgeSeconds how long ago reading the other devices'
  viewings last succeeded in this run; an app from before sharing leaves the
  three out, and one from before reading leaves out readAgeSeconds. hub.follows
  says how syncing Follows stands, the first that holds: none (no Hub saved),
  follows-off, over (the Hub's list held more than this device read or
  keeps), failed, ok (synced, nothing waiting) or waiting. followsAgeSeconds
  is how long ago a round last went through in this run, and followsCounts
  counts what that round did not take in: over the bound, other kinds,
  unresolved, unkept and unreadable items, and unrepresentable replies. An
  app from before Follows sync leaves the three out. guide
  holds no Event, service or Channel text, no Sport per Event, no Hub
  address or token, no device id, no read position and no Watch History
  record or count.
  followed counts Home's cards drawn with the mark of a followed Event.
  follows is this device's list: state is loading, ready or off (it could
  not be read, so it is off for this run), teams and phrases count active
  team and title Follows, records counts what the list keeps, removed
  Follows among them, and waiting counts the teams and titles a Hub has yet
  to hold (an app from before Follows sync leaves it out). An app from
  before Follows leaves both out. Neither holds a Follow's text or which
  Events are followed.

Phases:
${table(PHASES)}

Triage:
  Restart loop: phase keeps returning to recovering and recoveryCount rises.
  Frozen picture: phase stays playing while presentedFrames stays flat.
  Sound: moving video does not prove audio. Check muted and volumePercent in
  controls, then listen to or record Sparrow's own audio output. A recording
  of the whole desktop can capture another application's sound.`;
