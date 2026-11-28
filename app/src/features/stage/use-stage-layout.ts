import { useSyncExternalStore } from "react";

/** A window this large has room to lay the chrome over the picture. */
const THEATER_VIEWPORT = "(min-width: 1051px) and (min-height: 601px)";
const SHORT_LANDSCAPE =
  "(max-width: 1050px) and (max-height: 600px) and (orientation: landscape)";

/**
 * How the shell arranges picture, info and guide. Theater lays the chrome over
 * a picture that fills the window; pocket keeps everything clear of the picture.
 */
export type StageLayout = "theater" | "pocket";

/** Splits a sideways phone into two panes. */
export function useSplitPocket(): boolean {
  return useSyncExternalStore(subscribeToShortLandscape, hasShortLandscape);
}

/**
 * Chooses the layout for the current window. Theater needs a roomy viewport,
 * including in root fullscreen. Player-only fullscreen stays pocket so its
 * controls cannot be portalled outside it. A platform without media queries
 * is pocket.
 */
export function useStageLayout(): StageLayout {
  const roomy = useSyncExternalStore(subscribeToViewport, hasTheaterViewport);
  return useSyncExternalStore(subscribeToFullscreen, () => {
    if (!roomy) return "pocket";
    const fullscreen = document.fullscreenElement ?? null;
    return fullscreen === null || fullscreen === document.documentElement
      ? "theater"
      : "pocket";
  });
}

/**
 * Theater enters root fullscreen; pocket enters player-only fullscreen (null).
 * Keep an already-fullscreen root as the target after shrinking, so the button
 * exits it. Once exited, the next request follows the current layout again.
 */
export function useStageFullscreenTarget(
  layout: StageLayout,
): HTMLElement | null {
  return useSyncExternalStore(subscribeToFullscreen, () =>
    layout === "theater" || document.fullscreenElement === document.documentElement
      ? document.documentElement
      : null,
  );
}

function subscribeToFullscreen(onChange: () => void): () => void {
  document.addEventListener("fullscreenchange", onChange);
  return () => document.removeEventListener("fullscreenchange", onChange);
}

function subscribeToViewport(onChange: () => void): () => void {
  return subscribeToMedia(THEATER_VIEWPORT, onChange);
}

function subscribeToShortLandscape(onChange: () => void): () => void {
  return subscribeToMedia(SHORT_LANDSCAPE, onChange);
}

function hasShortLandscape(): boolean {
  return window.matchMedia?.(SHORT_LANDSCAPE).matches ?? false;
}

function subscribeToMedia(query: string, onChange: () => void): () => void {
  if (typeof window.matchMedia !== "function") {
    return () => undefined;
  }
  const viewport = window.matchMedia(query);
  viewport.addEventListener("change", onChange);
  return () => viewport.removeEventListener("change", onChange);
}

function hasTheaterViewport(): boolean {
  if (typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia(THEATER_VIEWPORT).matches;
}
