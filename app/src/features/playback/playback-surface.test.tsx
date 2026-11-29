import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createRef, useMemo, useState, type ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { channelFixture } from "../../test/channel-fixture";
import {
  StageChromeProvider,
  type StageChrome,
} from "../stage/stage-chrome";
import { PlaybackSurface, type PlaybackSurfaceProps } from "./playback-surface";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Reflect.deleteProperty(document, "fullscreenElement");
});

it("forwards blocked-autoplay clicks synchronously to the session handler", () => {
  const props = surfaceProps();
  render(<PlaybackSurface {...props} state={{ _tag: "autoplay-blocked" }} />);
  fireEvent.click(screen.getByRole("button", { name: "Start audio & video" }));
  expect(props.onBeginBlockedPlayback).toHaveBeenCalledTimes(1);
});

it("hides fullscreen chrome only during playback and restores it for pointer, keyboard, and recovery", () => {
  vi.useFakeTimers();
  const props: PlaybackSurfaceProps = {
    ...surfaceProps(),
    muted: true,
    fullscreen: true,
  };
  const view = render(<PlaybackSurface {...props} />);
  const surface = screen.getByRole("region", { name: "Demo" });
  act(() => vi.advanceTimersByTime(3_000));
  expect(surface).toHaveAttribute("data-controls-visible", "false");
  fireEvent.pointerDown(surface);
  expect(surface).toHaveAttribute("data-controls-visible", "true");
  act(() => vi.advanceTimersByTime(3_000));
  expect(surface).toHaveAttribute("data-controls-visible", "false");
  fireEvent.keyDown(surface, { key: "Tab" });
  expect(surface).toHaveAttribute("data-controls-visible", "true");

  view.rerender(
    <PlaybackSurface
      {...props}
      state={{ _tag: "failed", failure: "stream-interrupted", retryable: true }}
    />,
  );
  act(() => vi.advanceTimersByTime(10_000));
  expect(surface).toHaveAttribute("data-controls-visible", "true");
  view.rerender(<PlaybackSurface {...props} />);
  act(() => vi.advanceTimersByTime(3_000));
  expect(surface).toHaveAttribute("data-controls-visible", "false");
  view.rerender(<PlaybackSurface {...props} fullscreen={false} />);
  expect(surface).toHaveAttribute("data-controls-visible", "true");
});

it("keeps the button text that acceptance scripts match on in both control variants", () => {
  const props = surfaceProps();
  const view = render(<PlaybackSurface {...props} />);
  const bar = screen.getByRole("group", { name: "Playback controls" });
  expect(screen.getByRole("region", { name: "Demo" })).toContainElement(bar);
  expect(bar).toHaveAttribute("data-variant", "bar");
  expect(buttonText(bar)).toEqual(["Mute", "Full screen", "Stop stream"]);
  view.unmount();

  render(
    <CompactChrome>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  const compact = screen.getByRole("group", { name: "Playback controls" });
  expect(compact).toHaveAttribute("data-variant", "compact");
  expect(buttonText(compact)).toEqual(["Mute", "Full screen", "Stop stream"]);
  expect(
    within(compact).getByRole("slider", { name: "Volume" }),
  ).toBeInTheDocument();
});

it("hands compact controls to the shell's slot and keeps them wired to the player", async () => {
  const user = userEvent.setup();
  const fullscreenTarget = document.createElement("div");
  const props = surfaceProps();
  render(
    <CompactChrome fullscreenTarget={fullscreenTarget}>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  const group = screen.getByRole("group", { name: "Playback controls" });
  expect(screen.getByTestId("controls-slot")).toContainElement(group);
  expect(screen.getByRole("region", { name: "Demo" })).not.toContainElement(
    group,
  );

  await user.click(screen.getByRole("button", { name: "Full screen" }));
  expect(props.onRequestFullscreen).toHaveBeenLastCalledWith(fullscreenTarget);
  // Keys pressed on a portalled control still reach the player section.
  fireEvent.keyDown(screen.getByRole("button", { name: "Mute" }), { key: "f" });
  expect(props.onRequestFullscreen).toHaveBeenCalledTimes(2);
});

it("shows the inline bar while the player section itself is fullscreen, whatever the shell asks for", () => {
  const props = surfaceProps();
  const view = render(
    <CompactChrome>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  const player = screen.getByRole("region", { name: "Demo" });
  const video = screen.getByLabelText("Demo live video");
  const controls = () =>
    screen.getByRole("group", { name: "Playback controls" });
  expect(controls()).toHaveAttribute("data-variant", "compact");
  expect(screen.getByTestId("controls-slot")).toContainElement(controls());

  enterFullscreen(player);
  view.rerender(
    <CompactChrome>
      <PlaybackSurface {...props} fullscreen />
    </CompactChrome>,
  );
  expect(controls()).toHaveAttribute("data-variant", "bar");
  expect(player).toContainElement(controls());
  expect(screen.getByTestId("controls-slot")).toBeEmptyDOMElement();
  expect(buttonText(controls())).toEqual(["Mute", "Exit fullscreen", "Stop stream"]);
  expect(screen.getByLabelText("Demo live video")).toBe(video);

  enterFullscreen(null);
  view.rerender(
    <CompactChrome>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  expect(controls()).toHaveAttribute("data-variant", "compact");
  expect(screen.getByTestId("controls-slot")).toContainElement(controls());
  expect(screen.getByLabelText("Demo live video")).toBe(video);
});

it("keeps the shell's controls while the shell's own fullscreen target is fullscreen", () => {
  const props = surfaceProps();
  render(
    <CompactChrome fullscreenTarget={document.documentElement}>
      <PlaybackSurface {...props} fullscreen />
    </CompactChrome>,
  );
  enterFullscreen(document.documentElement);

  const controls = screen.getByRole("group", { name: "Playback controls" });
  expect(controls).toHaveAttribute("data-variant", "compact");
  expect(screen.getByTestId("controls-slot")).toContainElement(controls);
});

it("keeps the bar in a fullscreen player section when the shell gains a target of its own, and leaves that section", async () => {
  const user = userEvent.setup();
  const props = surfaceProps();
  const view = render(
    <CompactChrome>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  const player = screen.getByRole("region", { name: "Demo" });
  const controls = () =>
    screen.getByRole("group", { name: "Playback controls" });
  await user.click(screen.getByRole("button", { name: "Full screen" }));
  expect(props.onRequestFullscreen).toHaveBeenLastCalledWith(player);
  enterFullscreen(player);

  view.rerender(
    <CompactChrome fullscreenTarget={document.documentElement}>
      <PlaybackSurface {...props} fullscreen />
    </CompactChrome>,
  );
  expect(controls()).toHaveAttribute("data-variant", "bar");
  expect(player).toContainElement(controls());
  expect(screen.getByTestId("controls-slot")).toBeEmptyDOMElement();

  await user.click(screen.getByRole("button", { name: "Exit fullscreen" }));
  expect(props.onRequestFullscreen).toHaveBeenCalledTimes(2);
  expect(props.onRequestFullscreen).toHaveBeenLastCalledWith(player);

  enterFullscreen(null);
  view.rerender(
    <CompactChrome fullscreenTarget={document.documentElement}>
      <PlaybackSurface {...props} />
    </CompactChrome>,
  );
  expect(controls()).toHaveAttribute("data-variant", "compact");
  expect(screen.getByTestId("controls-slot")).toContainElement(controls());
  await user.click(screen.getByRole("button", { name: "Full screen" }));
  expect(props.onRequestFullscreen).toHaveBeenLastCalledWith(
    document.documentElement,
  );
});

it("tells the shell the state of its picture until it unmounts", () => {
  const reportPicture = vi.fn<StageChrome["reportPicture"]>();
  const props = surfaceProps();
  const view = render(
    <CompactChrome reportPicture={reportPicture}>
      <PlaybackSurface {...props} state={{ _tag: "starting" }} />
    </CompactChrome>,
  );
  expect(reportPicture).toHaveBeenLastCalledWith({
    state: "starting",
    status: "Tuning",
  });

  // A failure is reported under the name the player's heading gives it.
  view.rerender(
    <CompactChrome reportPicture={reportPicture}>
      <PlaybackSurface
        {...props}
        state={{
          _tag: "failed",
          failure: "stream-interrupted",
          retryable: true,
        }}
      />
    </CompactChrome>,
  );
  expect(reportPicture).toHaveBeenLastCalledWith({
    state: "failed",
    status: "Signal lost",
  });
  expect(reportPicture).not.toHaveBeenCalledWith(null);

  view.unmount();
  expect(reportPicture).toHaveBeenLastCalledWith(null);
});

/** A stand-in for the shell: compact controls portalled into a slot it owns. */
function CompactChrome({
  children,
  fullscreenTarget = null,
  reportPicture = ignorePicture,
}: {
  readonly children: ReactNode;
  readonly fullscreenTarget?: HTMLElement | null;
  readonly reportPicture?: StageChrome["reportPicture"];
}) {
  const [controlsSlot, setControlsSlot] = useState<HTMLElement | null>(null);
  const chrome = useMemo<StageChrome>(
    () => ({
      controlsSlot,
      controls: "compact",
      fullscreenTarget,
      reportPicture,
    }),
    [controlsSlot, fullscreenTarget, reportPicture],
  );
  return (
    <StageChromeProvider value={chrome}>
      {children}
      <div data-testid="controls-slot" ref={setControlsSlot} />
    </StageChromeProvider>
  );
}

function ignorePicture(): void {}

/** jsdom has no fullscreen: makes an element the document's, or none, as a browser reports it. */
function enterFullscreen(element: Element | null): void {
  act(() => {
    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      value: element,
    });
    document.dispatchEvent(new Event("fullscreenchange"));
  });
}

function surfaceProps() {
  return {
    channel: channelFixture({ id: "demo", name: "Demo", group: "Demo" }),
    state: { _tag: "playing" },
    videoKey: "demo",
    videoRef: createRef<HTMLVideoElement>(),
    volume: 1,
    muted: false,
    fullscreen: false,
    onVolumeChange: vi.fn(),
    onToggleMuted: vi.fn(),
    onRequestFullscreen: vi.fn(),
    onStop: vi.fn(),
    onBeginBlockedPlayback: vi.fn(),
  } satisfies PlaybackSurfaceProps;
}

function buttonText(group: HTMLElement): readonly string[] {
  return within(group)
    .getAllByRole("button")
    .map((button) => button.textContent ?? "");
}
