import type { HostedPlaybackFailure } from "./mpegts-engine";

/** Safe failure vocabulary renderable by the hosted playback chrome. */
export type PlaybackFailure = HostedPlaybackFailure;

/** User-visible state owned by hosted live playback. */
export type PlayerState =
  | { readonly _tag: "starting" }
  | { readonly _tag: "playing" }
  | { readonly _tag: "autoplay-blocked" }
  | {
      readonly _tag: "recovering";
      readonly attempt: number;
      readonly failure: PlaybackFailure;
    }
  | { readonly _tag: "stopping" }
  | {
      readonly _tag: "failed";
      readonly failure: PlaybackFailure;
      readonly retryable: boolean;
    };

/** Produces safe status copy for every closed player state. */
export function playerPresentation(state: PlayerState): {
  readonly status: string;
  readonly title: string;
  readonly detail: string;
} {
  switch (state._tag) {
    case "starting":
      return {
        status: "Tuning",
        title: "Opening the live signal",
        detail: "Sparrow is connecting this channel.",
      };
    case "playing":
      return {
        status: "On air",
        title: "Live signal",
        detail: "This channel is playing.",
      };
    case "autoplay-blocked":
      return {
        status: "Ready",
        title: "The signal is ready",
        detail: "Your browser needs one more gesture before playing sound.",
      };
    case "recovering":
      return {
        status: "Reconnecting",
        title: `Recovery attempt ${state.attempt}`,
        detail: "The prior request is released before Sparrow reconnects.",
      };
    case "stopping":
      return {
        status: "Stopping",
        title: "Closing the player",
        detail: "Sparrow is confirming final resource cleanup.",
      };
    case "failed":
      return failurePresentation(state.failure, state.retryable);
  }
}

/** Returns whether a common failure may be retried by its owning policy. */
export function isRetryable(failure: PlaybackFailure): boolean {
  switch (failure) {
    case "authentication-required":
    case "source-unavailable":
    case "source-timeout":
    case "stream-interrupted":
      return true;
    case "channel-not-found":
    case "source-rejected":
    case "source-invalid":
    case "media-unsupported":
    case "browser-unsupported":
      return false;
  }
}

/** Returns the hosted manual-retry label for a safe playback failure. */
export function retryLabel(failure: PlaybackFailure): string {
  switch (failure) {
    case "authentication-required":
      return "Try after authentication";
    case "stream-interrupted":
      return "Reconnect signal";
    case "source-unavailable":
    case "source-timeout":
      return "Try signal again";
    case "channel-not-found":
    case "source-rejected":
    case "source-invalid":
    case "media-unsupported":
    case "browser-unsupported":
      return "";
  }
}

function failurePresentation(
  failure: PlaybackFailure,
  retryable: boolean,
): {
  readonly status: string;
  readonly title: string;
  readonly detail: string;
} {
  switch (failure) {
    case "authentication-required":
      return {
        status: "Access needed",
        title: "Playback needs authentication",
        detail: "Authenticate with this Sparrow deployment, then try the signal again.",
      };
    case "channel-not-found":
      return {
        status: "Channel gone",
        title: "That channel left the catalog",
        detail: "Choose a channel from the guide.",
      };
    case "source-rejected":
      return {
        status: "Source rejected",
        title: "The provider refused this signal",
        detail: "Choose another channel or refresh the sources.",
      };
    case "source-invalid":
      return {
        status: "Invalid signal",
        title: "The provider returned an invalid signal",
        detail: "Choose another channel. Trying this one again will not repair it.",
      };
    case "source-timeout":
      return {
        status: "Source timeout",
        title: "The signal took too long to answer",
        detail: "Try the channel again when the provider is responsive.",
      };
    case "source-unavailable":
      return {
        status: "Source offline",
        title: "The live signal is unavailable",
        detail: retryable
          ? "Try this channel again or choose another."
          : "Choose another channel or refresh the sources.",
      };
    case "stream-interrupted":
      return {
        status: "Signal lost",
        title: "The live stream was interrupted",
        detail: "Reconnect to resume at the live edge.",
      };
    case "media-unsupported":
      return {
        status: "Format missed",
        title: "This signal cannot play in the browser",
        detail: "The channel answered, but its media format is not supported here.",
      };
    case "browser-unsupported":
      return {
        status: "Player missing",
        title: "This browser cannot play MPEG-TS",
        detail: "Open Sparrow in a browser with Media Source live playback support.",
      };
  }
}
