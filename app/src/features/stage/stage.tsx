import { Maximize2 } from "lucide-react";
import { useEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import type { ChannelId } from "../../client/contracts";
import { handleGuideDockArrowKey } from "../guide/guide-navigation";
import { focusIsInChannelBar, isPictureTap } from "./stage-dom";
import "./stage.css";

/** Inputs for the picture and the block of information beside it. */
export interface StageProps {
  /** The playing Channel, or null while nothing is playing. */
  readonly playingChannel: ChannelId | null;
  /** The player for the playing Channel; null shows the standby note. */
  readonly player: ReactNode;
  /** The info block; it carries the stage heading. */
  readonly info: ReactNode;
  /**
   * What changes Channel from the stage: Theater's row of nearby Channels or
   * pocket's channel bar. Null where there is none.
   */
  readonly rail: ReactNode;
  /** Shows which keys work over the full picture. */
  readonly keyHints: boolean;
  /**
   * Returns from the guide to the full picture. With it, a tap on the picture
   * and the button beside the docked picture both do so: pocket's way back.
   * Null in Theater, where the masthead and the keys do it.
   */
  readonly onShowPicture: (() => void) | null;
}

/** Presents live playback beside or above its information. */
export function Stage({
  playingChannel,
  player,
  info,
  rail,
  keyHints,
  onShowPicture,
}: StageProps) {
  const stageRef = useRef<HTMLElement>(null);
  const monitorRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (playingChannel === null) return;
    // Let search dialogs restore focus first, then move focus to the picture
    // without scrolling the fixed stage.
    const frame = requestAnimationFrame(() => {
      // A press in the channel bar changed the Channel: focus stays on the
      // button, ready for the next press.
      if (!focusIsInChannelBar()) {
        monitorRef.current?.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [playingChannel]);

  const handleStageKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (
      event.defaultPrevented ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      event.nativeEvent.isComposing ||
      document.fullscreenElement != null ||
      !(event.target instanceof HTMLElement)
    ) {
      return;
    }
    const { key, target } = event;
    if (
      key !== "ArrowUp" &&
      key !== "ArrowDown" &&
      key !== "ArrowLeft" &&
      key !== "ArrowRight"
    ) {
      return;
    }
    const stage = stageRef.current;
    if (stage !== null && target.classList.contains("stage__undock")) {
      handleGuideDockArrowKey(event, stage);
    }
  };

  return (
    <section
      className="stage"
      ref={stageRef}
      aria-labelledby="stage-heading"
      onKeyDown={handleStageKeyDown}
    >
      <div
        className="stage__monitor"
        ref={monitorRef}
        tabIndex={-1}
        onClick={
          onShowPicture === null
            ? undefined
            : (event) => {
                if (isPictureTap(event.currentTarget, event.target)) {
                  onShowPicture();
                }
              }
        }
      >
        {player ?? (
          <div className="stage__standby" role="status">
            Nothing playing
          </div>
        )}
      </div>
      {info}
      {onShowPicture === null || playingChannel === null ? null : (
        <button
          className="stage__undock"
          type="button"
          aria-label="Back to the picture"
          onClick={() => {
            onShowPicture();
            // The button leaves the layout with the guide; focus goes on to
            // the picture it returned to.
            monitorRef.current?.focus({ preventScroll: true });
          }}
        >
          <Maximize2 aria-hidden="true" />
        </button>
      )}
      {rail}
      {keyHints ? (
        <p className="stage__keys" aria-hidden="true">
          <span>
            <kbd>↑</kbd>
            <kbd>↓</kbd>
            Change channel
          </span>
          <span>
            <kbd>G</kbd>
            Guide
          </span>
          <span>
            <kbd>/</kbd>
            Search
          </span>
          <span>
            <kbd>F</kbd>
            Full screen
          </span>
        </p>
      ) : null}
    </section>
  );
}
