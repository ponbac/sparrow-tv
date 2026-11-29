import {
  Maximize2,
  Minimize2,
  RotateCcw,
  Square,
  Volume2,
  VolumeX,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import {
  controlPresentation,
  fullscreenToggleTarget,
  useStageChrome,
} from "../stage/stage-chrome";
import { playerPresentation, type PlayerState } from "./playback-presentation";
import "./hosted-player.css";

/** Accessible playback chrome inputs for hosted live playback. */
export interface PlaybackSurfaceProps {
  readonly channel: { readonly name: string };
  readonly state: PlayerState;
  readonly videoKey: string;
  readonly videoRef: RefObject<HTMLVideoElement>;
  readonly recoveryAction?: {
    readonly label: string;
    readonly onAction: () => void;
  };
  readonly volume: number;
  readonly muted: boolean;
  readonly fullscreen: boolean;
  readonly onVolumeChange: (volume: number) => void;
  readonly onToggleMuted: () => void;
  /**
   * Receives the element to make fullscreen: the chrome's target, or the
   * player section without one. While the player is fullscreen it receives
   * the element that is, to leave it.
   */
  readonly onRequestFullscreen: (surface: HTMLElement) => void;
  readonly onStop: () => void;
  /** Runs synchronously in the gesture; the session owns play and its outcomes. */
  readonly onBeginBlockedPlayback: () => void;
}

/** Accessible playback chrome for the hosted MPEG-TS player. */
export function PlaybackSurface({
  channel,
  state,
  videoKey,
  videoRef,
  recoveryAction,
  volume,
  muted,
  fullscreen,
  onVolumeChange,
  onToggleMuted,
  onRequestFullscreen,
  onStop,
  onBeginBlockedPlayback,
}: PlaybackSurfaceProps) {
  const chrome = useStageChrome();
  const surfaceRef = useRef<HTMLElement>(null);
  const hideControls = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [controlsVisible, setControlsVisible] = useState(true);
  const playing = state._tag === "playing";
  const canHideControls = fullscreen && playing;

  const hideWhenIdle = useCallback(function hideWhenIdle() {
    const section = surfaceRef.current;
    const draggingVolume = section?.querySelector(
      'input[type="range"]:active',
    );
    if (draggingVolume != null) {
      hideControls.current = setTimeout(hideWhenIdle, 2500);
      return;
    }
    if (hideControls.current !== null) {
      clearTimeout(hideControls.current);
      hideControls.current = null;
    }
    setControlsVisible(false);
  }, []);

  const scheduleHide = useCallback(() => {
    if (hideControls.current !== null) {
      clearTimeout(hideControls.current);
      hideControls.current = null;
    }
    if (canHideControls) {
      hideControls.current = setTimeout(hideWhenIdle, 2500);
    }
  }, [canHideControls, hideWhenIdle]);

  const revealControls = useCallback(() => {
    setControlsVisible(true);
    scheduleHide();
  }, [scheduleHide]);

  useEffect(() => {
    setControlsVisible(true);
    scheduleHide();
    return () => {
      if (hideControls.current !== null) {
        clearTimeout(hideControls.current);
        hideControls.current = null;
      }
    };
  }, [scheduleHide]);

  // Whether this section is the document's fullscreen element. The document
  // says so itself: the chrome's target can change while the section is
  // still fullscreen.
  const [sectionFullscreen, setSectionFullscreen] = useState(false);
  useEffect(() => {
    const update = () => {
      const section = surfaceRef.current;
      setSectionFullscreen(
        section !== null && document.fullscreenElement === section,
      );
    };
    document.addEventListener("fullscreenchange", update);
    update();
    return () => document.removeEventListener("fullscreenchange", update);
  }, []);

  const presentation = playerPresentation(state);
  const { reportPicture } = chrome;
  useEffect(() => {
    reportPicture({
      state: state._tag,
      status: presentation.status,
    });
  }, [reportPicture, state._tag, presentation.status]);
  useEffect(() => () => reportPicture(null), [reportPicture]);

  const toggleFullscreen = () => {
    const target = fullscreenToggleTarget({
      fullscreen,
      fullscreenElement: document.fullscreenElement ?? null,
      target: chrome.fullscreenTarget,
      section: surfaceRef.current,
    });
    if (target !== null) {
      onRequestFullscreen(target);
    }
  };

  // While the player section is the fullscreen element the controls are its
  // own inline bar; the shell's slot lies outside what fullscreen draws.
  const controlsPlacement = controlPresentation(chrome, sectionFullscreen);
  const compact = controlsPlacement.variant === "compact";
  // Compact buttons show only an icon; the label stays in the DOM (the
  // accessible name and the text scripts match on) and doubles as the hint.
  const hint = (label: string) => (compact ? { title: label } : {});

  const controls = (
    <div
      className="hosted-player__controls"
      role="group"
      aria-label="Playback controls"
      data-variant={controlsPlacement.variant}
    >
      {state._tag === "autoplay-blocked" ? (
        <button
          key="primary-playback-action"
          className="hosted-player__primary-control hosted-player__recovery"
          type="button"
          onClick={onBeginBlockedPlayback}
        >
          Start audio &amp; video
        </button>
      ) : recoveryAction !== undefined ? (
        <button
          key="primary-playback-action"
          className="hosted-player__primary-control hosted-player__recovery"
          type="button"
          onClick={recoveryAction.onAction}
        >
          <RotateCcw aria-hidden="true" />
          {recoveryAction.label}
        </button>
      ) : null}
      <button
        className="hosted-player__primary-control"
        type="button"
        aria-pressed={muted}
        onClick={onToggleMuted}
        {...hint(muted ? "Unmute" : "Mute")}
      >
        {muted ? (
          <VolumeX aria-hidden="true" />
        ) : (
          <Volume2 aria-hidden="true" />
        )}
        <span>{muted ? "Unmute" : "Mute"}</span>
      </button>
      <label className="hosted-player__volume">
        <span>Volume</span>
        <input
          type="range"
          min="0"
          max="100"
          step="1"
          value={Math.round(volume * 100)}
          aria-label="Volume"
          onChange={(event) =>
            onVolumeChange(Number(event.currentTarget.value) / 100)
          }
        />
      </label>
      <button
        type="button"
        className="hosted-player__primary-control hosted-player__fullscreen"
        aria-pressed={fullscreen}
        data-stage-action="fullscreen"
        onClick={toggleFullscreen}
        title={
          fullscreen
            ? "Exit fullscreen (Esc)"
            : "Fullscreen (F or double-click)"
        }
      >
        {fullscreen ? (
          <Minimize2 aria-hidden="true" />
        ) : (
          <Maximize2 aria-hidden="true" />
        )}
        <span>{fullscreen ? "Exit fullscreen" : "Full screen"}</span>
      </button>
      <button
        className="hosted-player__primary-control hosted-player__stop"
        type="button"
        onClick={onStop}
        {...hint("Stop stream")}
      >
        <Square aria-hidden="true" />
        <span>Stop stream</span>
      </button>
      <p>Provider details remain behind the Sparrow relay.</p>
    </div>
  );

  return (
    <section
      className="hosted-player"
      aria-labelledby="playback-player-heading"
      ref={surfaceRef}
      tabIndex={0}
      data-controls-visible={controlsVisible || !canHideControls}
      onPointerMove={revealControls}
      onPointerDown={revealControls}
      onFocusCapture={revealControls}
      onChangeCapture={revealControls}
      onKeyDown={(event) => {
        const target = event.target instanceof HTMLElement ? event.target : null;
        if (event.key !== "Escape") {
          revealControls();
        }
        // Portalled controls still bubble here through React.
        if (
          target !== null &&
          target.closest(
            'input, select, textarea, [contenteditable="true"], [role="menu"]',
          )
        ) {
          return;
        }
        if (
          event.key.toLowerCase() === "f" &&
          !event.repeat &&
          !event.ctrlKey &&
          !event.metaKey &&
          !event.altKey
        ) {
          event.preventDefault();
          toggleFullscreen();
        }
      }}
    >
      <div className="hosted-player__heading">
        <h2 id="playback-player-heading">{channel.name}</h2>
        <div
          className="hosted-player__state"
          data-state={state._tag}
          role="status"
          aria-live="polite"
        >
          <span aria-hidden="true" />
          {presentation.status}
        </div>
      </div>

      <div
        className="hosted-player__screen"
        data-state={state._tag}
        onDoubleClick={toggleFullscreen}
      >
        <video
          key={videoKey}
          ref={videoRef}
          aria-label={`${channel.name} live video`}
          autoPlay
          muted={muted}
          playsInline
        />
        {!playing ? (
          <div className="hosted-player__overlay">
            <p>{presentation.title}</p>
            <span>{presentation.detail}</span>
          </div>
        ) : null}
      </div>

      {controlsPlacement.slot === null
        ? controls
        : createPortal(controls, controlsPlacement.slot)}
    </section>
  );
}
