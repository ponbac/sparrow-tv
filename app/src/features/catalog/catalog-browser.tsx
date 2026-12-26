import { List, Search } from "lucide-react";
import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type { HostedPlaybackEngine } from "../playback/mpegts-engine";
import { PlaybackLoadBoundary } from "../playback/playback-load-boundary";
import {
  clientSchemas,
  type CatalogStatus,
  type ChannelId,
  type ChannelSummary,
  type SparrowClient,
} from "../../client/contracts";
import { BoardSearch } from "../guide/board-search";
import {
  everyGroupHidden,
  resolvedActiveGroup,
  shouldAdvancePastExcludedPage,
  visibleGuideRows,
} from "../guide/board-group-roster";
import { FeedsDialog } from "../guide/feeds-dialog";
import { familyProgrammes } from "../guide/guide-families";
import {
  clockLabel,
  clockWindow,
  GUIDE_SPAN_MS,
  laterTimes,
  LATER_SPAN_MS,
} from "../guide/guide-window";
import { ProgrammeGuide } from "../guide/programme-guide";
import { useBoardGroupExclusions } from "../guide/use-board-group-exclusions";
import { useGuideClock } from "../guide/use-guide-clock";
import { useVariantPreferences } from "../guide/use-variant-preferences";
import { ChannelBar } from "../stage/channel-bar";
import { NowPlaying, type NowPlayingSubject } from "../stage/now-playing";
import { Stage } from "../stage/stage";
import {
  samePicture,
  StageChromeProvider,
  type StageChrome,
  type StagePicture,
} from "../stage/stage-chrome";
import { focusPictureReturn, guideSearchInput } from "../stage/stage-dom";
import { useIdleChrome } from "../stage/use-idle-chrome";
import { guideRowProgramme, useNowPlaying } from "../stage/use-now-playing";
import { useStageKeys } from "../stage/use-stage-keys";
import { useRootShellState } from "../stage/use-root-shell-state";
import {
  useSplitPocket,
  useStageFullscreenTarget,
  useStageLayout,
} from "../stage/use-stage-layout";
import { useTurnFullscreen } from "../stage/use-turn-fullscreen";
import { useZapStops } from "../stage/use-zap-stops";
import {
  neighbouringZapStop,
  zapRailStops,
  zapStopOf,
  type ZapStop,
} from "../stage/zap";
import { ZapRail } from "../stage/zap-rail";
import { useCatalogSynchronization } from "../status/catalog-synchronization";
import { sourceFreshness } from "../status/source-freshness";
import { useGuideCatalog } from "./use-guide-catalog";
import "../stage/shell.css";
import "../stage/pocket.css";
import "../stage/theater.css";

const loadHostedPlayer = () => import("../playback/hosted-player");
// Rows read around the playing Channel in the pocket layout: enough to hold
// its guide row and the one on either side, each with every Quality Variant.
// A zap that runs past them reads further. Theater's 61 rows would triple a
// read made on every tune on a phone and still end at a hidden Channel Group
// of thirty Channels; reading more only at the edge costs nothing until the
// viewer gets there.
const POCKET_NEIGHBOURHOOD_SIZE = 21;
// Theater offers a whole row of the Channels on either side.
const THEATER_NEIGHBOURHOOD_SIZE = 61;
// How long the last arrow press waits for another before its Channel is tuned.
const ZAP_COMMIT_MS = 350;

const HostedPlayer = lazy(async () => {
  const module = await loadHostedPlayer();
  return { default: module.HostedPlayer };
});

export interface CatalogBrowserProps {
  readonly client: SparrowClient;
  readonly playbackEngine?: HostedPlaybackEngine;
}

/** Owns the hosted shell's catalog reads, the playing Channel, and source controls. */
export function CatalogBrowser({ client, playbackEngine }: CatalogBrowserProps) {
  const now = useGuideClock();
  const synchronization = useCatalogSynchronization(client);
  const [activeGroup, setActiveGroup] = useState<string | null>(null);
  const groupExclusions = useBoardGroupExclusions();
  const boardGroup = resolvedActiveGroup(activeGroup, groupExclusions.excluded);
  const { preferences: variantPreferences, prefer: preferVariant } =
    useVariantPreferences();
  const [playingChannel, setPlayingChannel] = useState<ChannelSummary | null>(
    null,
  );
  const [lastPlayedChannel, setLastPlayedChannel] = useState<ChannelId | null>(
    null,
  );
  if (playingChannel !== null && lastPlayedChannel !== playingChannel.id) {
    setLastPlayedChannel(playingChannel.id);
  }
  // The Channel an arrow press has moved to. The info block shows it at once;
  // it is tuned when no further press follows.
  const [pendingZap, setPendingZap] = useState<{
    readonly channel: ChannelSummary;
    readonly commitAt: number;
  } | null>(null);
  const zapTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const cancelZap = useCallback(() => {
    if (zapTimer.current !== null) {
      clearTimeout(zapTimer.current);
      zapTimer.current = null;
    }
    setPendingZap(null);
  }, []);
  // The one writer of the playing Channel, apart from a zap that commits.
  // Whatever it sets, a zap still waiting must not tune over it afterwards.
  const setPlaying = useCallback(
    (next: ChannelSummary | null) => {
      cancelZap();
      setPlayingChannel(next);
    },
    [cancelZap],
  );
  const layout = useStageLayout();
  const splitPocket = useSplitPocket();
  const fullscreenTarget = useStageFullscreenTarget(layout);
  // Pocket's row of times. Until the viewer first opens it the guide reads
  // what the timeline shows; from then on one longer read covers every time
  // on offer, so choosing one asks for nothing. Reading the longer span from
  // the start would slow every cold start for viewers who never open the times.
  const [timeRow, setTimeRow] = useState<"unused" | "open" | "closed">(
    "unused",
  );
  const toggleTimeRow = useCallback(() => {
    setTimeRow((current) => (current === "open" ? "closed" : "open"));
  }, []);
  const [chosenTime, setChosenTime] = useState<Date | null>(null);
  const guideSpan =
    layout === "pocket" && timeRow !== "unused"
      ? LATER_SPAN_MS
      : GUIDE_SPAN_MS;
  const guideClock = useMemo(() => {
    const window = clockWindow(now, guideSpan);
    return {
      window,
      startsAt: clientSchemas.isoInstant.parse(window.startsAt.toISOString()),
      endsAt: clientSchemas.isoInstant.parse(window.endsAt.toISOString()),
    };
  }, [guideSpan, now]);
  // The viewer's choice between the full picture and the guide. The shell
  // shows the guide regardless while there is no picture in the page.
  const [mode, setMode] = useState<"watch" | "guide">("watch");
  const [picture, setPicture] = useState<StagePicture | null>(null);
  const reportPicture = useCallback((next: StagePicture | null) => {
    setPicture((current) => (samePicture(current, next) ? current : next));
  }, []);
  const [controlsSlot, setControlsSlot] = useState<HTMLElement | null>(null);
  const chrome = useMemo<StageChrome>(
    () => ({
      // Both layouts keep the controls in the info block, clear of the picture.
      // A fullscreen player section draws its own bar (controlPresentation).
      controlsSlot,
      controls: "compact",
      // Only roomy Theater enters root fullscreen, which outlives Stop and a
      // change of Channel; pocket takes the player section alone.
      fullscreenTarget,
      reportPicture,
    }),
    [controlsSlot, fullscreenTarget, reportPicture],
  );
  const guideForced = playingChannel === null;
  const effectiveMode = guideForced ? "guide" : mode;
  const dock = effectiveMode === "guide";
  const watching = layout === "theater" && effectiveMode === "watch";
  const chromeVisibility = useIdleChrome(
    watching && picture?.state === "playing",
  );
  // A phone turned on its side while its picture plays wants the picture.
  useTurnFullscreen(
    layout === "pocket" &&
      effectiveMode === "watch" &&
      picture?.state === "playing",
  );

  const status = synchronization.status;
  const catalogGeneration = status?.generation ?? null;
  const authoritativeGeneration =
    synchronization.generationHint === undefined
      ? catalogGeneration
      : synchronization.generationHint;
  const firstDownload =
    authoritativeGeneration === null &&
    status !== null &&
    isAwaitingChannels(status);
  const guideCatalog = useGuideCatalog({
    client,
    group: boardGroup,
    startsAt: guideClock.startsAt,
    endsAt: guideClock.endsAt,
    expectedGeneration: authoritativeGeneration,
  });
  const guideError = guideCatalog.error ?? synchronization.statusError;
  const retryGuide =
    guideCatalog.error?._tag === "stale-cursor"
      ? synchronization.retryStatus
      : guideCatalog.error === null
        ? synchronization.retryStatus
        : guideCatalog.retry;
  const { groups, groupsComplete } = guideCatalog;
  const boardEmpty =
    groupsComplete && everyGroupHidden(groups, groupExclusions.excluded);
  // An empty board has no rows to find on the pages that are left.
  const hasMore = guideCatalog.hasMore && !boardEmpty;
  const { excludeGroups } = groupExclusions;
  const excludeAllGroups = useMemo(
    () =>
      groupsComplete
        ? () => {
            // Showing the selected group again must not narrow the board to it.
            setActiveGroup(null);
            excludeGroups(groups.map((group) => group.name));
          }
        : null,
    [excludeGroups, groups, groupsComplete],
  );
  // The guide folds these into rows; a stable array keeps its rows memoised.
  const rows = useMemo(
    () =>
      visibleGuideRows(guideCatalog.rows, groupExclusions.excluded, boardGroup),
    [boardGroup, groupExclusions.excluded, guideCatalog.rows],
  );
  const nowPlaying = useNowPlaying({
    client,
    channel: playingChannel?.id ?? null,
    generation: authoritativeGeneration,
    startsAt: guideClock.startsAt,
    endsAt: guideClock.endsAt,
    channelLimit:
      layout === "theater"
        ? THEATER_NEIGHBOURHOOD_SIZE
        : POCKET_NEIGHBOURHOOD_SIZE,
    onGenerationMismatch: synchronization.retryStatus,
  });

  const tune = useCallback(
    (channel: ChannelSummary) => {
      setPlaying(channel);
      setMode("watch");
    },
    [setPlaying],
  );
  const tuneVariant = useCallback(
    (channel: ChannelSummary) => {
      preferVariant(channel);
      tune(channel);
    },
    [preferVariant, tune],
  );
  const stop = useCallback(() => {
    setPlaying(null);
  }, [setPlaying]);

  // The info block and the rail follow a zap at once, ahead of the player.
  const shownChannel = pendingZap?.channel ?? playingChannel;
  const stops = useZapStops({
    neighbourhood: nowPlaying.neighbourhood,
    playing: playingChannel?.id ?? null,
    shown: shownChannel?.id ?? null,
    excludedGroups: groupExclusions.excluded,
    preferences: variantPreferences,
    onExtend: nowPlaying.extend,
  });
  const zap = (direction: -1 | 1) => {
    if (playingChannel === null) {
      return;
    }
    // Rendering the new guide caption counts toward the delay after the keypress.
    const commitAt = Date.now() + ZAP_COMMIT_MS;
    setPendingZap((pending) => {
      const from = pending?.channel ?? playingChannel;
      const next = neighbouringZapStop(stops, from.id, direction);
      return next === null ? pending : { channel: next.target.channel, commitAt };
    });
  };
  useLayoutEffect(() => {
    if (pendingZap === null) return;
    const timer = setTimeout(() => {
      zapTimer.current = null;
      setPendingZap(null);
      // A queued zap never starts a Playback Session after Stop.
      setPlayingChannel((current) =>
        current === null ? current : pendingZap.channel,
      );
    }, Math.min(ZAP_COMMIT_MS, Math.max(0, pendingZap.commitAt - Date.now())));
    zapTimer.current = timer;
    return () => {
      clearTimeout(timer);
      if (zapTimer.current === timer) zapTimer.current = null;
    };
  }, [pendingZap]);
  const toggleGuide = useCallback(() => {
    setMode((current) => (current === "guide" ? "watch" : "guide"));
  }, []);
  const showPicture = useCallback(() => {
    setMode("watch");
  }, []);
  const showGuide = useCallback(() => {
    setMode("guide");
  }, []);
  const showGuideFromBar = useCallback(() => {
    showGuide();
    // The bar leaves the layout with the watch screen. Focus moves to the
    // way back once the band is laid out, so a keyboard keeps its place.
    requestAnimationFrame(focusPictureReturn);
  }, [showGuide]);
  const findInGuide = useCallback(() => {
    showGuide();
    // The field can take focus once the guide is back in the layout. The
    // picture must stay where it is, so nothing scrolls to reach the field.
    requestAnimationFrame(() => {
      guideSearchInput()?.focus({ preventScroll: true });
    });
  }, [showGuide]);
  useStageKeys({
    active: layout === "theater",
    mode: effectiveMode,
    guideForced,
    onToggleGuide: toggleGuide,
    onWatch: showPicture,
    onZap: zap,
  });
  const { loadMore } = guideCatalog;
  useEffect(() => {
    if (
      !shouldAdvancePastExcludedPage({
        activeGroup: boardGroup,
        excludedCount: groupExclusions.excluded.size,
        receivedCount: guideCatalog.rows.length,
        visibleCount: rows.length,
        hasMore,
        loading:
          guideCatalog.loading ||
          guideCatalog.loadingMore ||
          guideCatalog.replacing,
      })
    ) {
      return;
    }
    loadMore();
  }, [
    boardGroup,
    groupExclusions.excluded.size,
    hasMore,
    guideCatalog.loading,
    guideCatalog.loadingMore,
    guideCatalog.replacing,
    guideCatalog.rows.length,
    loadMore,
    rows.length,
  ]);
  const visibleGuideNowRef = useRef(now);
  const guideHiddenInPocket =
    layout === "pocket" && !splitPocket && effectiveMode === "watch";
  if (!guideHiddenInPocket) {
    visibleGuideNowRef.current = now;
  }
  const guideNow = visibleGuideNowRef.current;

  const guideTime = useMemo(
    () =>
      layout === "pocket"
        ? {
            open: timeRow === "open",
            // A chosen time the clock has reached is now.
            chosen:
              chosenTime !== null && chosenTime.getTime() > guideNow.getTime()
                ? chosenTime
                : null,
            options: laterTimes(guideNow, guideClock.window.endsAt),
            onToggle: toggleTimeRow,
            onChoose: setChosenTime,
          }
        : null,
    [chosenTime, guideClock.window.endsAt, guideNow, layout, timeRow, toggleTimeRow],
  );
  const feeds = useMemo(
    () => (
      <FeedsDialog
        status={status}
        refreshing={synchronization.refreshing}
        refreshResult={synchronization.refreshResult}
        latestEvent={synchronization.latestEvent}
        onRefresh={synchronization.requestRefresh}
      />
    ),
    [
      status,
      synchronization.latestEvent,
      synchronization.refreshResult,
      synchronization.refreshing,
      synchronization.requestRefresh,
    ],
  );

  // The one element whose parent depends on the layout: Theater shows it in
  // the masthead, pocket in the guide's toolbar.
  const search = useMemo(
    () => (
      <BoardSearch
        client={client}
        generation={authoritativeGeneration}
        excludedGroups={groupExclusions.excluded}
        onGenerationMismatch={synchronization.retryStatus}
        onPreparePlayback={loadHostedPlayer}
        onTune={tuneVariant}
      />
    ),
    [
      authoritativeGeneration,
      client,
      groupExclusions.excluded,
      synchronization.retryStatus,
      tuneVariant,
    ],
  );
  const guideStatus = useMemo(
    () => (
      <>
        <StatusReadout source="m3u" status={status} now={guideNow} />
        <StatusReadout source="epg" status={status} now={guideNow} />
      </>
    ),
    [guideNow, status],
  );

  const loadingShell = synchronization.statusPending;
  const pocket = layout !== "pocket" ? null : splitPocket ? "split" : "stacked";
  const playing = playingChannel !== null;
  const retained = status !== null && isRetainedCatalog(status);
  useRootShellState(loadingShell ? null : { layout, pocket, playing, dock, retained });

  if (loadingShell) {
    return <CatalogLoading />;
  }

  const player =
    playingChannel === null ? null : (
      <PlaybackLoadBoundary
        resetKey={playingChannel.id}
        onStop={stop}
        onReload={reloadSparrow}
      >
        <Suspense fallback={<PlayerLoading />}>
          <HostedPlayer
            channel={playingChannel}
            client={client}
            onStop={stop}
            {...(playbackEngine === undefined ? {} : { engine: playbackEngine })}
          />
        </Suspense>
      </PlaybackLoadBoundary>
    );
  const subject: NowPlayingSubject | null =
    playingChannel === null
      ? null
      : pendingZap === null
        ? {
            // The Channel as tuned keeps the number it had then; its row in
            // the current catalog has the number the guide and rail show.
            channel:
              nowPlaying.family?.variants.find(
                (variant) => variant.channel.id === playingChannel.id,
              )?.channel ?? playingChannel,
            variants:
              nowPlaying.family?.variants.map((variant) => variant.channel) ??
              [],
            programmes: nowPlaying.programmes,
            reading: nowPlaying.reading,
          }
        : zapSubject(pendingZap.channel, zapStopOf(stops, pendingZap.channel.id));

  return (
    <div
      className="shell"
      data-layout={layout}
      data-pocket={pocket ?? undefined}
      data-mode={effectiveMode}
      data-chrome={chromeVisibility}
      data-playing={playing}
      data-dock={dock}
      data-acceptance-catalog-shell
    >
      <ShellMasthead
        wordmark={<strong className="shell__wordmark">Zippa</strong>}
        clock={
          <time className="shell__clock" dateTime={now.toISOString()}>
            {clockLabel(now)}
          </time>
        }
        chrome={
          layout === "theater"
            ? {
                layout,
                search,
                guideOpen: effectiveMode === "guide",
                guideForced,
                onToggleGuide: toggleGuide,
              }
            : { layout, onFind: findInGuide }
        }
      />
      {retained ? (
        <aside
          className="shell__retained"
          data-acceptance-retained
          role="status"
        >
          Showing the saved catalog. A fresh source check is pending.
        </aside>
      ) : null}
      <main
        className="shell__workspace"
        onKeyDown={(event) => {
          if (
            layout === "pocket" &&
            timeRow === "open" &&
            effectiveMode === "guide" &&
            !event.defaultPrevented &&
            !event.nativeEvent.isComposing &&
            event.key === "Escape"
          ) {
            event.preventDefault();
            toggleTimeRow();
          }
        }}
      >
        <StageChromeProvider value={chrome}>
          <Stage
            playingChannel={playingChannel?.id ?? null}
            player={player}
            info={
              <NowPlaying
                subject={subject}
                playingChannel={playingChannel?.id ?? null}
                now={now}
                layout={layout}
                picture={picture}
                controlsRef={setControlsSlot}
                onPreparePlayback={loadHostedPlayer}
                onTuneVariant={tuneVariant}
              />
            }
            rail={
              shownChannel === null ? null : layout === "pocket" ? (
                <ChannelBar
                  stops={stops}
                  current={shownChannel.id}
                  now={now}
                  onZap={zap}
                  onShowGuide={showGuideFromBar}
                />
              ) : watching && stops.length > 0 ? (
                <ZapRail
                  stops={zapRailStops(stops, shownChannel.id)}
                  current={shownChannel.id}
                  now={now}
                  onPreparePlayback={loadHostedPlayer}
                  onTune={tune}
                />
              ) : null
            }
            keyHints={watching}
            onShowPicture={layout === "pocket" ? showPicture : null}
          />
        </StageChromeProvider>
        <ProgrammeGuide
          rows={rows}
          groups={groups}
          activeGroup={boardGroup}
          window={guideClock.window}
          now={guideNow}
          playingChannel={playingChannel?.id ?? null}
          lastPlayedChannel={lastPlayedChannel}
          variantPreferences={variantPreferences}
          layout={layout}
          mode={effectiveMode}
          time={guideTime}
          loading={
            synchronization.statusPending ||
            firstDownload ||
            guideCatalog.loading
          }
          replacing={guideCatalog.replacing}
          error={guideError}
          hasMore={hasMore}
          loadingMore={guideCatalog.loadingMore}
          onSelectGroup={setActiveGroup}
          onPrefetchGroup={guideCatalog.prefetchGroup}
          excludedGroups={groupExclusions.excluded}
          onSetGroupExcluded={groupExclusions.setExcluded}
          boardEmpty={boardEmpty}
          onExcludeAllGroups={excludeAllGroups}
          onRestoreExcludedGroups={groupExclusions.restoreAll}
          onPreparePlayback={loadHostedPlayer}
          onTune={tune}
          onTuneVariant={tuneVariant}
          onRetry={retryGuide}
          onLoadMore={guideCatalog.loadMore}
          search={layout === "theater" ? null : search}
          feeds={feeds}
          status={guideStatus}
        />
      </main>
    </div>
  );
}

/** What the masthead carries between the wordmark and the clock. */
type MastheadChrome =
  | {
      readonly layout: "theater";
      readonly search: ReactNode;
      readonly guideOpen: boolean;
      /** The guide stays open while there is no picture in the page. */
      readonly guideForced: boolean;
      readonly onToggleGuide: () => void;
    }
  | {
      readonly layout: "pocket";
      /** Opens the guide with its search field ready to type in. */
      readonly onFind: () => void;
    };

function ShellMasthead({
  wordmark,
  clock,
  chrome,
}: {
  readonly wordmark: ReactNode;
  readonly clock: ReactNode;
  readonly chrome: MastheadChrome;
}) {
  return (
    <header className="shell__masthead">
      {wordmark}
      {chrome.layout === "pocket" ? (
        <button
          className="shell__find"
          type="button"
          aria-label="Search"
          onClick={chrome.onFind}
        >
          <Search aria-hidden="true" />
        </button>
      ) : (
        <>
          <div className="shell__search">{chrome.search}</div>
          <button
            className="shell__guide-toggle"
            type="button"
            aria-pressed={chrome.guideOpen}
            disabled={chrome.guideForced}
            onClick={chrome.onToggleGuide}
          >
            <List aria-hidden="true" />
            Guide
            <kbd aria-hidden="true">G</kbd>
          </button>
        </>
      )}
      {clock}
    </header>
  );
}

function StatusReadout({
  source,
  status,
  now,
}: {
  readonly source: "m3u" | "epg";
  readonly status: CatalogStatus | null;
  readonly now: Date;
}) {
  const freshness = sourceFreshness(source, status, now);
  return (
    <span
      className="shell__status"
      data-acceptance-status
      data-state={freshness.state}
    >
      {freshness.sentence}
    </span>
  );
}

function CatalogLoading() {
  return (
    <main
      className="catalog-loading"
      data-acceptance-catalog-loading
      aria-live="polite"
    >
      <span aria-hidden="true" />
      <h1>Opening your channels</h1>
    </main>
  );
}

function PlayerLoading() {
  return (
    <div className="stage__player-loading" role="status">
      Loading the player…
    </div>
  );
}

/** What the info block says about a Channel a zap has moved to but not yet tuned. */
function zapSubject(
  channel: ChannelSummary,
  stop: ZapStop | null,
): NowPlayingSubject {
  return {
    channel,
    variants: stop?.family.variants.map((variant) => variant.channel) ?? [],
    programmes:
      stop === null
        ? []
        : familyProgrammes(stop.family, stop.target).map(guideRowProgramme),
    // The schedule, and with it the descriptions, is read once it is tuned.
    reading: "descriptions",
  };
}

/** True while the server is still fetching its Channels and has not failed to. */
function isAwaitingChannels({ configuration, m3u }: CatalogStatus): boolean {
  return (
    configuration.configured &&
    (m3u._tag === "refreshing" ||
      (m3u._tag === "unavailable" && m3u.failure === null))
  );
}

function isRetainedCatalog(status: CatalogStatus): boolean {
  return (
    status.generation !== null &&
    (status.m3u._tag === "stale" ||
      status.m3u._tag === "failed" ||
      status.epg?._tag === "stale" ||
      status.epg?._tag === "failed")
  );
}

function reloadSparrow(): void {
  window.location.reload();
}
