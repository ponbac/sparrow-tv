use chrono::{DateTime, Local, Utc};
use gpui::{Div, SharedString, Styled, div, prelude::*, rgb, rgba};
use sparrow_core::{CatalogStatus, SafeFailure, SourceState};
use sparrow_hub_client::{FollowsSync, HubState};

use crate::host::DraftField;

use super::{
    CELL, CELL_ELAPSED, DIM, FAINT, ICE, INK, Layout, MUTE, ON_ICE, PANEL, SAIRA, SAIRA_NOTICE,
    SAIRA_TITLE, TEXT, close_button,
};

const PADDING: f32 = 30.;
const CONTENT_Y: f32 = 116.;
const BUTTON_HEIGHT: f32 = 48.;
const BACKDROP_Y: f32 = 42.;
const AMBIENT_Y: f32 = BACKDROP_Y + BUTTON_HEIGHT + 6.;
const HISTORY_HEADING_Y: f32 = AMBIENT_Y + BUTTON_HEIGHT + 18.;
const HISTORY_ROW_Y: f32 = HISTORY_HEADING_Y + 38.;
/// What Clear promises while sharing is on, under the control: up to four
/// lines, which it takes on a narrow tablet and the smallest desktop.
const HISTORY_LINE_HEIGHT: f32 = 104.;
/// Clear's line, while Watch History is shared, sits under Clear; the rows
/// below move by as much.
const HISTORY_LINE_Y: f32 = HISTORY_ROW_Y + BUTTON_HEIGHT + 6.;
/// From the Hub heading to its status line.
const HUB_STATUS_OFFSET: f32 = 38.;
const HUB_STATUS_HEIGHT: f32 = 52.;
/// What sharing watch history does, or how it stands: up to four lines,
/// which the longest takes on a narrow tablet and the smallest desktop.
const SHARE_LINE_HEIGHT: f32 = 104.;
/// The sheet's notes (the Hub's status, the lines under Share watch
/// history and Clear, why a Save failed): their text size, line height and
/// weight, in Saira.
const NOTE_SIZE: f32 = 18.;
const NOTE_LINE: f32 = 26.;
const NOTE_WEIGHT: f32 = 400.;
/// Two lines for why a Hub Save failed.
const HUB_FAILURE_HEIGHT: f32 = 52.;
/// Test connection and Remove Hub share a row when each gets this width;
/// a narrower sheet, such as a small phone's, stacks them.
const PAIRED_BUTTON_MIN_WIDTH: f32 = 260.;
const BUTTON_GAP: f32 = 12.;
const UPDATE_DETAIL_HEIGHT: f32 = 46.;
const CARD_HEIGHT: f32 = 112.;
const SUMMARY_HEIGHT: f32 = 60.;
const DIAGNOSTICS_LINE_HEIGHT: f32 = 27.;
const FIELD_HEIGHT: f32 = 56.;
const FIELD_LABEL_HEIGHT: f32 = 30.;
const FIELD_PADDING: f32 = 19.;
const FOCUSED_FIELD_BORDER: f32 = 3.;
const ERROR: u32 = 0xff8a75;
const CHEVRON_DOWN: &[u8] = include_bytes!("../../assets/icons/chevron-down.svg");
const CHEVRON_UP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="m6 15 6-6 6 6"/></svg>"#;
const CLIPBOARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/></svg>"#;
const CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m20 6-11 11-5-5"/></svg>"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum SourceFocus {
    Close,
    Backdrop,
    Refresh,
    Diagnostics,
    DiagnosticText,
    CopyDiagnostics,
    M3u,
    Epg,
    Save,
    Ambient,
    ClearHistory,
    SeeFollows,
    HubSetUp,
    HubTest,
    HubRemove,
    HubShare,
    HubAddress,
    HubToken,
    HubSave,
    Update,
}

impl SourceFocus {
    /// A text field, which a press opens for editing.
    pub(in super::super) const fn is_field(self) -> bool {
        self.field().is_some()
    }

    /// The draft field a text field edits.
    pub(in super::super) const fn field(self) -> Option<DraftField> {
        match self {
            Self::M3u => Some(DraftField::M3u),
            Self::Epg => Some(DraftField::Epg),
            Self::HubAddress => Some(DraftField::HubAddress),
            Self::HubToken => Some(DraftField::HubToken),
            _ => None,
        }
    }

    /// A control that acts only on a second press, as Clear watch history does.
    pub(in super::super) const fn confirms(self) -> bool {
        matches!(self, Self::ClearHistory | Self::HubRemove)
    }
}

/// What the Hub section shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum HubSection {
    /// The saved settings are being read.
    Loading,
    /// No Hub: one button reveals the form.
    Offer,
    /// The form for a first Hub.
    Form,
    /// A saved Hub: Test and Remove, then the form that changes it.
    Saved,
}

impl HubSection {
    pub(in super::super) const fn has_form(self) -> bool {
        matches!(self, Self::Form | Self::Saved)
    }

    /// Whether the sheet shows `focus` with this section. Every control
    /// outside the section is shown.
    pub(in super::super) const fn shows(self, focus: SourceFocus) -> bool {
        match focus {
            SourceFocus::HubSetUp => matches!(self, Self::Offer),
            SourceFocus::HubTest | SourceFocus::HubRemove | SourceFocus::HubShare => {
                matches!(self, Self::Saved)
            }
            SourceFocus::HubAddress | SourceFocus::HubToken | SourceFocus::HubSave => {
                self.has_form()
            }
            _ => true,
        }
    }

    pub(in super::super) const fn first(self) -> Option<SourceFocus> {
        match self {
            Self::Loading => None,
            Self::Offer => Some(SourceFocus::HubSetUp),
            Self::Form => Some(SourceFocus::HubAddress),
            Self::Saved => Some(SourceFocus::HubTest),
        }
    }
}

/// What the Follows section shows: how many teams and titles are followed,
/// or that Follows are still being read, or that they are off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum FollowsSection {
    /// Still being read: See Follows is dimmed and takes no focus.
    Loading,
    Ready {
        teams: usize,
        titles: usize,
        /// How Follows stand with the saved Hub; `None` with no Hub saved
        /// or its settings still being read, when the line is as it was
        /// before Follows were synced.
        hub: Option<FollowsHubLine>,
    },
    /// Couldn't be read: no button.
    Off,
}

/// The sentence the Follows line adds once a Hub is saved, the first that
/// holds in this order. A failed request is not told here: the Hub
/// section's status line says it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum FollowsHubLine {
    /// The last round could not keep what it merged durably. It may never
    /// clear, so it does not say Waiting.
    Unsafe,
    /// The last round that went through read items it could not keep.
    Unread,
    /// The Hub's list was longer than this device reads, or held more than
    /// it keeps.
    Over,
    /// A round went through under the Hub's current permit in this run and
    /// nothing waits to be sent.
    Synced,
    Waiting,
}

impl FollowsHubLine {
    fn of(sync: FollowsSync, waiting: usize) -> Self {
        Self::first([
            sync.storage_failed(),
            sync.unread(),
            sync.over(),
            sync.synced() && waiting == 0,
        ])
    }

    /// The first of Unsafe, Unread, Over and Synced that `holds`, or else
    /// Waiting.
    fn first(holds: [bool; 4]) -> Self {
        let lines = [Self::Unsafe, Self::Unread, Self::Over, Self::Synced];
        (lines.into_iter().zip(holds))
            .find_map(|(line, holds)| holds.then_some(line))
            .unwrap_or(Self::Waiting)
    }

    const fn sentence(self) -> &'static str {
        match self {
            Self::Unsafe => "This device couldn’t save Follows safely, so they aren’t synced.",
            Self::Unread => "This device couldn’t read all Follows from your Hub.",
            Self::Over => "Your Hub holds more Follows than this device keeps.",
            Self::Synced => "Synced with your Hub.",
            Self::Waiting => "Waiting to sync with your Hub.",
        }
    }
}

impl FollowsSection {
    pub(in super::super) fn of(
        follows: &sparrow_installed_catalog::FollowsState,
        hub: &HubState,
    ) -> Self {
        use sparrow_installed_catalog::FollowsState;
        match follows {
            FollowsState::Loading => Self::Loading,
            FollowsState::Ready(follows) => Self::Ready {
                teams: follows.active_teams().count(),
                titles: follows.active_phrases().count(),
                hub: (hub.follows_sync()).map(|sync| FollowsHubLine::of(sync, follows.waiting())),
            },
            FollowsState::Off => Self::Off,
        }
    }

    /// Whether See Follows opens the list, and so takes focus and presses.
    pub(in super::super) const fn opens(self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    fn has_button(self) -> bool {
        self != Self::Off
    }

    pub(in super::super) fn line(self) -> String {
        match self {
            Self::Ready { hub: Some(hub), .. } => format!("{} {}", self.counted(), hub.sentence()),
            Self::Ready { hub: None, .. } => self.counted(),
            Self::Loading => "Reading Follows…".to_owned(),
            Self::Off => FOLLOWS_OFF.to_owned(),
        }
    }

    /// What is followed, in the words used with no Hub saved.
    fn counted(self) -> String {
        let (teams, titles) = match self {
            Self::Loading | Self::Off => return String::new(),
            Self::Ready {
                teams: 0,
                titles: 0,
                ..
            } => return "Nothing followed yet.".to_owned(),
            Self::Ready { teams, titles, .. } => (teams, titles),
        };
        let count = |count: usize, one: &str, many: &str| match count {
            0 => None,
            1 => Some(format!("1 {one}")),
            count => Some(format!("{count} {many}")),
        };
        let counted: Vec<_> = [
            count(teams, "team", "teams"),
            count(titles, "title", "titles"),
        ]
        .into_iter()
        .flatten()
        .collect();
        format!("{} followed.", counted.join(" and "))
    }

    /// The line's height: three lines where Follows are off, as on a phone;
    /// two otherwise, which the longest counts with a saved Hub's sentence
    /// fit at every size (see `assert_lines_fit`).
    fn line_height(self) -> f32 {
        if self == Self::Off {
            3. * NOTE_LINE
        } else {
            2. * NOTE_LINE
        }
    }
}

const FOLLOWS_OFF: &str = "Follows couldn’t be read, so they are off. Nothing was erased.";

/// What sizes the Sources sheet's content.
#[derive(Clone, Copy)]
pub(in super::super) struct SheetContent<'a> {
    pub(in super::super) diagnostics: Option<&'a str>,
    pub(in super::super) hub: HubSection,
    /// Whether the Hub section shows why its Save failed.
    pub(in super::super) hub_failure: bool,
    /// Whether Watch History is shared with the Hub, which gives Clear
    /// its line.
    pub(in super::super) history_shared: bool,
    pub(in super::super) follows: FollowsSection,
}

/// Whether Test connection and Remove Hub share a row on this sheet.
pub(in super::super) fn hub_actions_paired(layout: Layout) -> bool {
    content_width(layout) >= 2. * PAIRED_BUTTON_MIN_WIDTH + BUTTON_GAP
}

/// The Hub section's controls, in reading order.
pub(in super::super) const HUB_CONTROLS: [SourceFocus; 7] = [
    SourceFocus::HubSetUp,
    SourceFocus::HubTest,
    SourceFocus::HubRemove,
    SourceFocus::HubShare,
    SourceFocus::HubAddress,
    SourceFocus::HubToken,
    SourceFocus::HubSave,
];

fn hub_slot(focus: SourceFocus) -> Option<usize> {
    HUB_CONTROLS.iter().position(|&control| control == focus)
}

/// Where each Hub control sits in the content, as `[x, y, width, height]`,
/// by its place in [`HUB_CONTROLS`]. Drawing, hits and reveal all read it. A
/// field's box includes its label.
#[derive(Clone, Copy)]
struct HubPlacement {
    /// The section's heading, which Clear's line moves down.
    heading: f32,
    status: f32,
    controls: [Option<[f32; 4]>; HUB_CONTROLS.len()],
    /// The line under Share watch history, which reveal shows with it.
    share_line: Option<[f32; 4]>,
    /// Why a Save failed: above Save and test, under the fields it is
    /// about, or first when the section has no form.
    failure: Option<[f32; 4]>,
    bottom: f32,
}

impl HubPlacement {
    fn new(heading: f32, section: HubSection, failure: bool, layout: Layout) -> Self {
        let width = content_width(layout);
        let status = heading + HUB_STATUS_OFFSET;
        let mut placement = Self {
            heading,
            status,
            controls: [None; HUB_CONTROLS.len()],
            share_line: None,
            failure: None,
            bottom: status + HUB_STATUS_HEIGHT,
        };
        let mut failure_at = None;
        let mut place = |focus: SourceFocus, rect: [f32; 4]| {
            if section.shows(focus)
                && let Some(slot) = hub_slot(focus)
            {
                placement.controls[slot] = Some(rect);
            }
        };
        let row = |y: f32| [0., y, width, BUTTON_HEIGHT];
        let field = |y: f32| [0., y, width, FIELD_LABEL_HEIGHT + FIELD_HEIGHT];
        let failure_row = |y: f32| [0., y, width, HUB_FAILURE_HEIGHT];
        let mut y = status + HUB_STATUS_HEIGHT + 6.;
        if failure && !section.has_form() {
            failure_at = Some(failure_row(y));
            y += HUB_FAILURE_HEIGHT + 6.;
        }
        if section.shows(SourceFocus::HubSetUp) {
            place(SourceFocus::HubSetUp, row(y));
            y += BUTTON_HEIGHT;
        }
        if section.shows(SourceFocus::HubTest) {
            if hub_actions_paired(layout) {
                let half = (width - BUTTON_GAP) / 2.;
                place(SourceFocus::HubTest, [0., y, half, BUTTON_HEIGHT]);
                place(
                    SourceFocus::HubRemove,
                    [half + BUTTON_GAP, y, half, BUTTON_HEIGHT],
                );
            } else {
                place(SourceFocus::HubTest, row(y));
                y += BUTTON_HEIGHT + 6.;
                place(SourceFocus::HubRemove, row(y));
            }
            y += BUTTON_HEIGHT + 18.;
        }
        if section.shows(SourceFocus::HubShare) {
            place(SourceFocus::HubShare, row(y));
            y += BUTTON_HEIGHT + 6.;
            placement.share_line = Some([0., y, width, SHARE_LINE_HEIGHT]);
            y += SHARE_LINE_HEIGHT + 12.;
        }
        if section.shows(SourceFocus::HubAddress) {
            place(SourceFocus::HubAddress, field(y));
            y += FIELD_LABEL_HEIGHT + FIELD_HEIGHT + 14.;
            place(SourceFocus::HubToken, field(y));
            y += FIELD_LABEL_HEIGHT + FIELD_HEIGHT;
            // Under the fields with the gap between them, so it reads as the
            // form's.
            if failure {
                failure_at = Some(failure_row(y + 14.));
                y += 14. + HUB_FAILURE_HEIGHT + 6.;
            } else {
                y += 16.;
            }
            place(SourceFocus::HubSave, row(y));
            y += BUTTON_HEIGHT;
        }
        placement.failure = failure_at;
        if section != HubSection::Loading || failure {
            placement.bottom = y;
        }
        placement
    }

    fn control(self, focus: SourceFocus) -> Option<[f32; 4]> {
        self.controls[hub_slot(focus)?]
    }
}

/// Where the Follows section's heading, line and See Follows sit in the
/// content. A section with no button leaves no room for one.
#[derive(Clone, Copy)]
struct FollowsPlacement {
    heading: f32,
    line: [f32; 4],
    button: Option<[f32; 4]>,
    bottom: f32,
}

impl FollowsPlacement {
    fn new(heading: f32, section: FollowsSection, layout: Layout) -> Self {
        let width = content_width(layout);
        let line = [0., heading + 38., width, section.line_height()];
        let button = section
            .has_button()
            .then(|| [0., line[1] + line[3] + 6., width, BUTTON_HEIGHT]);
        let [_, y, _, height] = button.unwrap_or(line);
        Self {
            heading,
            line,
            button,
            bottom: y + height,
        }
    }
}

/// What the Watch history control shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum ClearHistoryControl {
    /// Watch History has not been read yet.
    Loading,
    Ready,
    /// The first press armed it; a second press clears.
    Armed,
    /// This build cannot read Watch History.
    Off,
}

impl ClearHistoryControl {
    pub(in super::super) const fn enabled(self) -> bool {
        matches!(self, Self::Ready | Self::Armed)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Loading | Self::Ready => "Clear watch history on this device",
            Self::Armed => "Press again to clear",
            Self::Off => "Watch history is off",
        }
    }
}

/// Where the sheet's rows sit below the fixed Appearance and Watch history
/// rows: Clear's line and the Hub section's height move everything under
/// them.
#[derive(Clone, Copy)]
struct SourcePositions {
    /// Clear's line, while Watch History is shared: the one place it is
    /// placed, which paint and focus both read.
    history_line: Option<[f32; 4]>,
    follows: FollowsPlacement,
    hub: HubPlacement,
    update_heading: f32,
    update_row: f32,
    update_detail: f32,
    status: f32,
    card: f32,
    guide_card: f32,
    diagnostics: f32,
    diagnostics_text: f32,
    diagnostics_height: f32,
    copy: f32,
    settings: f32,
    m3u: f32,
    epg: f32,
    save: f32,
}

impl SourcePositions {
    fn new(layout: Layout, content: SheetContent<'_>) -> Self {
        let history_line = content.history_shared.then(|| {
            [
                0.,
                HISTORY_LINE_Y,
                content_width(layout),
                HISTORY_LINE_HEIGHT,
            ]
        });
        let history_bottom = history_line
            .map_or(HISTORY_ROW_Y + BUTTON_HEIGHT, |[_, y, _, height]| {
                y + height
            });
        let follows = FollowsPlacement::new(history_bottom + 18., content.follows, layout);
        let hub = HubPlacement::new(
            follows.bottom + 18.,
            content.hub,
            content.hub_failure,
            layout,
        );
        let update_heading = hub.bottom + 18.;
        let update_row = update_heading + 38.;
        let update_detail = update_row + BUTTON_HEIGHT + 6.;
        let status = update_detail + UPDATE_DETAIL_HEIGHT + 14.;
        let card = status + BUTTON_HEIGHT + 12.;
        let guide_card = card + CARD_HEIGHT + 4.;
        let diagnostics = guide_card + CARD_HEIGHT + 4.;
        let diagnostics_text = diagnostics + SUMMARY_HEIGHT + 12.;
        let diagnostics_height = content.diagnostics.map_or(0., |text| {
            text.lines().count() as f32 * DIAGNOSTICS_LINE_HEIGHT + 32.
        });
        let copy = diagnostics_text + diagnostics_height + 12.;
        let settings = if content.diagnostics.is_some() {
            copy + BUTTON_HEIGHT + 28.
        } else {
            diagnostics + SUMMARY_HEIGHT + 28.
        };
        let m3u = settings + 138.;
        let epg = m3u + 100.;
        let save = epg + FIELD_HEIGHT + 16.;
        Self {
            history_line,
            follows,
            hub,
            update_heading,
            update_row,
            update_detail,
            status,
            card,
            guide_card,
            diagnostics,
            diagnostics_text,
            diagnostics_height,
            copy,
            settings,
            m3u,
            epg,
            save,
        }
    }

    /// The top and height of a control that focus scrolls to. The close
    /// button and the backdrop row sit at the top.
    fn row(self, focus: SourceFocus) -> Option<(f32, f32)> {
        Some(match focus {
            SourceFocus::Close | SourceFocus::Backdrop => return None,
            SourceFocus::Refresh => (self.status, BUTTON_HEIGHT),
            SourceFocus::Diagnostics => (self.diagnostics, SUMMARY_HEIGHT),
            SourceFocus::DiagnosticText => (self.diagnostics_text, self.diagnostics_height),
            SourceFocus::CopyDiagnostics => (self.copy, BUTTON_HEIGHT),
            SourceFocus::M3u => (self.m3u, FIELD_HEIGHT),
            SourceFocus::Epg => (self.epg, FIELD_HEIGHT),
            SourceFocus::Ambient => (AMBIENT_Y, BUTTON_HEIGHT),
            // Clear comes into view with its line.
            SourceFocus::ClearHistory => (
                HISTORY_ROW_Y,
                self.history_line
                    .map_or(BUTTON_HEIGHT, |[_, y, _, height]| {
                        y + height - HISTORY_ROW_Y
                    }),
            ),
            // See Follows comes into view with the line it opens on.
            SourceFocus::SeeFollows => {
                let [_, line, _, _] = self.follows.line;
                let [_, y, _, height] = self.follows.button?;
                (line, y + height - line)
            }
            SourceFocus::Update => (self.update_row, BUTTON_HEIGHT + UPDATE_DETAIL_HEIGHT + 6.),
            SourceFocus::Save => (self.save, BUTTON_HEIGHT),
            // The Hub's controls, where the section places them. A Hub
            // field comes into view with a failure shown under it, so the
            // field a failed Save points at shows why.
            // Share watch history comes into view with its line.
            _ => {
                let [_, y, _, height] = self.hub.control(focus)?;
                let bottom = match (self.hub.failure, self.hub.share_line) {
                    (Some([_, top, _, failure]), _) if focus.is_field() && top > y => top + failure,
                    (_, Some([_, top, _, line])) if focus == SourceFocus::HubShare => top + line,
                    _ => y + height,
                };
                (y, bottom - y)
            }
        })
    }

    fn scroll(self, content_height: f32, focus: SourceFocus, editing: bool) -> f32 {
        let Some((top, height)) = self.row(focus) else {
            return 0.;
        };
        // Keep the label and editor at the top of the content so the TV
        // keyboard can cover the rest of the drawer without covering the text.
        if editing && matches!(focus, SourceFocus::M3u | SourceFocus::Epg) {
            return top - FIELD_LABEL_HEIGHT;
        }
        // A Hub field's row already starts at its label.
        if editing && focus.is_field() {
            return top;
        }
        (top + height + 12. - content_height).clamp(0., top)
    }

    /// The content offset: where the viewer scrolled it, or where focus needs
    /// it. Editing a field keeps the field at the top for the keyboard.
    fn offset(
        self,
        content_height: f32,
        focus: SourceFocus,
        editing: bool,
        pointer: Option<f32>,
    ) -> f32 {
        match pointer {
            Some(offset) if !editing => offset.clamp(
                0.,
                (self.save + BUTTON_HEIGHT + 12. - content_height).max(0.),
            ),
            _ => self.scroll(content_height, focus, editing),
        }
    }
}

/// The Sources sheet's content offset after scrolling it by `travel` units
/// from where it is shown.
pub(in super::super) fn scroll_source_sheet(
    layout: Layout,
    content: SheetContent<'_>,
    (focus, editing): (SourceFocus, bool),
    pointer: Option<f32>,
    travel: f32,
) -> f32 {
    let positions = SourcePositions::new(layout, content);
    let content_height = layout.height - CONTENT_Y;
    let shown = positions.offset(content_height, focus, editing, pointer);
    positions.offset(content_height, focus, editing, Some(shown + travel))
}

/// Whether the focused control is wholly inside the visible content, at the
/// offset the sheet is shown with.
pub(in super::super) fn source_focus_shown(
    layout: Layout,
    content: SheetContent<'_>,
    (focus, editing): (SourceFocus, bool),
    pointer: Option<f32>,
) -> bool {
    let positions = SourcePositions::new(layout, content);
    let Some((top, height)) = positions.row(focus) else {
        return true;
    };
    let content_height = layout.height - CONTENT_Y;
    let offset = positions.offset(content_height, focus, editing, pointer);
    offset <= top && top + height <= offset + content_height
}

pub(in super::super) struct SourcePanel<'a> {
    pub(in super::super) backdrop: sparrow_installed_catalog::GuideBackdrop,
    pub(in super::super) ambient: bool,
    pub(in super::super) clear_control: ClearHistoryControl,
    /// What Clear promises while Watch History is shared with the Hub.
    pub(in super::super) history_line: Option<&'static str>,
    pub(in super::super) update: &'a crate::UpdateSnapshot,
    pub(in super::super) status: Option<&'a CatalogStatus>,
    pub(in super::super) focus: SourceFocus,
    pub(in super::super) editing: bool,
    /// Where the viewer scrolled the content; `None` follows focus.
    pub(in super::super) scroll: Option<f32>,
    pub(in super::super) has_m3u: bool,
    pub(in super::super) has_epg: bool,
    pub(in super::super) saving: bool,
    pub(in super::super) refreshing: bool,
    pub(in super::super) diagnostics: Option<&'a str>,
    pub(in super::super) copy_label: &'static str,
    pub(in super::super) copied: bool,
    /// Allowlisted action feedback. Draft locations belong to the Android editor.
    pub(in super::super) feedback: Option<&'static str>,
    pub(in super::super) follows: FollowsSection,
    pub(in super::super) hub: HubPanel,
}

/// The line under Share watch history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in super::super) struct ShareLine {
    pub(in super::super) text: String,
    /// It says why sending or reading failed.
    pub(in super::super) failed: bool,
}

/// The Hub section as drawn. Draft text belongs to the native editor.
pub(in super::super) struct HubPanel {
    pub(in super::super) section: HubSection,
    pub(in super::super) status: String,
    pub(in super::super) failed: bool,
    /// The saved Hub's origin, which a blank address field keeps.
    pub(in super::super) saved_origin: Option<String>,
    pub(in super::super) has_address: bool,
    pub(in super::super) has_token: bool,
    pub(in super::super) saving: bool,
    pub(in super::super) remove_armed: bool,
    /// Whether Share watch history is on.
    pub(in super::super) sharing: bool,
    /// The line under it.
    pub(in super::super) share_line: ShareLine,
    /// Why the Hub form's Save failed, shown in the section.
    pub(in super::super) failure: Option<&'static str>,
}

/// Physical x, y, width and height relative to the GPUI surface.
pub(in super::super) fn source_editor_rect(layout: Layout, pixel_scale: f32) -> Option<[i32; 4]> {
    let top = CONTENT_Y + FIELD_LABEL_HEIGHT;
    let height = FIELD_HEIGHT.min(layout.height - top);
    if height <= 0. {
        return None;
    }
    let scale = layout.unit * pixel_scale;
    let text_inset = FOCUSED_FIELD_BORDER + FIELD_PADDING;
    Some([
        ((left(layout) + PADDING + text_inset) * scale).round() as i32,
        (top * scale).round() as i32,
        ((content_width(layout) - 2. * text_inset) * scale).round() as i32,
        (height * scale).round() as i32,
    ])
}

fn width(layout: Layout) -> f32 {
    layout.sheet_width()
}

fn left(layout: Layout) -> f32 {
    layout.width - layout.sheet_width()
}

fn content_width(layout: Layout) -> f32 {
    width(layout) - 2. * PADDING
}

/// The sheet control under a point in layout units, mirroring `sources_sheet`.
pub(in super::super) fn source_sheet_hit(
    layout: Layout,
    content: SheetContent<'_>,
    (clear_history_enabled, update_enabled): (bool, bool),
    (focus, editing): (SourceFocus, bool),
    pointer: Option<f32>,
    [x, y]: [f32; 2],
) -> Option<SourceFocus> {
    let x = x - left(layout);
    if x < 0. {
        return None;
    }
    if (width(layout) - 78. ..width(layout) - 30.).contains(&x) && (30. ..78.).contains(&y) {
        return Some(SourceFocus::Close);
    }
    // The header stays put; content scrolled under it or past the bottom
    // edge is clipped.
    if !(CONTENT_Y..layout.height).contains(&y)
        || !(PADDING..PADDING + content_width(layout)).contains(&x)
    {
        return None;
    }
    let positions = SourcePositions::new(layout, content);
    let scroll = positions.offset(layout.height - CONTENT_Y, focus, editing, pointer);
    let (x, y) = (x - PADDING, y - CONTENT_Y + scroll);
    let row = |top: f32, height: f32| (top..top + height).contains(&y);
    let hub = HUB_CONTROLS.into_iter().find(|&control| {
        positions
            .hub
            .control(control)
            .is_some_and(|[left, top, width, height]| {
                (left..left + width).contains(&x) && row(top, height)
            })
    });
    if hub.is_some() {
        return hub;
    }
    [
        (row(BACKDROP_Y, BUTTON_HEIGHT), SourceFocus::Backdrop),
        (row(AMBIENT_Y, BUTTON_HEIGHT), SourceFocus::Ambient),
        (
            clear_history_enabled && row(HISTORY_ROW_Y, BUTTON_HEIGHT),
            SourceFocus::ClearHistory,
        ),
        (
            content.follows.opens()
                && positions
                    .follows
                    .button
                    .is_some_and(|[_, top, _, height]| row(top, height)),
            SourceFocus::SeeFollows,
        ),
        (
            update_enabled && row(positions.update_row, BUTTON_HEIGHT),
            SourceFocus::Update,
        ),
        (
            row(positions.status, BUTTON_HEIGHT) && x > content_width(layout) / 2.,
            SourceFocus::Refresh,
        ),
        (
            row(positions.diagnostics, SUMMARY_HEIGHT),
            SourceFocus::Diagnostics,
        ),
        (
            content.diagnostics.is_some() && row(positions.copy, BUTTON_HEIGHT),
            SourceFocus::CopyDiagnostics,
        ),
        (
            row(
                positions.m3u - FIELD_LABEL_HEIGHT,
                FIELD_LABEL_HEIGHT + FIELD_HEIGHT,
            ),
            SourceFocus::M3u,
        ),
        (
            row(
                positions.epg - FIELD_LABEL_HEIGHT,
                FIELD_LABEL_HEIGHT + FIELD_HEIGHT,
            ),
            SourceFocus::Epg,
        ),
        (row(positions.save, BUTTON_HEIGHT), SourceFocus::Save),
    ]
    .into_iter()
    .find_map(|(hit, target)| hit.then_some(target))
}

pub(in super::super) fn sources_sheet(layout: Layout, panel: SourcePanel<'_>) -> Div {
    let content_height = layout.height - CONTENT_Y;
    let positions = SourcePositions::new(
        layout,
        SheetContent {
            diagnostics: panel.diagnostics,
            hub: panel.hub.section,
            hub_failure: panel.hub.failure.is_some(),
            history_shared: panel.history_line.is_some(),
            follows: panel.follows,
        },
    );
    let scroll = positions.offset(content_height, panel.focus, panel.editing, panel.scroll);
    let header_subtitle = panel
        .feedback
        .unwrap_or("Source locations stay on this device. Only their status is shown here.");
    let configured = panel
        .status
        .map(|status| status.configuration().is_configured());
    let epg_configured = panel.status.map(|status| status.configuration().has_epg());
    let section = layout
        .rect(
            0.,
            -scroll,
            content_width(layout),
            positions.save + BUTTON_HEIGHT,
        )
        .child(
            layout
                .text(SAIRA_NOTICE, 28., 34., 700.)
                .child("Appearance"),
        )
        .child(
            action_frame(
                layout,
                layout.rect(0., BACKDROP_Y, content_width(layout), BUTTON_HEIGHT),
                panel.focus == SourceFocus::Backdrop,
            )
            .justify_between()
            .child(layout.text(SAIRA, 22., 30., 600.).child("Backdrop"))
            .child(
                layout
                    .text(SAIRA, 21., 30., 500.)
                    .child(match panel.backdrop {
                        sparrow_installed_catalog::GuideBackdrop::Flat => "‹  Flat  ›",
                        sparrow_installed_catalog::GuideBackdrop::NordicGradient => {
                            "‹  Nordic gradient  ›"
                        }
                        sparrow_installed_catalog::GuideBackdrop::ChannelTint => {
                            "‹  Channel tint  ›"
                        }
                        sparrow_installed_catalog::GuideBackdrop::AuroraDrift => {
                            "‹  Aurora drift  ›"
                        }
                    }),
            ),
        )
        .child(
            action_frame(
                layout,
                layout.rect(0., AMBIENT_Y, content_width(layout), BUTTON_HEIGHT),
                panel.focus == SourceFocus::Ambient,
            )
            .justify_between()
            .child(layout.text(SAIRA, 22., 30., 600.).child("Ambient light"))
            .child(layout.text(SAIRA, 21., 30., 500.).child(if panel.ambient {
                "‹  On  ›"
            } else {
                "‹  Off  ›"
            })),
        )
        .child(
            layout
                .rect(0., HISTORY_HEADING_Y, content_width(layout), 34.)
                .child(
                    layout
                        .text(SAIRA_NOTICE, 28., 34., 700.)
                        .child("Watch history"),
                ),
        )
        .child(
            action_frame(
                layout,
                layout.rect(0., HISTORY_ROW_Y, content_width(layout), BUTTON_HEIGHT),
                panel.focus == SourceFocus::ClearHistory,
            )
            .justify_start()
            .when(panel.clear_control == ClearHistoryControl::Armed, |row| {
                row.bg(rgb(ERROR)).text_color(rgb(ON_ICE))
            })
            .when(!panel.clear_control.enabled(), |row| row.opacity(0.55))
            .child(
                layout
                    .text(SAIRA, 22., 30., 600.)
                    .child(panel.clear_control.label()),
            ),
        )
        .children(positions.history_line.zip(panel.history_line).map(
            |([x, y, width, height], line)| {
                layout.rect(x, y, width, height).overflow_hidden().child(
                    layout
                        .text(SAIRA, NOTE_SIZE, NOTE_LINE, NOTE_WEIGHT)
                        .text_color(rgba(DIM))
                        .child(line)
                        .debug_selector(|| HISTORY_LINE_SELECTOR.to_owned()),
                )
            },
        ))
        .child(follows_section(layout, &panel, positions))
        .child(hub_section(layout, &panel, positions))
        .child(
            layout
                .rect(0., positions.update_heading, content_width(layout), 34.)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    layout
                        .text(SAIRA_NOTICE, 28., 34., 700.)
                        .child("App update"),
                )
                .when_some(panel.update.current_version.as_ref(), |row, version| {
                    row.child(
                        layout
                            .text(SAIRA, 19., 26., 500.)
                            .text_color(rgba(DIM))
                            .child(format!("Sparrow {version}")),
                    )
                }),
        )
        .child(
            action_frame(
                layout,
                layout.rect(
                    0.,
                    positions.update_row,
                    content_width(layout),
                    BUTTON_HEIGHT,
                ),
                panel.focus == SourceFocus::Update,
            )
            .justify_between()
            .when(!panel.update.enabled(), |row| row.opacity(0.55))
            .child(layout.text(SAIRA, 22., 30., 600.).child("Updates"))
            .child(
                layout.text(SAIRA, 21., 30., 500.).child(
                    panel
                        .update
                        .action_label()
                        .unwrap_or_else(|| "Unavailable".to_owned()),
                ),
            ),
        )
        .child(
            layout
                .rect(
                    0.,
                    positions.update_detail,
                    content_width(layout),
                    UPDATE_DETAIL_HEIGHT,
                )
                .overflow_hidden()
                .child(
                    layout
                        .text(SAIRA, 18., 22., 400.)
                        .text_color(match &panel.update.phase {
                            crate::UpdatePhase::Failed { .. } => rgb(ERROR),
                            _ if panel.update.shows_indicator() => rgb(ICE),
                            _ => rgba(DIM),
                        })
                        .child(panel.update.status_summary()),
                ),
        )
        .child(
            layout
                .rect(0., positions.status, content_width(layout), BUTTON_HEIGHT)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    layout
                        .text(SAIRA_NOTICE, 28., 34., 700.)
                        .child("Source status"),
                )
                .child(
                    action(
                        layout,
                        div(),
                        if panel.refreshing {
                            "Refresh in progress"
                        } else {
                            "Refresh sources"
                        },
                        panel.focus == SourceFocus::Refresh,
                    )
                    .when(configured != Some(true), |button| button.opacity(0.55)),
                ),
        )
        .child(status_card(
            layout,
            positions.card,
            "Channel source",
            SourceDetails::new(
                panel.status.map(CatalogStatus::m3u),
                configured,
                "Add an M3U source to load channels.",
            ),
        ))
        .child(status_card(
            layout,
            positions.guide_card,
            "Programme guide",
            SourceDetails::new(
                panel.status.and_then(CatalogStatus::epg),
                epg_configured,
                "An XMLTV source adds programme listings.",
            ),
        ))
        .child(source_diagnostics(layout, &panel, positions))
        .child(
            layout
                .rect(0., positions.settings, content_width(layout), 1.)
                .bg(rgba(FAINT)),
        )
        .child(
            layout
                .rect(0., positions.settings + 24., content_width(layout), 48.)
                .flex()
                .items_center()
                .child(layout.text(SAIRA_NOTICE, 28., 34., 700.).child(
                    if configured == Some(true) {
                        "Replace sources"
                    } else {
                        "Add your sources"
                    },
                )),
        )
        .child(
            layout
                .rect(0., positions.settings + 72., content_width(layout), 29.)
                .child(
                    layout
                        .text(SAIRA, 20., 28., 400.)
                        .text_color(rgba(DIM))
                        .child("Use an M3U source and, if you have one, an XMLTV guide."),
                ),
        )
        .child(source_field(
            layout,
            positions.m3u,
            ("Channel source (required)", "https://…/channels.m3u"),
            panel.has_m3u.then_some("Location entered"),
            panel.focus == SourceFocus::M3u,
            panel.editing && panel.focus == SourceFocus::M3u,
        ))
        .child(source_field(
            layout,
            positions.epg,
            ("Guide source (optional)", "https://…/guide.xml"),
            panel.has_epg.then_some("Location entered"),
            panel.focus == SourceFocus::Epg,
            panel.editing && panel.focus == SourceFocus::Epg,
        ))
        .child(
            layout
                .rect(0., positions.save, content_width(layout), BUTTON_HEIGHT)
                .flex()
                .child(action(
                    layout,
                    div(),
                    if panel.saving {
                        "Checking and saving"
                    } else if configured == Some(true) {
                        "Replace sources"
                    } else {
                        "Save sources"
                    },
                    panel.focus == SourceFocus::Save,
                )),
        );
    let sheet = layout
        .rect(left(layout), 0., width(layout), layout.height)
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .overflow_hidden()
        .child(
            layout
                .rect(PADDING, 30., width(layout) - 130., 48.)
                .child(layout.text(SAIRA_TITLE, 40., 42., 700.).child("Sources")),
        )
        .child(
            layout.rect(PADDING, 81., content_width(layout), 30.).child(
                layout
                    .text(SAIRA, 18., 25., 400.)
                    .text_color(if panel.feedback.is_some() {
                        rgb(ICE)
                    } else {
                        rgba(DIM)
                    })
                    .truncate()
                    .child(header_subtitle),
            ),
        )
        .child(close_button(
            layout,
            layout.rect(width(layout) - 78., 30., 48., 48.),
            panel.focus == SourceFocus::Close,
            CELL_ELAPSED,
        ))
        .child(
            layout
                .rect(PADDING, CONTENT_Y, content_width(layout), content_height)
                .overflow_hidden()
                .child(section),
        );
    div()
        .absolute()
        .inset_0()
        .bg(rgba(
            if matches!(panel.focus, SourceFocus::Backdrop | SourceFocus::Ambient) {
                0x05091040
            } else {
                0x050910b3
            },
        ))
        .child(sheet)
}

fn source_diagnostics(layout: Layout, panel: &SourcePanel<'_>, positions: SourcePositions) -> Div {
    let focused = panel.focus == SourceFocus::Diagnostics;
    let ink = rgb(if focused { ON_ICE } else { TEXT });
    div()
        .absolute()
        .inset_0()
        .child(
            layout
                .rect(
                    0.,
                    positions.diagnostics,
                    content_width(layout),
                    SUMMARY_HEIGHT,
                )
                .rounded(layout.px(8.))
                .bg(rgb(if focused { ICE } else { CELL }))
                .text_color(ink)
                .flex()
                .items_center()
                .justify_between()
                .px(layout.px(21.))
                .when(panel.status.is_none(), |summary| summary.opacity(0.55))
                .child(
                    layout
                        .text(SAIRA, 20., 28., 600.)
                        .child("Diagnostics you can copy"),
                )
                .child(layout.icon(
                    if panel.diagnostics.is_some() {
                        CHEVRON_UP
                    } else {
                        CHEVRON_DOWN
                    },
                    18.,
                    ink,
                )),
        )
        .when_some(panel.diagnostics, |section, text| {
            let text_focused = panel.focus == SourceFocus::DiagnosticText;
            let body = layout
                .rect(
                    0.,
                    positions.diagnostics_text,
                    content_width(layout),
                    positions.diagnostics_height,
                )
                .rounded(layout.px(8.))
                .bg(rgb(INK))
                .border(layout.px(if text_focused { 4. } else { 0. }))
                .border_color(rgb(ICE))
                .py(layout.px(if text_focused { 12. } else { 16. }))
                .px(layout.px(if text_focused { 17. } else { 21. }))
                .overflow_hidden()
                .children(text.lines().map(|line| {
                    layout
                        .text(SAIRA, 18., DIAGNOSTICS_LINE_HEIGHT, 400.)
                        .text_color(rgba(DIM))
                        .truncate()
                        .child(line.to_owned())
                }));
            section.child(body).child(
                layout
                    .rect(0., positions.copy, content_width(layout), BUTTON_HEIGHT)
                    .flex()
                    .child(
                        action_frame(layout, div(), panel.focus == SourceFocus::CopyDiagnostics)
                            .gap(layout.px(12.))
                            .child(layout.icon(
                                if panel.copied { CHECK } else { CLIPBOARD },
                                24.,
                                rgb(if panel.focus == SourceFocus::CopyDiagnostics {
                                    ON_ICE
                                } else {
                                    TEXT
                                }),
                            ))
                            .child(layout.text(SAIRA, 18., 24., 600.).child(panel.copy_label)),
                    ),
            )
        })
}

/// The debug selector of the box the Follows section's line is clipped to.
pub(crate) const FOLLOWS_LINE_SELECTOR: &str = "sources-FollowsLine";
/// The debug selector See Follows is painted under.
pub(crate) const SEE_FOLLOWS_SELECTOR: &str = "sources-SeeFollows";

fn follows_section(layout: Layout, panel: &SourcePanel<'_>, positions: SourcePositions) -> Div {
    let placed = positions.follows;
    let [x, y, width, height] = placed.line;
    div()
        .absolute()
        .inset_0()
        .child(
            layout
                .rect(0., placed.heading, content_width(layout), 34.)
                .child(layout.text(SAIRA_NOTICE, 28., 34., 700.).child("Follows")),
        )
        .child(
            layout
                .rect(x, y, width, height)
                .overflow_hidden()
                .debug_selector(|| FOLLOWS_LINE_SELECTOR.to_owned())
                .child(
                    layout
                        .text(SAIRA, NOTE_SIZE, NOTE_LINE, NOTE_WEIGHT)
                        .text_color(rgba(DIM))
                        .child(panel.follows.line()),
                ),
        )
        .children(placed.button.map(|[x, y, width, height]| {
            action(
                layout,
                layout.rect(x, y, width, height),
                "See Follows",
                panel.focus == SourceFocus::SeeFollows,
            )
            .when(!panel.follows.opens(), |button| button.opacity(0.55))
            .debug_selector(|| SEE_FOLLOWS_SELECTOR.to_owned())
        }))
}

/// Names a Hub control's element, so tests can find where it was painted.
/// The debug selector a Hub control is painted under.
pub(crate) const fn hub_selector(control: SourceFocus) -> &'static str {
    match control {
        SourceFocus::HubSetUp => "sources-HubSetUp",
        SourceFocus::HubTest => "sources-HubTest",
        SourceFocus::HubRemove => "sources-HubRemove",
        SourceFocus::HubShare => "sources-HubShare",
        SourceFocus::HubAddress => "sources-HubAddress",
        SourceFocus::HubToken => "sources-HubToken",
        SourceFocus::HubSave => "sources-HubSave",
        _ => "sources-other",
    }
}

/// The debug selector the text of why a Hub Save failed is painted under.
pub(crate) const HUB_FAILURE_SELECTOR: &str = "sources-HubFailure";
/// The debug selector of the box the line under Share watch history is
/// clipped to.
pub(crate) const SHARE_LINE_SELECTOR: &str = "sources-HubShareLine";
/// The debug selector Clear's line is painted under.
pub(crate) const HISTORY_LINE_SELECTOR: &str = "sources-HistoryLine";

fn hub_section(layout: Layout, panel: &SourcePanel<'_>, positions: SourcePositions) -> Div {
    let hub = &panel.hub;
    let place = |control: SourceFocus| {
        positions
            .hub
            .control(control)
            .map(|[x, y, width, height]| layout.rect(x, y, width, height))
    };
    let focused = |control| panel.focus == control;
    let editing = |control| panel.editing && panel.focus == control;
    let button = |control, label| {
        place(control).map(|bounds| {
            action(layout, bounds, label, focused(control))
                .debug_selector(move || hub_selector(control).to_owned())
        })
    };
    div()
        .absolute()
        .inset_0()
        .child(
            layout
                .rect(0., positions.hub.heading, content_width(layout), 34.)
                .child(
                    layout
                        .text(SAIRA_NOTICE, 28., 34., 700.)
                        .child("Hub (optional)"),
                ),
        )
        .child(
            layout
                .rect(
                    0.,
                    positions.hub.status,
                    content_width(layout),
                    HUB_STATUS_HEIGHT,
                )
                .overflow_hidden()
                .child(
                    layout
                        .text(SAIRA, NOTE_SIZE, NOTE_LINE, NOTE_WEIGHT)
                        .text_color(if hub.failed { rgb(ERROR) } else { rgba(DIM) })
                        .child(hub.status.clone()),
                ),
        )
        .children(button(SourceFocus::HubSetUp, "Set up a Hub"))
        .children(button(SourceFocus::HubTest, "Test connection"))
        .children(place(SourceFocus::HubRemove).map(|bounds| {
            action(
                layout,
                bounds,
                if hub.remove_armed {
                    "Press again to remove"
                } else {
                    "Remove Hub"
                },
                focused(SourceFocus::HubRemove),
            )
            .when(hub.remove_armed, |row| {
                row.bg(rgb(ERROR)).text_color(rgb(ON_ICE))
            })
            .debug_selector(|| hub_selector(SourceFocus::HubRemove).to_owned())
        }))
        .children(place(SourceFocus::HubShare).map(|bounds| {
            action_frame(layout, bounds, focused(SourceFocus::HubShare))
                .justify_between()
                .child(
                    layout
                        .text(SAIRA, 18., 24., 600.)
                        .child("Share watch history"),
                )
                .child(layout.text(SAIRA, 18., 24., 500.).child(if hub.sharing {
                    "On"
                } else {
                    "Off"
                }))
                .debug_selector(|| hub_selector(SourceFocus::HubShare).to_owned())
        }))
        .children(positions.hub.share_line.map(|[x, y, width, height]| {
            let ShareLine { text: line, failed } = &hub.share_line;
            // The selector is on the box the line is clipped to: what of it
            // can show. Whether the text fits the box is `assert_lines_fit`'s,
            // in the shipped fonts.
            layout
                .rect(x, y, width, height)
                .overflow_hidden()
                .debug_selector(|| SHARE_LINE_SELECTOR.to_owned())
                .child(
                    layout
                        .text(SAIRA, NOTE_SIZE, NOTE_LINE, NOTE_WEIGHT)
                        .text_color(if *failed { rgb(ERROR) } else { rgba(DIM) })
                        .child(line.clone()),
                )
        }))
        .children(
            positions
                .hub
                .control(SourceFocus::HubAddress)
                .map(|[_, y, _, _]| {
                    let placeholder = hub
                        .saved_origin
                        .clone()
                        .unwrap_or_else(|| "https://…".to_owned());
                    source_field(
                        layout,
                        y + FIELD_LABEL_HEIGHT,
                        ("Hub address", placeholder),
                        hub.has_address.then_some("Address entered"),
                        focused(SourceFocus::HubAddress),
                        editing(SourceFocus::HubAddress),
                    )
                    .debug_selector(|| hub_selector(SourceFocus::HubAddress).to_owned())
                }),
        )
        .children(
            positions
                .hub
                .control(SourceFocus::HubToken)
                .map(|[_, y, _, _]| {
                    let (label, placeholder) = if hub.section == HubSection::Saved {
                        ("Device token (enter again to change)", "Saved, not shown")
                    } else {
                        ("Device token", "From the Hub’s setup")
                    };
                    source_field(
                        layout,
                        y + FIELD_LABEL_HEIGHT,
                        (label, placeholder),
                        hub.has_token.then_some("Token entered"),
                        focused(SourceFocus::HubToken),
                        editing(SourceFocus::HubToken),
                    )
                    .debug_selector(|| hub_selector(SourceFocus::HubToken).to_owned())
                }),
        )
        .children(
            positions
                .hub
                .failure
                .zip(hub.failure)
                .map(|([x, y, width, height], line)| {
                    layout.rect(x, y, width, height).overflow_hidden().child(
                        layout
                            .text(SAIRA, NOTE_SIZE, NOTE_LINE, NOTE_WEIGHT)
                            .text_color(rgb(ERROR))
                            .child(line)
                            .debug_selector(|| HUB_FAILURE_SELECTOR.to_owned()),
                    )
                }),
        )
        .children(button(
            SourceFocus::HubSave,
            if hub.saving {
                "Checking the Hub…"
            } else {
                "Save and test"
            },
        ))
}

fn action(layout: Layout, bounds: Div, label: &'static str, focused: bool) -> Div {
    action_frame(layout, bounds, focused).child(layout.text(SAIRA, 18., 24., 600.).child(label))
}

fn action_frame(layout: Layout, bounds: Div, focused: bool) -> Div {
    bounds
        .h(layout.px(BUTTON_HEIGHT))
        .px(layout.px(22.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(if focused { ICE } else { CELL_ELAPSED }))
        .text_color(rgb(if focused { ON_ICE } else { TEXT }))
}

/// `entered` says what the field holds without showing it.
fn source_field(
    layout: Layout,
    top: f32,
    (label, placeholder): (&'static str, impl Into<SharedString>),
    entered: Option<&'static str>,
    focused: bool,
    editing: bool,
) -> Div {
    layout
        .rect(
            0.,
            top - FIELD_LABEL_HEIGHT,
            content_width(layout),
            FIELD_HEIGHT + FIELD_LABEL_HEIGHT,
        )
        .child(layout.text(SAIRA, 18., 24., 600.).child(label))
        .child(
            layout
                .rect(0., FIELD_LABEL_HEIGHT, content_width(layout), FIELD_HEIGHT)
                .rounded_full()
                .bg(rgb(INK))
                .border(layout.px(if focused { FOCUSED_FIELD_BORDER } else { 2. }))
                .border_color(if focused { rgb(ICE) } else { rgba(FAINT) })
                .flex()
                .items_center()
                .px(layout.px(FIELD_PADDING))
                .when(!editing, |field| {
                    field.child(
                        layout
                            .text(SAIRA, 21., 28., 400.)
                            .text_color(if entered.is_some() {
                                rgb(TEXT)
                            } else {
                                rgba(MUTE)
                            })
                            .truncate()
                            .child(entered.map_or_else(|| placeholder.into(), SharedString::from)),
                    )
                }),
        )
}

fn status_card(layout: Layout, top: f32, title: &'static str, details: SourceDetails<'_>) -> Div {
    let SourceDetails {
        label,
        dot,
        detail,
        checked,
        next,
        failure,
    } = details;
    let telemetry = match (checked, next) {
        (Some((label, checked)), Some(next)) => Some(format!(
            "{label} {} · Next attempt {}",
            local_time(checked),
            local_time(next)
        )),
        (Some((label, checked)), None) => Some(format!("{label} {}", local_time(checked))),
        (None, Some(next)) => Some(format!("Next attempt {}", local_time(next))),
        (None, None) => None,
    };
    layout
        .rect(0., top, content_width(layout), CARD_HEIGHT)
        .rounded(layout.px(8.))
        .bg(rgb(CELL))
        .px(layout.px(21.))
        .py(layout.px(12.))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(layout.text(SAIRA_NOTICE, 24., 30., 700.).child(title))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(layout.px(9.))
                        .child(div().size(layout.px(8.)).rounded_full().bg(rgba(dot)))
                        .child(layout.text(SAIRA, 18., 25., 600.).child(label)),
                ),
        )
        .when_some(detail, |card, detail| {
            card.child(
                layout
                    .text(SAIRA, 20., 26., 400.)
                    .text_color(rgba(DIM))
                    .child(detail),
            )
        })
        .when_some(telemetry, |card, telemetry| {
            card.child(
                layout
                    .text(SAIRA, 19., 25., 400.)
                    .text_color(rgba(DIM))
                    .child(telemetry),
            )
        })
        .when_some(failure, |card, failure| {
            card.child(
                layout
                    .text(SAIRA, 19., 25., 600.)
                    .text_color(rgb(ERROR))
                    .truncate()
                    .child(failure_detail(failure)),
            )
        })
}

fn local_time(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%b %-d, %H:%M").to_string()
}

fn failure_detail(failure: &SafeFailure) -> String {
    match failure {
        SafeFailure::SourceAccess { reason, .. } => reason.to_string(),
        SafeFailure::SourceRead { reason, .. } => reason.to_string(),
        SafeFailure::Snapshot { reason, .. } => reason.to_string(),
        failure => failure.to_string(),
    }
}

struct SourceDetails<'a> {
    label: &'static str,
    dot: u32,
    detail: Option<&'static str>,
    checked: Option<(&'static str, DateTime<Utc>)>,
    next: Option<DateTime<Utc>>,
    failure: Option<&'a SafeFailure>,
}

impl<'a> SourceDetails<'a> {
    fn new(state: Option<&'a SourceState>, configured: Option<bool>, setup: &'static str) -> Self {
        if configured == Some(false) {
            return Self::label("Not set up", FAINT, Some(setup));
        }
        match state {
            None => Self::label("Checking", DIM, None),
            Some(SourceState::Fresh { validated_at }) => Self {
                checked: Some(("Checked", *validated_at)),
                ..Self::label("Fresh", 0x8ed9a1ff, None)
            },
            Some(SourceState::Stale {
                validated_at,
                next_attempt_at,
            }) => Self {
                checked: Some(("Last checked", *validated_at)),
                next: *next_attempt_at,
                ..Self::label("Stale, showing the saved copy", 0xffc76aff, None)
            },
            Some(SourceState::Refreshing {
                validated_at,
                started_at,
            }) => Self {
                checked: Some(("Started", *started_at)),
                ..if validated_at.is_some() {
                    Self::label("Refreshing, showing the saved copy", DIM, None)
                } else {
                    Self::label(
                        "Refreshing",
                        DIM,
                        Some("Sparrow is loading this source for the first time."),
                    )
                }
            },
            Some(SourceState::Deferred {
                validated_at,
                deferred_at,
            }) => Self {
                checked: Some(("Waiting since", *deferred_at)),
                ..if validated_at.is_some() {
                    Self::label("Waiting, showing the saved copy", DIM, None)
                } else {
                    Self::label(
                        "Waiting",
                        DIM,
                        Some("Refresh starts when Sparrow is free to run it."),
                    )
                }
            },
            Some(SourceState::Failed {
                validated_at,
                next_attempt_at,
                failure,
            }) => Self {
                checked: validated_at.map(|at| ("Last checked", at)),
                next: Some(*next_attempt_at),
                failure: Some(failure),
                ..if validated_at.is_some() {
                    Self::label("Failed, showing the saved copy", ERROR << 8 | 0xff, None)
                } else {
                    Self::label("Failed", ERROR << 8 | 0xff, None)
                }
            },
            Some(SourceState::Unavailable { failure }) => Self {
                failure: failure.as_ref(),
                ..Self::label(
                    "Unavailable",
                    ERROR << 8 | 0xff,
                    Some("This source has not loaded yet."),
                )
            },
        }
    }

    fn label(label: &'static str, dot: u32, detail: Option<&'static str>) -> Self {
        Self {
            label,
            dot,
            detail,
            checked: None,
            next: None,
            failure: None,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gpui::{px, size};

    use super::*;
    use crate::{
        FormFactor, Insets,
        guide_view::{PocketMode, Profile},
    };

    const NO_HUB: SheetContent<'static> = SheetContent {
        diagnostics: None,
        hub: HubSection::Loading,
        hub_failure: false,
        history_shared: false,
        follows: FollowsSection::Loading,
    };

    /// Every state of the Follows section, with the longest counts the
    /// list's bound allows.
    /// Every state of the Follows section with no Hub saved, with the
    /// longest counts the list's bound allows.
    const FOLLOWS_SECTIONS: [FollowsSection; 7] = [
        FollowsSection::Loading,
        FollowsSection::Off,
        ready(0, 0, None),
        ready(1, 0, None),
        ready(0, 1, None),
        ready(1, 2, None),
        ready(250, 250, None),
    ];

    const HUB_LINES: [FollowsHubLine; 5] = [
        FollowsHubLine::Unsafe,
        FollowsHubLine::Unread,
        FollowsHubLine::Over,
        FollowsHubLine::Synced,
        FollowsHubLine::Waiting,
    ];

    const fn ready(teams: usize, titles: usize, hub: Option<FollowsHubLine>) -> FollowsSection {
        FollowsSection::Ready { teams, titles, hub }
    }

    /// Every line the section says: each state with no Hub, and the
    /// longest counts with each sentence a saved Hub adds.
    fn every_follows_section() -> Vec<FollowsSection> {
        (FOLLOWS_SECTIONS.into_iter())
            .chain(HUB_LINES.map(|line| ready(250, 250, Some(line))))
            .collect()
    }

    #[test]
    fn the_follows_line_counts_teams_and_titles() {
        let lines = FOLLOWS_SECTIONS.map(FollowsSection::line);
        assert_eq!(
            lines,
            [
                "Reading Follows…",
                "Follows couldn’t be read, so they are off. Nothing was erased.",
                "Nothing followed yet.",
                "1 team followed.",
                "1 title followed.",
                "1 team and 2 titles followed.",
                "250 teams and 250 titles followed.",
            ]
        );
        assert_eq!(ready(3, 0, None).line(), "3 teams followed.");
    }

    /// With a Hub saved a second sentence always follows the counts, with
    /// nothing followed too.
    #[test]
    fn a_saved_hub_adds_a_sentence_to_the_follows_line() {
        assert_eq!(
            HUB_LINES.map(|line| ready(1, 0, Some(line)).line()),
            [
                "1 team followed. This device couldn’t save Follows safely, so they aren’t synced.",
                "1 team followed. This device couldn’t read all Follows from your Hub.",
                "1 team followed. Your Hub holds more Follows than this device keeps.",
                "1 team followed. Synced with your Hub.",
                "1 team followed. Waiting to sync with your Hub.",
            ]
        );
        assert_eq!(
            ready(0, 0, Some(FollowsHubLine::Synced)).line(),
            "Nothing followed yet. Synced with your Hub."
        );
    }

    /// The first sentence that holds wins: a write this device could not
    /// keep safely, then items it could not read, then a list too long,
    /// then synced with nothing waiting.
    #[test]
    fn the_first_sentence_that_holds_wins() {
        let first = FollowsHubLine::first;
        assert_eq!(first([true; 4]), FollowsHubLine::Unsafe);
        assert_eq!(first([false, true, true, true]), FollowsHubLine::Unread);
        assert_eq!(first([false, false, true, true]), FollowsHubLine::Over);
        assert_eq!(first([false, false, false, true]), FollowsHubLine::Synced);
        assert_eq!(first([false; 4]), FollowsHubLine::Waiting);
        // Before any round, and with a change not yet taken by the Hub.
        let none = sparrow_hub_client::FollowsSync::default();
        assert_eq!(FollowsHubLine::of(none, 0), FollowsHubLine::Waiting);
    }

    /// See Follows sits under the line and takes presses only once Follows
    /// were read; with Follows off there is no button and no gap for one,
    /// and the Hub section moves up by as much.
    #[test]
    fn see_follows_is_placed_only_when_there_is_something_to_open() {
        let profile = Profile::select(FormFactor::Desktop, (1280., 720.), None);
        let window = Layout::placed(
            profile,
            size(px(1280.), px(720.)),
            Insets::default(),
            PocketMode::Guide,
        );
        let sheet = window.region(window.m.sheet);
        let content = |follows| SheetContent { follows, ..NO_HUB };
        let ready = ready(1, 0, None);
        let hit = |follows, y: f32| {
            source_sheet_hit(
                sheet,
                content(follows),
                (true, true),
                (SourceFocus::Close, false),
                Some(0.),
                [left(sheet) + PADDING + 10., CONTENT_Y + y],
            )
        };
        let placed = SourcePositions::new(sheet, content(ready));
        let [_, button, _, _] = placed.follows.button.expect("a button");
        assert_eq!(hit(ready, button + 10.), Some(SourceFocus::SeeFollows));
        assert_eq!(hit(FollowsSection::Loading, button + 10.), None, "dimmed");

        let off = SourcePositions::new(sheet, content(FollowsSection::Off));
        assert!(off.follows.button.is_none());
        let [_, line, _, height] = off.follows.line;
        assert_eq!(off.follows.bottom, line + height, "no gap for a button");
        assert!(off.hub.heading < placed.hub.heading);
    }

    #[test]
    fn a_press_on_the_fixed_header_hits_nothing_whatever_scrolled_under_it() {
        let profile = Profile::select(FormFactor::Desktop, (960., 540.), None);
        let window = Layout::placed(
            profile,
            size(px(960.), px(540.)),
            Insets::default(),
            PocketMode::Guide,
        );
        let sheet = window.region(window.m.sheet);
        let x = left(sheet) + PADDING + 10.;
        let hit = |y: f32, scroll: f32| {
            source_sheet_hit(
                sheet,
                NO_HUB,
                (true, true),
                (SourceFocus::Close, false),
                Some(scroll),
                [x, y],
            )
        };
        assert_eq!(
            hit(CONTENT_Y + HISTORY_ROW_Y + 10., 0.),
            Some(SourceFocus::ClearHistory)
        );
        // Scrolled so the control lies under the header, above the clip.
        let scroll = 250.;
        assert!(CONTENT_Y + HISTORY_ROW_Y - scroll < 90.);
        assert!((78..CONTENT_Y as u32).all(|y| hit(y as f32, scroll).is_none()));
    }

    #[test]
    fn a_press_below_a_short_sheet_hits_nothing_scrolled_down_there() {
        let insets = Insets {
            top: 24.,
            bottom: 20.,
            ..Insets::default()
        };
        let profile = Profile::select(FormFactor::Handheld, (600., 240.), None);
        let window = Layout::placed(profile, size(px(600.), px(240.)), insets, PocketMode::Guide);
        let sheet = window.region(window.m.sheet);
        let x = left(sheet) + PADDING + 10.;
        // The control straddles the bottom edge: its upper half shows.
        let scroll = CONTENT_Y + HISTORY_ROW_Y + BUTTON_HEIGHT / 2. - sheet.height;
        let hit = |y: f32| {
            source_sheet_hit(
                sheet,
                NO_HUB,
                (true, true),
                (SourceFocus::Close, false),
                Some(scroll),
                [x, y],
            )
        };
        assert_eq!(hit(sheet.height - 5.), Some(SourceFocus::ClearHistory));
        assert_eq!(hit(sheet.height + 5.), None);
    }

    /// Asserts each of `share` fits the line under Share watch history, and
    /// each of `history` the line under Clear, and every line the Follows
    /// section says fits its own, wrapped in the shipped fonts on a TV, a
    /// desktop, phones down to the narrowest, a short landscape phone and a
    /// tablet.
    #[cfg(target_os = "linux")]
    pub(crate) fn assert_lines_fit(share: &[&str], history: &[&str]) {
        let sizes = [
            (FormFactor::Television, (1920., 1080.)),
            (FormFactor::Desktop, (1280., 720.)),
            (FormFactor::Desktop, (876., 496.)),
            (FormFactor::Handheld, (412., 915.)),
            (FormFactor::Handheld, (360., 800.)),
            (FormFactor::Handheld, (320., 640.)),
            (FormFactor::Handheld, (915., 412.)),
            (FormFactor::Handheld, (800., 1280.)),
        ];
        crate::guide_view::setup::tests::with_shipped_fonts(|window| {
            for (form_factor, (width, height)) in sizes {
                let profile = Profile::select(form_factor, (width, height), None);
                let window_layout = Layout::placed(
                    profile,
                    size(px(width), px(height)),
                    Insets::default(),
                    PocketMode::Guide,
                );
                let layout = window_layout.region(window_layout.m.sheet);
                // Where the sheet places the two lines, with both shown.
                let positions = SourcePositions::new(
                    layout,
                    SheetContent {
                        diagnostics: None,
                        hub: HubSection::Saved,
                        hub_failure: false,
                        history_shared: true,
                        follows: FollowsSection::Loading,
                    },
                );
                let lines = |text: &str, width: f32| {
                    let mut font = gpui::font(SAIRA);
                    font.weight = gpui::FontWeight(NOTE_WEIGHT);
                    let wrapped = window
                        .text_system()
                        .shape_text(
                            text.to_owned().into(),
                            layout.px(NOTE_SIZE),
                            &[gpui::TextRun {
                                font,
                                len: text.len(),
                                ..gpui::TextRun::default()
                            }],
                            Some(layout.px(width)),
                            None,
                        )
                        .unwrap();
                    wrapped
                        .iter()
                        .map(|line| line.wrap_boundaries.len() + 1)
                        .sum::<usize>()
                };
                let follows = every_follows_section().into_iter().map(|section| {
                    let [_, _, width, room] = FollowsPlacement::new(0., section, layout).line;
                    (vec![section.line()], [0., 0., width, room])
                });
                let placed = [
                    (share.iter().map(|&text| text.to_owned()).collect(), {
                        positions.hub.share_line.expect("placed")
                    }),
                    (history.iter().map(|&text| text.to_owned()).collect(), {
                        positions.history_line.expect("placed")
                    }),
                ];
                for (texts, [_, _, width, room]) in placed.into_iter().chain(follows) {
                    for text in texts {
                        let drawn = lines(&text, width) as f32 * NOTE_LINE;
                        assert!(
                            drawn <= room,
                            "{form_factor:?} {width}x{height}: {drawn} > {room} for {text}"
                        );
                    }
                }
            }
        });
    }
}
