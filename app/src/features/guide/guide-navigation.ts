import type { StageLayout } from "../stage/use-stage-layout";
import {
  isVisibleControl,
  revealInHorizontalScroller,
  revealInScrollContainer,
} from "../stage/stage-dom";

const IGNORE_NAVIGATION_SELECTOR =
  'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="combobox"], [role="dialog"], [role="listbox"], [role="menu"]';

const ROW_TOP_TOLERANCE_PX = 4;
const LEAD_SELECTOR = ".programme-guide__when";
const BOARD_FOCUS_MARGIN_PX = 12;

type ArrowKeyEvent = {
  readonly key: string;
  readonly defaultPrevented: boolean;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly altKey: boolean;
  readonly isComposing?: boolean;
  readonly nativeEvent?: { readonly isComposing?: boolean };
  readonly target: EventTarget | null;
  readonly preventDefault: () => void;
  readonly stopPropagation: () => void;
};

function isComposingEvent(event: ArrowKeyEvent): boolean {
  return event.isComposing === true || event.nativeEvent?.isComposing === true;
}

/** Context required to route 2D arrow movement inside the Guide. */
export interface GuideArrowNavigation {
  readonly section: HTMLElement;
  readonly workspace?: HTMLElement | null;
  readonly board: HTMLElement | null;
  readonly layout: StageLayout;
  readonly mode: "watch" | "guide";
  readonly hasMore: boolean;
  readonly onRequestMore: () => void;
}

/**
 * Provides deterministic 2D arrow navigation across the guide's horizontal
 * bands (docked preview <-> toolbar -> Channel Group lane -> optional times ->
 * Channel rows -> retained error recovery -> More button).
 */
export function handleGuideArrowKey(
  event: ArrowKeyEvent,
  {
    section,
    workspace = null,
    board,
    layout,
    mode,
    hasMore,
    onRequestMore,
  }: GuideArrowNavigation,
): void {
  if (
    event.defaultPrevented ||
    event.ctrlKey ||
    event.metaKey ||
    event.altKey ||
    isComposingEvent(event) ||
    mode !== "guide"
  ) {
    return;
  }
  const key = event.key;
  if (
    key !== "ArrowDown" &&
    key !== "ArrowUp" &&
    key !== "ArrowLeft" &&
    key !== "ArrowRight"
  ) {
    return;
  }
  if (!(event.target instanceof HTMLElement)) {
    return;
  }
  const target = event.target;
  const toolbar = section.querySelector<HTMLElement>(
    ".programme-guide__toolbar",
  );
  const lane = section.querySelector<HTMLElement>(".programme-guide__lane");
  const times = section.querySelector<HTMLElement>(".programme-guide__times");
  const dockControl = visibleDockControl(workspace);
  const sideBySideDock =
    dockControl !== null && isSideBySideDock(dockControl, workspace);

  if (dockControl !== null && target === dockControl) {
    handleDockArrow(
      event,
      dockControl,
      toolbar,
      lane,
      times,
      board,
      sideBySideDock,
    );
    return;
  }

  if (
    target instanceof HTMLInputElement &&
    toolbar !== null &&
    toolbar.contains(target) &&
    target.getAttribute("aria-expanded") !== "true"
  ) {
    if (key === "ArrowDown" && target.value === "") {
      const next =
        preferredLaneTarget(lane, target) ??
        preferredTimesTarget(times) ??
        firstVisibleBoardTarget(board);
      if (next !== null) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
  }

  if (target.closest(IGNORE_NAVIGATION_SELECTOR) !== null) {
    return;
  }

  if (toolbar !== null && toolbar.contains(target)) {
    handleToolbarArrow(
      event,
      target,
      toolbar,
      lane,
      times,
      board,
      dockControl,
      sideBySideDock,
    );
    return;
  }
  if (lane !== null && lane.contains(target)) {
    handleLaneArrow(
      event,
      target,
      toolbar,
      lane,
      times,
      board,
      sideBySideDock ? dockControl : null,
    );
    return;
  }
  if (times !== null && times.contains(target)) {
    handleTimesArrow(
      event,
      target,
      lane,
      times,
      board,
      sideBySideDock ? dockControl : null,
    );
    return;
  }
  if (board !== null && board.contains(target)) {
    handleBoardArrow(
      event,
      target,
      layout,
      lane,
      times,
      board,
      sideBySideDock ? dockControl : null,
      hasMore,
      onRequestMore,
    );
  }
}

/**
 * Routes arrow keys from Stage's `.stage__undock` preview button into the
 * sibling ProgrammeGuide while staying inside React's synthetic event tree.
 */
export function handleGuideDockArrowKey(
  event: ArrowKeyEvent,
  stage: HTMLElement,
): void {
  if (
    event.defaultPrevented ||
    event.ctrlKey ||
    event.metaKey ||
    event.altKey ||
    isComposingEvent(event) ||
    !(event.target instanceof HTMLElement)
  ) {
    return;
  }
  if (
    event.key !== "ArrowDown" &&
    event.key !== "ArrowUp" &&
    event.key !== "ArrowLeft" &&
    event.key !== "ArrowRight"
  ) {
    return;
  }
  const shell = stage.closest<HTMLElement>(".shell");
  if (shell !== null && shell.getAttribute("data-mode") !== "guide") {
    return;
  }
  const workspace = stage.closest<HTMLElement>(".shell__workspace");
  const section = workspace?.querySelector<HTMLElement>(".programme-guide") ?? null;
  if (section === null) return;
  const toolbar = section.querySelector<HTMLElement>(".programme-guide__toolbar");
  const lane = section.querySelector<HTMLElement>(".programme-guide__lane");
  const times = section.querySelector<HTMLElement>(".programme-guide__times");
  const board = section.querySelector<HTMLElement>(".programme-guide__board");
  const sideBySide = isSideBySideDock(event.target, workspace);
  handleDockArrow(
    event,
    event.target,
    toolbar,
    lane,
    times,
    board,
    sideBySide,
  );
}

function firstVisibleIn(
  root: ParentNode,
  selector: string,
  options: {
    readonly allowNegativeTabIndex?: boolean;
    readonly requireLayoutBox?: boolean;
  } = {},
): HTMLElement | null {
  for (const el of root.querySelectorAll<HTMLElement>(selector)) {
    if (isVisibleControl(el, options)) {
      return el;
    }
  }
  return null;
}

function handleDockArrow(
  event: ArrowKeyEvent,
  dockControl: HTMLElement,
  toolbar: HTMLElement | null,
  lane: HTMLElement | null,
  times: HTMLElement | null,
  board: HTMLElement | null,
  sideBySide: boolean,
): void {
  if (!sideBySide) {
    if (event.key === "ArrowDown") {
      const next =
        nearestToolbarTarget(toolbar, dockControl) ??
        preferredLaneTarget(lane, dockControl) ??
        preferredTimesTarget(times) ??
        firstVisibleBoardTarget(board);
      if (next !== null) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
    clampArrow(event);
    return;
  }
  if (event.key === "ArrowRight") {
    const whenButton = lane?.querySelector<HTMLElement>(LEAD_SELECTOR) ?? null;
    const next =
      (whenButton !== null && isVisibleFocusable(whenButton) ? whenButton : null) ??
      checkedGroupInLane(lane) ??
      nearestToolbarTarget(toolbar, dockControl);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowDown") {
    const next =
      preferredTimesTarget(times) ??
      firstVisibleBoardTarget(board);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  clampArrow(event);
}

function handleToolbarArrow(
  event: ArrowKeyEvent,
  target: HTMLElement,
  toolbar: HTMLElement,
  lane: HTMLElement | null,
  times: HTMLElement | null,
  board: HTMLElement | null,
  dockControl: HTMLElement | null,
  sideBySideDock: boolean,
): void {
  if (event.key === "ArrowUp") {
    if (dockControl !== null && !sideBySideDock) {
      consumeAndFocus(event, dockControl, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowDown") {
    const next =
      preferredLaneTarget(lane, target) ??
      preferredTimesTarget(times) ??
      firstVisibleBoardTarget(board);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    const controls = visibleFocusables(
      toolbar,
      'button, input, a[href], [tabindex]:not([tabindex="-1"])',
    );
    const index = controls.indexOf(target);
    if (index === -1) {
      return;
    }
    if (event.key === "ArrowLeft" && index === 0) {
      if (dockControl !== null && sideBySideDock) {
        consumeAndFocus(event, dockControl, board);
      } else {
        clampArrow(event);
      }
      return;
    }
    const nextIndex = event.key === "ArrowRight" ? index + 1 : index - 1;
    const next = controls[nextIndex] ?? null;
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
  }
}

function handleLaneArrow(
  event: ArrowKeyEvent,
  target: HTMLElement,
  toolbar: HTMLElement | null,
  lane: HTMLElement,
  times: HTMLElement | null,
  board: HTMLElement | null,
  dockControl: HTMLElement | null,
): void {
  if (event.key === "ArrowDown") {
    const next =
      preferredTimesTarget(times) ?? firstVisibleBoardTarget(board);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowUp") {
    const next = nearestToolbarTarget(toolbar, target);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }

  const whenButton = lane.querySelector<HTMLElement>(LEAD_SELECTOR);
  const rosterButton = lane.querySelector<HTMLElement>(".group-roster-trigger");
  const groups = Array.from(lane.querySelectorAll<HTMLElement>(".programme-guide__group"));

  if (target === whenButton) {
    if (event.key === "ArrowLeft") {
      if (dockControl !== null) {
        consumeAndFocus(event, dockControl, board);
      } else {
        clampArrow(event);
      }
      return;
    }
    if (event.key === "ArrowRight") {
      const next = checkedGroupInLane(lane) ?? rosterButton;
      if (next !== null && isVisibleFocusable(next)) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
  }
  if (target === rosterButton) {
    if (event.key === "ArrowRight") {
      clampArrow(event);
      return;
    }
    if (event.key === "ArrowLeft") {
      const next = checkedGroupInLane(lane) ?? whenButton;
      if (next !== null && isVisibleFocusable(next)) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
  }

  const groupIndex = groups.indexOf(target);
  if (groupIndex === -1) {
    return;
  }
  if (event.key === "ArrowLeft") {
    const previous = findVisibleInRange(groups, groupIndex - 1, 0, -1);
    if (previous === null) {
      const edge =
        whenButton !== null && isVisibleFocusable(whenButton)
          ? whenButton
          : dockControl;
      if (edge !== null) {
        consumeAndFocus(event, edge, board);
      } else {
        clampArrow(event);
      }
    }
    return;
  }
  if (event.key === "ArrowRight") {
    const next = findVisibleInRange(groups, groupIndex + 1, groups.length - 1, 1);
    if (next === null) {
      if (rosterButton !== null && isVisibleFocusable(rosterButton)) {
        consumeAndFocus(event, rosterButton, board);
      } else {
        clampArrow(event);
      }
    }
  }
}

function handleTimesArrow(
  event: ArrowKeyEvent,
  target: HTMLElement,
  lane: HTMLElement | null,
  times: HTMLElement,
  board: HTMLElement | null,
  dockControl: HTMLElement | null,
): void {
  if (event.key === "ArrowDown") {
    const next = firstVisibleBoardTarget(board);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowUp") {
    const next =
      (dockControl !== null && overlapsDockBand(dockControl, target)
        ? dockControl
        : null) ??
      lane?.querySelector<HTMLElement>(LEAD_SELECTOR) ??
      preferredLaneTarget(lane, target);
    if (next !== null && isVisibleFocusable(next)) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    const buttons = visibleFocusables(times, "button");
    const index = buttons.indexOf(target);
    if (index === -1) {
      return;
    }
    const next =
      buttons[event.key === "ArrowRight" ? index + 1 : index - 1] ?? null;
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
  }
}

function handleBoardArrow(
  event: ArrowKeyEvent,
  target: HTMLElement,
  layout: StageLayout,
  lane: HTMLElement | null,
  times: HTMLElement | null,
  board: HTMLElement,
  dockControl: HTMLElement | null,
  hasMore: boolean,
  onRequestMore: () => void,
): void {
  let enumerated: readonly HTMLElement[] | null = null;
  const channels = (): readonly HTMLElement[] =>
    (enumerated ??= Array.from(
      board.querySelectorAll<HTMLElement>(
        ".programme-guide__row .programme-guide__channel",
      ),
    ));

  if (target.classList.contains("programme-guide__channel")) {
    handleChannelGridArrow(
      event,
      target,
      channels(),
      layout,
      lane,
      times,
      board,
      dockControl,
      hasMore,
      onRequestMore,
    );
    return;
  }

  // In Theater layout, moving sideways inside a row's Programme cells stays
  // along that row, while vertical movement jumps between rows cleanly.
  if (target.classList.contains("programme-guide__programme")) {
    const row = target.closest<HTMLElement>(".programme-guide__row");
    const rowChannel =
      row?.querySelector<HTMLElement>(".programme-guide__channel") ?? null;
    if (row !== null && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
      const programmes = visibleFocusables(row, ".programme-guide__programme");
      const progIndex = programmes.indexOf(target);
      if (event.key === "ArrowLeft") {
        const next = progIndex > 0 ? programmes[progIndex - 1] : rowChannel;
        if (next !== null) {
          consumeAndFocus(event, next, board);
        }
        return;
      }
      const next = programmes[progIndex + 1] ?? null;
      if (next !== null) {
        consumeAndFocus(event, next, board);
      }
      return;
    }
    if (rowChannel !== null) {
      handleChannelGridArrow(
        event,
        rowChannel,
        channels(),
        layout,
        lane,
        times,
        board,
        dockControl,
        hasMore,
        onRequestMore,
      );
    }
    return;
  }

  const retainedButton = visibleBoardFooterButton(
    board,
    ".programme-guide__retained button",
  );
  const moreButton = visibleBoardFooterButton(board, ".programme-guide__more");

  if (target === retainedButton) {
    if (event.key === "ArrowUp") {
      const next =
        findVisibleInRange(channels(), channels().length - 1, 0, -1) ??
        preferredTimesTarget(times) ??
        preferredLaneTarget(lane, target);
      if (next !== null) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
    if (event.key === "ArrowDown" && moreButton !== null) {
      consumeAndFocus(event, moreButton, board);
      return;
    }
    clampArrow(event);
    return;
  }

  if (target === moreButton) {
    if (event.key === "ArrowUp") {
      const next =
        retainedButton ??
        findVisibleInRange(channels(), channels().length - 1, 0, -1) ??
        preferredTimesTarget(times) ??
        preferredLaneTarget(lane, target);
      if (next !== null) {
        consumeAndFocus(event, next, board);
      } else {
        clampArrow(event);
      }
      return;
    }
    clampArrow(event);
    return;
  }

  // Empty/error notice retry button inside the board: ArrowUp returns to the lane.
  if (event.key === "ArrowUp") {
    const next =
      preferredTimesTarget(times) ?? preferredLaneTarget(lane, target);
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
    return;
  }
  clampArrow(event);
}

function visibleBoardFooterButton(
  board: HTMLElement,
  selector: string,
): HTMLElement | null {
  const candidate = board.querySelector<HTMLElement>(selector);
  return candidate !== null && isVisibleFocusable(candidate) ? candidate : null;
}

function findVisibleInRange(
  controls: readonly HTMLElement[],
  start: number,
  end: number,
  step: number,
): HTMLElement | null {
  for (let i = start; i >= 0 && i < controls.length && (step > 0 ? i <= end : i >= end); i += step) {
    if (isVisibleFocusable(controls[i])) return controls[i];
  }
  return null;
}

function handleChannelGridArrow(
  event: ArrowKeyEvent,
  current: HTMLElement,
  channels: readonly HTMLElement[],
  layout: StageLayout,
  lane: HTMLElement | null,
  times: HTMLElement | null,
  board: HTMLElement,
  dockControl: HTMLElement | null,
  hasMore: boolean,
  onRequestMore: () => void,
): void {
  const index = channels.indexOf(current);
  if (index === -1) {
    return;
  }

  if (event.key === "ArrowRight") {
    if (layout === "theater") {
      const firstProgramme = current
        .closest<HTMLElement>(".programme-guide__row")
        ?.querySelector<HTMLElement>(".programme-guide__programme");
      if (firstProgramme !== null && firstProgramme !== undefined) {
        consumeAndFocus(event, firstProgramme, board);
        return;
      }
    }
    clampArrow(event);
    return;
  }

  if (event.key === "ArrowLeft") {
    clampArrow(event);
    return;
  }

  if (event.key === "ArrowDown") {
    const next = findVisibleInRange(
      channels,
      index + 1,
      channels.length - 1,
      1,
    );
    if (next !== null) {
      consumeAndFocus(event, next, board);
      return;
    }
    const retainedButton = visibleBoardFooterButton(
      board,
      ".programme-guide__retained button",
    );
    if (retainedButton !== null) {
      consumeAndFocus(event, retainedButton, board);
      return;
    }
    if (hasMore) {
      onRequestMore();
      const moreButton = visibleBoardFooterButton(
        board,
        ".programme-guide__more",
      );
      if (moreButton !== null) {
        consumeAndFocus(event, moreButton, board);
        return;
      }
    }
    clampArrow(event);
    return;
  }

  if (event.key === "ArrowUp") {
    const prev = findVisibleInRange(channels, index - 1, 0, -1);
    if (prev !== null) {
      consumeAndFocus(event, prev, board);
      return;
    }
    const laneTarget = preferredLaneTarget(lane, current);
    const next =
      preferredTimesTarget(times) ??
      (dockControl !== null && overlapsDockBand(dockControl, current)
        ? dockControl
        : null) ??
      laneTarget;
    if (next !== null) {
      consumeAndFocus(event, next, board);
    } else {
      clampArrow(event);
    }
  }
}

function visibleDockControl(workspace: HTMLElement | null): HTMLElement | null {
  const dock = workspace?.querySelector<HTMLElement>(".stage__undock") ?? null;
  if (dock === null || !isVisibleFocusable(dock)) {
    return null;
  }
  const rect = dock.getBoundingClientRect();
  return rect.width > 0 && rect.height > 0 ? dock : null;
}

function isSideBySideDock(
  dockControl: HTMLElement,
  workspace: HTMLElement | null,
): boolean {
  const shell = dockControl.closest<HTMLElement>(".shell");
  if (shell?.getAttribute("data-dock") === "false") {
    return false;
  }
  const stage = dockControl.closest<HTMLElement>(".stage");
  if (stage !== null && workspace !== null) {
    const stageWidth = stage.getBoundingClientRect().width;
    const workspaceWidth = workspace.getBoundingClientRect().width;
    if (stageWidth > 0 && workspaceWidth > 0 && stageWidth >= workspaceWidth - 4) {
      return false;
    }
  }
  return true;
}

function overlapsDockBand(dockControl: HTMLElement, origin: HTMLElement): boolean {
  const band = dockControl.closest<HTMLElement>(".stage");
  const bandRect = band?.getBoundingClientRect();
  const candidateRect =
    bandRect !== undefined && bandRect.width > 0
      ? bandRect
      : dockControl.getBoundingClientRect();
  const originRect = origin.getBoundingClientRect();
  if (candidateRect.width === 0 || originRect.width === 0) {
    return false;
  }
  const originCenter = originRect.left + originRect.width / 2;
  return originCenter >= candidateRect.left && originCenter <= candidateRect.right;
}

function checkedGroupInLane(lane: HTMLElement | null): HTMLElement | null {
  if (lane === null) {
    return null;
  }
  const checked = lane.querySelector<HTMLElement>(
    ".programme-guide__group[data-checked]",
  );
  if (checked !== null && isVisibleFocusable(checked)) {
    return checked;
  }
  return firstVisibleIn(lane, ".programme-guide__group", { allowNegativeTabIndex: true });
}

function preferredLaneTarget(
  lane: HTMLElement | null,
  origin: HTMLElement,
): HTMLElement | null {
  if (lane === null) {
    return null;
  }
  const checkedGroup = checkedGroupInLane(lane);
  const whenButton = lane.querySelector<HTMLElement>(LEAD_SELECTOR);
  const rosterButton = lane.querySelector<HTMLElement>(".group-roster-trigger");
  const candidates = [checkedGroup, whenButton, rosterButton].filter(
    (item): item is HTMLElement => item !== null && isVisibleFocusable(item),
  );
  return nearestByHorizontalCenter(candidates, origin);
}

function preferredTimesTarget(times: HTMLElement | null): HTMLElement | null {
  if (times === null) {
    return null;
  }
  const buttons = visibleFocusables(times, "button");
  return (
    buttons.find((button) => button.getAttribute("aria-pressed") === "true") ??
    buttons[0] ??
    null
  );
}

function nearestToolbarTarget(
  toolbar: HTMLElement | null,
  origin: HTMLElement,
): HTMLElement | null {
  if (toolbar === null) {
    return null;
  }
  const buttons = visibleFocusables(
    toolbar,
    'button, a[href], [tabindex]:not([tabindex="-1"]):not(input):not(textarea)',
  );
  if (buttons.length > 0) {
    return nearestByHorizontalCenter(buttons, origin);
  }
  const inputs = visibleFocusables(toolbar, "input, textarea");
  return nearestByHorizontalCenter(inputs, origin);
}

function firstVisibleBoardTarget(
  board: HTMLElement | null,
): HTMLElement | null {
  if (board === null) {
    return null;
  }
  const channels = Array.from(
    board.querySelectorAll<HTMLElement>(
      ".programme-guide__row .programme-guide__channel",
    ),
  );
  if (channels.length === 0) {
    return visibleFocusables(board, "button")[0] ?? null;
  }
  const boardRect = board.getBoundingClientRect();
  if (boardRect.height === 0) {
    return findVisibleInRange(channels, 0, channels.length - 1, 1);
  }
  let topRowIndex = 0;
  for (let i = 0; i < channels.length; i += 1) {
    const rect = channels[i].getBoundingClientRect();
    if (rect.bottom > boardRect.top + ROW_TOP_TOLERANCE_PX) {
      topRowIndex = i;
      break;
    }
  }
  return (
    findVisibleInRange(channels, topRowIndex, channels.length - 1, 1) ??
    visibleFocusables(board, "button")[0] ??
    null
  );
}

function nearestByHorizontalCenter(
  candidates: readonly HTMLElement[],
  origin: HTMLElement,
): HTMLElement | null {
  if (candidates.length === 0) {
    return null;
  }
  if (candidates.length === 1) {
    return candidates[0];
  }
  const originRect = origin.getBoundingClientRect();
  if (originRect.width === 0 && originRect.height === 0) {
    return candidates[0];
  }
  const originCenter = originRect.left + originRect.width / 2;
  let best = candidates[0];
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const candidate of candidates) {
    const rect = candidate.getBoundingClientRect();
    const center = rect.left + rect.width / 2;
    const distance = Math.abs(center - originCenter);
    if (distance < bestDistance) {
      bestDistance = distance;
      best = candidate;
    }
  }
  return best;
}

function visibleFocusables(
  root: HTMLElement,
  selector: string,
): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(selector)).filter(
    isVisibleFocusable,
  );
}

function isVisibleFocusable(element: HTMLElement): boolean {
  return isVisibleControl(element, {
    allowNegativeTabIndex: element.classList.contains("programme-guide__group"),
  });
}

function clampArrow(event: ArrowKeyEvent): void {
  event.preventDefault();
  event.stopPropagation();
}

function consumeAndFocus(
  event: ArrowKeyEvent,
  next: HTMLElement,
  board: HTMLElement | null,
): void {
  event.preventDefault();
  event.stopPropagation();
  if (board !== null && board.contains(next)) {
    scrollBoardToReveal(board, next);
    next.focus({ preventScroll: true });
    return;
  }
  next.focus({ preventScroll: true });
  // Group radios already reveal themselves inside ChannelGroupLane's onFocus;
  // only time-row chips need horizontal reveal here.
  if (!next.classList.contains("programme-guide__group")) {
    const times = next.closest<HTMLElement>(".programme-guide__times");
    if (times !== null) {
      revealInHorizontalScroller(times, next);
    }
  }
}

/** Scrolls the guide board directly to keep `target` clear of sticky footers. */
function scrollBoardToReveal(board: HTMLElement, target: HTMLElement): void {
  const row = target.closest<HTMLElement>(".programme-guide__row") ?? target;
  const retained = board.querySelector<HTMLElement>(".programme-guide__retained");
  const retainedHeight =
    retained !== null && !retained.contains(target) ? retained.offsetHeight : 0;
  revealInScrollContainer(board, row, {
    marginPx: BOARD_FOCUS_MARGIN_PX,
    bottomMarginPx: BOARD_FOCUS_MARGIN_PX + retainedHeight,
  });
}
