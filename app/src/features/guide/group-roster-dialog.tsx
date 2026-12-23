import { Dialog } from "@base-ui/react/dialog";
import { ListFilter, Search, X } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import type { ChannelGroup } from "../../client/contracts";
import { revealInScrollContainer } from "../stage/stage-dom";
import { groupDisplayName, visibleChannelGroups } from "./board-group-roster";
import "./group-roster-dialog.css";

/** Inputs for the Channel Group list where groups are picked or hidden. */
export interface GroupRosterDialogProps {
  readonly groups: readonly ChannelGroup[];
  readonly activeGroup: string | null;
  readonly excluded: ReadonlySet<string>;
  readonly onSelectGroup: (group: string | null) => void;
  readonly onPrefetchGroup: (group: string | null) => void;
  readonly onSetExcluded: (name: string, exclude: boolean) => void;
  /** Null until every Channel Group is known. */
  readonly onExcludeAll: (() => void) | null;
  readonly onRestoreAll: () => void;
}

/**
 * Opens a searchable Channel Group roster over the guide pane so the viewer can
 * jump to a group or hide it from the guide.
 */
export function GroupRosterDialog({
  groups,
  activeGroup,
  excluded,
  onSelectGroup,
  onPrefetchGroup,
  onSetExcluded,
  onExcludeAll,
  onRestoreAll,
}: GroupRosterDialogProps) {
  const [query, setQuery] = useState("");
  const popupRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const matches = useMemo(
    () => groups.filter((group) => groupMatches(group, query)),
    [groups, query],
  );
  const visibleCount = visibleChannelGroups(groups, excluded).length;
  const hiddenCount = groups.length - visibleCount;
  const moveFocus = (target: HTMLElement | null | undefined) => {
    if (target != null) {
      target.focus({ preventScroll: true });
      revealInScrollContainer(listRef.current, target);
    }
  };

  return (
    <Dialog.Root
      onOpenChange={(open) => {
        if (!open) {
          setQuery("");
        }
      }}
    >
      <Dialog.Trigger className="group-roster-trigger">
        <ListFilter aria-hidden="true" />
        {/* An element of its own: a narrow window shows the icon alone. */}
        <span>Choose groups</span>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Backdrop className="group-roster__backdrop" />
        <Dialog.Popup ref={popupRef} className="group-roster__popup">
          <header className="group-roster__header">
            <div>
              <Dialog.Title>Channel groups</Dialog.Title>
              <Dialog.Description>
                Pick a group to show in the guide, or hide the ones you never
                watch.
              </Dialog.Description>
            </div>
            <Dialog.Close
              className="group-roster__close"
              aria-label="Close channel groups"
            >
              <X aria-hidden="true" />
            </Dialog.Close>
          </header>

          <div className="group-roster__toolbar">
            <label className="group-roster__search" htmlFor="group-roster-search">
              <Search aria-hidden="true" />
              <input
                id="group-roster-search"
                type="search"
                value={query}
                placeholder="Find a group"
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                aria-label="Search channel groups"
                onChange={(event) => setQuery(event.target.value)}
              />
            </label>
            <p className="group-roster__tally">
              <b>{visibleCount}</b> shown
              {hiddenCount > 0 ? (
                <>
                  , <b>{hiddenCount}</b> hidden
                </>
              ) : null}
            </p>
            {excluded.size > 0 ? (
              <button
                className="group-roster__restore"
                type="button"
                onClick={() => {
                  moveFocus(
                    popupRef.current?.querySelector<HTMLElement>(
                      '.group-roster__row[data-active="true"] .group-roster__pick',
                    ) ??
                      popupRef.current?.querySelector<HTMLElement>(".group-roster__pick"),
                  );
                  onRestoreAll();
                }}
              >
                Show all
              </button>
            ) : null}
          </div>

          <div className="group-roster__list" ref={listRef} role="list">
            <RosterAllRow
              active={activeGroup === null}
              onSelect={() => onSelectGroup(null)}
              onPrefetch={() => onPrefetchGroup(null)}
              // A filtered list would keep some of the groups it hides out of sight.
              onExcludeAll={
                onExcludeAll === null ||
                visibleCount === 0 ||
                query.trim().length > 0
                  ? null
                  : () => {
                      // This button goes away. Every group's row has the attribute,
                      // and the first one's button is about to become Show.
                      moveFocus(
                        listRef.current?.querySelector<HTMLElement>(
                          "[data-excluded] .group-roster__exclude",
                        ),
                      );
                      onExcludeAll();
                    }
              }
            />
            {matches.map((group) => {
              const excludedFromBoard = excluded.has(group.name);
              return (
                <RosterGroupRow
                  key={group.name === "" ? "ungrouped" : group.name}
                  group={group}
                  active={activeGroup === group.name}
                  excluded={excludedFromBoard}
                  onSelect={() => {
                    if (excludedFromBoard) {
                      onSetExcluded(group.name, false);
                    }
                    onSelectGroup(group.name);
                  }}
                  onPrefetch={() => onPrefetchGroup(group.name)}
                  onSetExcluded={onSetExcluded}
                />
              );
            })}
            {query.trim().length > 0 && matches.length === 0 ? (
              <p className="group-roster__empty" role="status">
                No group matches that search.
              </p>
            ) : null}
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function RosterAllRow({
  active,
  onSelect,
  onPrefetch,
  onExcludeAll,
}: {
  readonly active: boolean;
  readonly onSelect: () => void;
  readonly onPrefetch: () => void;
  readonly onExcludeAll: (() => void) | null;
}) {
  return (
    <div className="group-roster__row" data-active={active} role="listitem">
      <Dialog.Close
        className="group-roster__pick"
        type="button"
        aria-label="All channel groups"
        onMouseEnter={onPrefetch}
        onFocus={onPrefetch}
        onClick={onSelect}
      >
        <strong>All channels</strong>
      </Dialog.Close>
      {onExcludeAll === null ? null : (
        <button
          className="group-roster__exclude"
          type="button"
          onClick={onExcludeAll}
        >
          Hide all
        </button>
      )}
    </div>
  );
}

function RosterGroupRow({
  group,
  active,
  excluded,
  onSelect,
  onPrefetch,
  onSetExcluded,
}: {
  readonly group: ChannelGroup;
  readonly active: boolean;
  readonly excluded: boolean;
  readonly onSelect: () => void;
  readonly onPrefetch: () => void;
  readonly onSetExcluded: (name: string, exclude: boolean) => void;
}) {
  const label = groupDisplayName(group.name);
  return (
    <div
      className="group-roster__row"
      data-active={active}
      data-excluded={excluded}
      role="listitem"
    >
      <Dialog.Close
        className="group-roster__pick"
        type="button"
        aria-label={`${label}, ${group.channelCount} channels`}
        onMouseEnter={onPrefetch}
        onFocus={onPrefetch}
        onClick={onSelect}
      >
        <strong>{label}</strong>
        <em>{group.channelCount}</em>
      </Dialog.Close>
      <button
        className="group-roster__exclude"
        type="button"
        aria-pressed={excluded}
        aria-label={excluded ? `Show ${label}` : `Hide ${label}`}
        onClick={() => onSetExcluded(group.name, !excluded)}
      >
        {excluded ? "Show" : "Hide"}
      </button>
    </div>
  );
}

function groupMatches(group: ChannelGroup, query: string): boolean {
  const needle = query.trim().toLocaleLowerCase();
  if (needle.length === 0) {
    return true;
  }
  return groupDisplayName(group.name).toLocaleLowerCase().includes(needle);
}
