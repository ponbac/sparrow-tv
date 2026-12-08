import { z } from "zod";

// The only producer is crates/sparrow-desktop/src/linux/agent_control.rs. Its
// socket test and cli.test.ts both check agent-control-snapshot.json, so a
// field the producer adds or drops fails one of them.

const count = z.number().finite().nonnegative();
const label = z.string().regex(/^[a-z][a-z0-9-]{0,63}$/);
const phase = z.enum([
  "idle",
  "starting",
  "playing",
  "suspending",
  "paused",
  "replacing-audio",
  "recovering",
  "stopping",
  "failed",
]);
const media = z.object({
  paused: z.boolean(),
  currentTimeMs: count,
  presentedFrames: count,
  droppedVideoFrames: count,
});
const diagnostics = z.object({
  version: z.literal(2),
  phase,
  engine: label,
  recoveryCount: count,
  media: media.nullable(),
  controls: z.object({
    volumePercent: count,
    muted: z.boolean(),
    fullscreen: z.boolean(),
  }),
});
// Names and counts only: the producer never puts Event, service, Channel or
// Watch History text here.
const guide = z.object({
  screen: z.enum(["home", "guide"]),
  homeState: z.enum(["loading", "ready", "empty", "readFailed"]),
  // A Guide focus kind, a Home focus, or the list of Follows' Close or row
  // index: never what a row names.
  focus: z
    .string()
    .regex(
      /^(?:[A-Za-z]{1,32}|home:[A-Za-z0-9:]{1,48}|follows:(?:close|row:\d{1,4}))$/,
    ),
  channel: count.nullable(),
  rows: z.object({
    forYou: count,
    // Optional so the CLI still reads an installed app from before Watched
    // before; the producer always sends it, and its socket test holds it to
    // the fixture.
    watched: count.optional(),
    startedRecently: count,
    nextUp: count,
    later: count,
  }),
  history: z.enum(["loading", "ready", "off"]),
  // Optional so the CLI still reads an installed app from before the Hub.
  // Never the Hub's address or token.
  hub: z
    .object({
      state: z.enum([
        "loading",
        "off",
        "unchecked",
        "checking",
        "removing",
        "ok",
        "unreachable",
        "refused",
        "misconfigured",
        "unexpected",
      ]),
      contactAgeSeconds: count.nullable(),
      // Absent from an app from before Sport on Home.
      sports: count.optional(),
      // Absent from an app from before sharing Watch History. Never the
      // device's id on the Hub, a record or a count of records.
      sharing: z.boolean().optional(),
      sentAgeSeconds: count.nullable().optional(),
      // Absent from an app from before reading other devices' viewings.
      readAgeSeconds: count.nullable().optional(),
      // How syncing Follows stands, and the counts of the last round that
      // went through. Absent from an app from before Follows sync. Never a
      // Follow's text.
      follows: z
        .enum(["none", "follows-off", "over", "failed", "ok", "waiting"])
        .optional(),
      followsAgeSeconds: count.nullable().optional(),
      followsCounts: z
        .object({
          over: count,
          other: count,
          unresolved: count,
          unkept: count,
          unreadable: count,
          unrepresentable: count,
        })
        .optional(),
    })
    .optional(),
  // Home's cards drawn with the mark of a followed Event, and this device's
  // Follows. Both optional so the CLI still reads an app from before
  // Follows. Never a Follow's text or which Events are followed.
  followed: count.optional(),
  follows: z
    .object({
      state: z.enum(["loading", "ready", "off"]),
      teams: count,
      phrases: count,
      records: count,
      // Absent from an app from before Follows sync.
      waiting: count.optional(),
    })
    .optional(),
});
const snapshot = z.object({
  _tag: z.literal("snapshot"),
  channelName: z.string().nullable(),
  diagnostics: diagnostics.nullable(),
  // Optional so the CLI still reads an installed app from before guide; the
  // producer always sends it, and its socket test holds it to the fixture.
  guide: guide.optional(),
});
const success = z.discriminatedUnion("_tag", [
  z.object({ _tag: z.literal("pong"), ready: z.boolean() }),
  z.object({
    _tag: z.literal("channels"),
    channels: z
      .array(z.object({ name: z.string(), group: z.string() }))
      .max(40),
  }),
  z.object({ _tag: z.literal("tuned"), name: z.string() }),
  snapshot,
  z.object({ _tag: z.literal("stopped") }),
]);
const plainError = z.enum([
  "invalid-request",
  "unavailable",
  "unauthenticated",
  "catalog-not-ready",
  "channel-not-found",
  "search-incomplete",
  "timeout",
  "cleanup-failed",
]);
const response = z.discriminatedUnion("ok", [
  z.object({ ok: z.literal(true), result: success }),
  z.object({
    ok: z.literal(false),
    error: z.union([
      z.object({ _tag: plainError }),
      z.object({
        _tag: z.literal("ambiguous-channel"),
        names: z.array(z.string()).max(40),
      }),
    ]),
  }),
]);

/** Parsed and allowlisted CLI response, without arbitrary error or source fields. */
export type AgentWireResponse = z.output<typeof response>;
/** A fresh socket snapshot usable as a media progression baseline. */
export type AgentSnapshot = z.output<typeof snapshot>;
/** A Playback Session phase as the socket names it. */
export type AgentPhase = z.output<typeof phase>;
/** An error tag the app can return in an error envelope. */
export type AgentErrorTag = z.output<typeof plainError> | "ambiguous-channel";

/** Every phase the socket can report. */
export const agentPhases: readonly AgentPhase[] = phase.options;
/** Every error tag the app can return. */
export const agentErrorTags: readonly AgentErrorTag[] = [
  ...plainError.options,
  "ambiguous-channel",
];

/** Parses socket JSON and projects only protocol fields; malformed input returns null. */
export function parseAgentWireResponse(
  input: unknown,
): AgentWireResponse | null {
  const parsed = response.safeParse(input);
  return parsed.success ? parsed.data : null;
}

/** Requires two playing snapshots from the same Channel with time AND frame growth. */
export function agentMediaAdvanced(
  previous: AgentSnapshot | null,
  current: AgentSnapshot,
): boolean {
  const before = previous?.diagnostics;
  const after = current.diagnostics;
  return (
    previous !== null &&
    previous.channelName === current.channelName &&
    current.channelName !== null &&
    before?.phase === "playing" &&
    after?.phase === "playing" &&
    before.media !== null &&
    after.media !== null &&
    !before.media.paused &&
    !after.media.paused &&
    before.recoveryCount === after.recoveryCount &&
    after.media.currentTimeMs > before.media.currentTimeMs &&
    after.media.presentedFrames > before.media.presentedFrames
  );
}
