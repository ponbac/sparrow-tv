use super::*;
use crate::guide_surface::{
    DiagnosticCopy,
    follows_list::FollowsSection,
    hub_flow::{self, HubField, HubSection},
    source_flow::{ClearHistoryControl, EditField, Sheet, SourceFocus},
};
use chrono::{DateTime, Local, Utc};
use rune::{Color, Tx, el};
use sparrow_core::{CatalogStatus, SafeFailure, SourceState};
use sparrow_guide_session::UpdatePhase;
use sparrow_guide_session::icons::CHECK;
use sparrow_hub_client::{HubState, HubStatus};
use sparrow_installed_catalog::GuideBackdrop;
use sparrow_tv_guide::setup::SetupField;
fn copy_icon(copied: bool) -> &'static rune::Pixels {
    use std::sync::LazyLock;
    static CHECK_ICON: LazyLock<rune::Pixels> = LazyLock::new(|| icons::mask(CHECK, 96));
    if copied {
        &CHECK_ICON
    } else {
        &playback::CLIPBOARD
    }
}

pub(crate) const PADDING: f32 = 30.;
const CONTENT_Y: f32 = 116.;
const BUTTON_HEIGHT: f32 = 48.;
const BACKDROP_Y: f32 = 42.;
const AMBIENT_Y: f32 = BACKDROP_Y + BUTTON_HEIGHT + 6.;
const HISTORY_HEADING_Y: f32 = AMBIENT_Y + BUTTON_HEIGHT + 18.;
const HISTORY_ROW_Y: f32 = HISTORY_HEADING_Y + 38.;
/// A control and the line under it that says what it does.
const CONTROL_LINE_GAP: f32 = 6.;
/// Four lines, which the longest takes on a narrow tablet and on the smallest
/// desktop. The line's height does not follow its text, so what is below stays
/// in place whatever it says.
pub(crate) const CONTROL_LINE_HEIGHT: f32 = 104.;
/// The space around the Hub section, whose height depends on what it shows.
const SECTION_GAP: f32 = 18.;
/// Where the Follows and the Hub section say how they stand, under their
/// headings.
const STATUS_LINE_Y: f32 = 38.;
/// Two lines, so the controls stay in place whatever the status says.
const STATUS_HEIGHT: f32 = 52.;
/// Three lines: why Follows are off, or the longest counts with how they stand
/// with the Hub.
const FOLLOWS_LONG_HEIGHT: f32 = 78.;
const STATUS_GAP: f32 = 6.;
const HUB_CONTROLS_Y: f32 = STATUS_LINE_Y + STATUS_HEIGHT + STATUS_GAP;
/// Test connection and Remove Hub share a row when each gets this width. A
/// narrower sheet, such as a small phone's, stacks them.
const PAIRED_BUTTON_MIN_WIDTH: f32 = 260.;
const BUTTON_GAP: f32 = 12.;
const STACKED_GAP: f32 = 6.;
/// From here on, below the Hub section.
const UPDATE_HEADING_Y: f32 = 0.;
const UPDATE_ROW_Y: f32 = UPDATE_HEADING_Y + 38.;
const UPDATE_DETAIL_Y: f32 = UPDATE_ROW_Y + BUTTON_HEIGHT + 6.;
const UPDATE_DETAIL_HEIGHT: f32 = 46.;
const STATUS_Y: f32 = UPDATE_DETAIL_Y + UPDATE_DETAIL_HEIGHT + 14.;
const CARD_Y: f32 = STATUS_Y + BUTTON_HEIGHT + 12.;
const CARD_HEIGHT: f32 = 112.;
const GUIDE_CARD_Y: f32 = CARD_Y + CARD_HEIGHT + 4.;
const DIAGNOSTICS_Y: f32 = GUIDE_CARD_Y + CARD_HEIGHT + 4.;
const SUMMARY_HEIGHT: f32 = 60.;
const DIAGNOSTICS_TEXT_Y: f32 = DIAGNOSTICS_Y + SUMMARY_HEIGHT + 12.;
const DIAGNOSTICS_LINE_HEIGHT: f32 = 27.;
const FIELD_HEIGHT: f32 = 56.;
const FIELD_LABEL_HEIGHT: f32 = 30.;
const FIELD_PADDING: f32 = 19.;
const FOCUSED_FIELD_BORDER: f32 = 3.;

#[derive(Clone, Copy)]
struct SourcePositions {
    diagnostics_height: f32,
    copy: f32,
    settings: f32,
    m3u: f32,
    epg: f32,
    save: f32,
}

impl SourcePositions {
    fn new(diagnostics: Option<&str>) -> Self {
        let diagnostics_height = diagnostics.map_or(0., |text| {
            text.lines().count() as f32 * DIAGNOSTICS_LINE_HEIGHT + 32.
        });
        let copy = DIAGNOSTICS_TEXT_Y + diagnostics_height + 12.;
        let settings = if diagnostics.is_some() {
            copy + BUTTON_HEIGHT + 28.
        } else {
            DIAGNOSTICS_Y + SUMMARY_HEIGHT + 28.
        };
        let m3u = settings + 138.;
        let epg = m3u + 100.;
        let save = epg + FIELD_HEIGHT + 16.;
        Self {
            diagnostics_height,
            copy,
            settings,
            m3u,
            epg,
            save,
        }
    }
}
/// Where Watch history ends. While it is shared, Clear has a line under it.
const fn history_bottom(shared: bool) -> f32 {
    let line = if shared {
        CONTROL_LINE_GAP + CONTROL_LINE_HEIGHT
    } else {
        0.
    };
    HISTORY_ROW_Y + BUTTON_HEIGHT + line
}
pub(crate) const fn follows_line_height(section: FollowsSection) -> f32 {
    match section {
        FollowsSection::Off | FollowsSection::Ready { hub: Some(_), .. } => FOLLOWS_LONG_HEIGHT,
        FollowsSection::Loading | FollowsSection::Ready { hub: None, .. } => STATUS_HEIGHT,
    }
}
const fn follows_height(section: FollowsSection) -> f32 {
    let button = match section {
        FollowsSection::Off => 0.,
        _ => STATUS_GAP + BUTTON_HEIGHT,
    };
    STATUS_LINE_Y + follows_line_height(section) + button
}
impl Layout {
    /// The top and bottom of a control that confirms, Clear watch history or
    /// Remove Hub, in the sheet's contents, in logical pixels. `shared` says
    /// whether Watch History is shared with the Hub.
    pub(crate) fn confirming_row(
        self,
        control: SourceFocus,
        shared: bool,
        follows: FollowsSection,
    ) -> [f32; 2] {
        let follows = history_bottom(shared) + SECTION_GAP + follows_height(follows);
        let hub = follows + SECTION_GAP + HUB_CONTROLS_Y;
        let top = match control {
            SourceFocus::HubRemove if self.hub_actions_paired() => hub,
            SourceFocus::HubRemove => hub + BUTTON_HEIGHT + STACKED_GAP,
            _ => HISTORY_ROW_Y,
        };
        [top, top + BUTTON_HEIGHT].map(|y| self.px(y))
    }
    /// Whether Test connection and Remove Hub share a row.
    pub(crate) fn hub_actions_paired(self) -> bool {
        let width = self.region(self.m.sheet).sheet_width() - 2. * PADDING;
        width >= 2. * PAIRED_BUTTON_MIN_WIDTH + BUTTON_GAP
    }
}
/// A control as Rune tells elements apart. One that acts on the saved Hub is
/// told apart by what it is drawn for, so a press that began on one Hub, or on
/// sharing Off, never ends on the next. Remove needs none of it: what replaces
/// the Hub ends its confirmation.
pub(crate) fn control_key(focus: SourceFocus, hub: &HubState) -> String {
    match focus {
        SourceFocus::HubTest => format!("sources-HubTest-{:?}", hub.revision()),
        SourceFocus::HubShare => {
            let sharing = hub.sharing().is_some();
            format!("sources-HubShare-{:?}-{sharing}", hub.revision())
        }
        _ => format!("sources-{focus:?}"),
    }
}
fn target(button: El, focus: SourceFocus) -> El {
    keyed_target(button, focus, format!("sources-{focus:?}"))
}
fn keyed_target(button: El, focus: SourceFocus, key: String) -> El {
    button
        .key(key)
        .role("button")
        .control_hover()
        .pressable()
        .on_press(move |s: &mut Guide, tx: &mut Tx| {
            s.source_action(focus, false, tx);
        })
}
fn ink(focused: bool) -> Color {
    Color::srgb(if focused { ON_ACCENT } else { TEXT })
}

fn pill(l: Layout, sheet: &Sheet, focus: SourceFocus, button: El) -> El {
    button
        .h(l.px(BUTTON_HEIGHT))
        .px(l.px(22.))
        .center_y()
        .justify_between()
        .radius(l.px(24.))
        .fill(Color::srgb(if sheet.focus == focus {
            ACCENT
        } else {
            CELL_ELAPSED
        }))
}

fn action(l: Layout, sheet: &Sheet, focus: SourceFocus, label: &'static str) -> El {
    pill(l, sheet, focus, el()).child(
        l.text(label, SAIRA, 18., 24., 600.)
            .color(ink(sheet.focus == focus)),
    )
}

pub(super) fn render(s: &Guide, sheet: &Sheet, keyboard: f32) -> El {
    use SourceFocus::*;
    let l = s.layout.region(s.layout.m.sheet);
    let width = l.sheet_width();
    let w = width - 2. * PADDING;
    let h = (l.height - CONTENT_Y - keyboard).max(BUTTON_HEIGHT);
    let status = s.status.as_deref();
    let configured = status.map(|c| c.configuration().is_configured());
    let p = SourcePositions::new(sheet.diagnostics.as_deref());
    let heading = |label| l.text(label, SAIRA_NOTICE, 28., 34., 700.);
    let setting = |focus, y, title, value: String| {
        let color = ink(sheet.focus == focus);
        let button = pill(l, sheet, focus, l.rect(0., y, w, BUTTON_HEIGHT))
            .child(l.text(title, SAIRA, 22., 30., 600.).color(color))
            .child(l.text(value, SAIRA, 21., 30., 500.).color(color).truncate());
        if focus == Update && !s.update.enabled() {
            button.opacity(0.55)
        } else {
            target(button, focus)
        }
    };
    let mut app = l
        .rect(0., UPDATE_HEADING_Y, w, 34.)
        .center_y()
        .justify_between()
        .child(heading("App update"));
    if let Some(version) = &s.update.current_version {
        app = app.child(
            l.text(format!("Zippa {version}"), SAIRA, 19., 26., 500.)
                .color(Color::srgba(DIM)),
        );
    }
    let summary_color = match &s.update.phase {
        UpdatePhase::Failed { .. } => Color::srgb(ERROR),
        _ if s.update.shows_indicator() => Color::srgb(ACCENT),
        _ => Color::srgba(DIM),
    };
    let refresh = action(
        l,
        sheet,
        Refresh,
        if sheet.refreshing {
            "Refresh in progress"
        } else {
            "Refresh sources"
        },
    );
    let refresh = if configured == Some(true) {
        target(refresh, Refresh)
    } else {
        refresh.opacity(0.55)
    };
    let shared = hub_flow::clear_line(&s.hub);
    let top = el()
        .size(l.px(w), l.px(history_bottom(shared.is_some())))
        .child(heading("Appearance"))
        .child(setting(
            Backdrop,
            BACKDROP_Y,
            "Backdrop",
            match s.backdrop() {
                GuideBackdrop::Flat => "‹  Flat  ›",
                GuideBackdrop::NordicGradient => "‹  Soft Iris  ›",
                GuideBackdrop::ChannelTint => "‹  Channel tint  ›",
                GuideBackdrop::AuroraDrift => "‹  Aurora drift  ›",
            }
            .into(),
        ))
        .child(setting(
            Ambient,
            AMBIENT_Y,
            "Ambient light",
            if s.ambient_light() {
                "‹  On  ›"
            } else {
                "‹  Off  ›"
            }
            .into(),
        ))
        .child(
            l.rect(0., HISTORY_HEADING_Y, w, 34.)
                .center_y()
                .child(heading("Watch history")),
        )
        .child(
            rune::col()
                .absolute(0., l.px(HISTORY_ROW_Y))
                .w(l.px(w))
                .key("reveal-ClearHistory")
                .child(clear_history(l, w, sheet, s.clear_history_control()))
                .children(shared.map(|line| control_line(l, w, (line.to_owned(), false)))),
        );
    let mut below = el()
        .size(l.px(w), l.px(p.save + BUTTON_HEIGHT + 12.))
        .child(app)
        .child(setting(
            Update,
            UPDATE_ROW_Y,
            "Updates",
            s.update
                .action_label()
                .unwrap_or_else(|| "Unavailable".into()),
        ))
        .child(
            l.rect(0., UPDATE_DETAIL_Y, w, UPDATE_DETAIL_HEIGHT)
                .clip_soft(0.)
                .child(
                    l.text(s.update.status_summary(), SAIRA, 18., 22., 400.)
                        .color(summary_color)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(
            l.rect(0., STATUS_Y, w, BUTTON_HEIGHT)
                .center_y()
                .justify_between()
                .child(heading("Source status"))
                .child(refresh),
        )
        .child(status_card(
            l,
            w,
            CARD_Y,
            "Channel source",
            SourceDetails::new(
                status.map(CatalogStatus::m3u),
                configured,
                "Add an M3U source to load channels.",
            ),
        ))
        .child(status_card(
            l,
            w,
            GUIDE_CARD_Y,
            "Programme guide",
            SourceDetails::new(
                status.and_then(CatalogStatus::epg),
                status.map(|c| c.configuration().has_epg()),
                "An XMLTV source adds programme listings.",
            ),
        ));
    below = diagnostics(below, l, w, sheet, p, status.is_some());
    below = replacement(below, l, w, s, sheet, p, configured == Some(true));
    let close = target(
        l.rect(width - 78., 30., 48., 48.)
            .center()
            .radius(l.px(24.))
            .label("Close sources")
            .fill(Color::srgb(if sheet.focus == Close {
                ACCENT
            } else {
                CELL_ELAPSED
            }))
            .child(l.icon(&icons::CLOSE, 24., ink(sheet.focus == Close))),
        Close,
    );
    let subtitle = sheet
        .feedback
        .unwrap_or("Source locations stay on this device. Only their status is shown here.");
    let viewport = rune::col()
        .absolute(l.px(PADDING), l.px(CONTENT_Y))
        .size(l.px(w), l.px(h))
        .key("sources-viewport")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(l.px(12.))
        .on_scroll_offset(s.sheet_scrolled())
        .clip_soft(0.)
        .child(
            rune::col()
                .gap(l.px(SECTION_GAP))
                .child(top)
                .child(follows(l, w, FollowsSection::of(&s.follows, &s.hub), sheet))
                .child(hub(l, w, s, sheet))
                .child(below),
        );
    let panel = l
        .rect(l.width - width, 0., width, l.height)
        .key("sources")
        .label("Sources")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .modal_tx(true, Guide::close_sources)
        .on_backdrop_press(|s: &mut Guide| {
            s.disarm_confirmation();
        })
        .child(l.rect(PADDING, 30., width - 130., 48.).child(l.text(
            "Sources",
            SAIRA_TITLE,
            40.,
            42.,
            700.,
        )))
        .child(
            l.rect(PADDING, 81., w, 30.).child(
                l.text(subtitle, SAIRA, 18., 25., 400.)
                    .color(if sheet.feedback.is_some() {
                        Color::srgb(ACCENT)
                    } else {
                        Color::srgba(DIM)
                    })
                    .truncate(),
            ),
        )
        .child(close)
        .child(viewport);
    l.place(
        el().w_full()
            .h_full()
            .fill(
                Color::srgb(SCRIM).alpha(if matches!(sheet.focus, Backdrop | Ambient) {
                    0.25
                } else {
                    0.7
                }),
            )
            .child(panel),
    )
}

fn clear_history(l: Layout, w: f32, sheet: &Sheet, control: ClearHistoryControl) -> El {
    let focus = SourceFocus::ClearHistory;
    let label = match control {
        ClearHistoryControl::Loading | ClearHistoryControl::Ready => {
            "Clear watch history on this device"
        }
        ClearHistoryControl::Armed => "Press again to clear",
        ClearHistoryControl::Off => "Watch history is off",
    };
    let armed = control == ClearHistoryControl::Armed;
    let mut button = pill(l, sheet, focus, el().w(l.px(w))).child(
        l.text(label, SAIRA, 22., 30., 600.)
            .color(ink(armed || sheet.focus == focus)),
    );
    if armed {
        button = button.fill(Color::srgb(ERROR));
    }
    if control.enabled() {
        target(button, focus)
    } else {
        button.opacity(0.55)
    }
}

/// What the Hub section or a control says of itself, in red when it `failed`.
pub(crate) fn note(l: Layout, text: String, failed: bool) -> El {
    l.text(text, SAIRA, 18., 26., 400.)
        .w_full()
        .wrap()
        .color(if failed {
            Color::srgb(ERROR)
        } else {
            Color::srgba(DIM)
        })
}

/// The line under a control.
fn control_line(l: Layout, w: f32, (text, failed): (String, bool)) -> El {
    el().mt(l.px(CONTROL_LINE_GAP))
        .size(l.px(w), l.px(CONTROL_LINE_HEIGHT))
        .clip_soft(0.)
        .child(note(l, text, failed))
}

/// What is followed, and See Follows, which comes into view with it. Without
/// Follows there is no button, and no room for one.
fn follows(l: Layout, w: f32, section: FollowsSection, sheet: &Sheet) -> El {
    let focus = SourceFocus::SeeFollows;
    let off = section == FollowsSection::Off;
    let height = follows_line_height(section);
    let button = || action(l, sheet, focus, "See Follows").w(l.px(w));
    rune::col()
        .size(l.px(w), l.px(follows_height(section)))
        .child(
            el().h(l.px(STATUS_LINE_Y))
                .child(l.text("Follows", SAIRA_NOTICE, 28., 34., 700.)),
        )
        .child(
            rune::col()
                .key("reveal-SeeFollows")
                .gap(l.px(STATUS_GAP))
                .child(el().size(l.px(w), l.px(height)).clip_soft(0.).child(note(
                    l,
                    section.line(),
                    false,
                )))
                .children((!off).then(|| {
                    if section.opens() {
                        target(button(), focus)
                    } else {
                        button().opacity(0.55)
                    }
                })),
        )
}

fn hub(l: Layout, w: f32, s: &Guide, sheet: &Sheet) -> El {
    use SourceFocus::*;
    let failed = matches!(s.hub.status(), HubStatus::Failed(_));
    let section = s.hub_section();
    sheet.hub.built(&s.hub);
    let mut contents = rune::col()
        .w(l.px(w))
        .child(el().h(l.px(STATUS_LINE_Y)).child(l.text(
            "Hub (optional)",
            SAIRA_NOTICE,
            28.,
            34.,
            700.,
        )))
        .child(
            el().size(l.px(w), l.px(STATUS_HEIGHT))
                .clip_soft(0.)
                .child(note(l, hub_flow::status_line(&s.hub), failed)),
        );
    let failure = (sheet.hub.failure)
        .map(|failure| note(l, failure.to_owned(), true).key("sources-HubFailure"));
    let controls = STATUS_GAP;
    match section {
        HubSection::Loading | HubSection::Form => {}
        HubSection::Offer => {
            contents = contents.child(
                el().mt(l.px(controls))
                    .child(target(action(l, sheet, HubSetUp, "Set up a Hub"), HubSetUp)),
            );
        }
        HubSection::Saved => {
            let paired = l.hub_actions_paired();
            let width = if paired { (w - BUTTON_GAP) / 2. } else { w };
            let armed = sheet.armed(HubRemove);
            let mut remove = pill(l, sheet, HubRemove, el().w(l.px(width))).child(
                l.text(
                    if armed {
                        "Press again to remove"
                    } else {
                        "Remove Hub"
                    },
                    SAIRA,
                    18.,
                    24.,
                    600.,
                )
                .color(ink(armed || sheet.focus == HubRemove)),
            );
            if armed {
                remove = remove.fill(Color::srgb(ERROR));
            }
            let (actions, gap) = if paired {
                (rune::row(), BUTTON_GAP)
            } else {
                (rune::col(), STACKED_GAP)
            };
            contents = contents.child(
                actions
                    .mt(l.px(controls))
                    .gap(l.px(gap))
                    .child(keyed_target(
                        action(l, sheet, HubTest, "Test connection").w(l.px(width)),
                        HubTest,
                        control_key(HubTest, &s.hub),
                    ))
                    .child(target(remove, HubRemove)),
            );
            let color = ink(sheet.focus == HubShare);
            let share = pill(l, sheet, HubShare, el().w(l.px(w)))
                .child(
                    l.text("Share watch history", SAIRA, 18., 24., 600.)
                        .color(color),
                )
                .child(
                    l.text(
                        if s.hub.sharing().is_some() {
                            "On"
                        } else {
                            "Off"
                        },
                        SAIRA,
                        18.,
                        24.,
                        500.,
                    )
                    .color(color),
                );
            contents = contents.child(
                rune::col()
                    .key("reveal-HubShare")
                    .mt(l.px(SECTION_GAP))
                    .child(keyed_target(share, HubShare, control_key(HubShare, &s.hub)))
                    .child(control_line(l, w, hub_flow::share_line(&s.hub))),
            );
        }
    }
    if !section.has_form() {
        return contents.children(failure.map(|line| line.mt(l.px(controls))));
    }
    let saved = s.hub.saved();
    let origin = saved.map_or("https://…", |saved| saved.address().origin());
    let (label, placeholder) = if saved.is_some() {
        ("Device token (enter again to change)", "Saved, not shown")
    } else {
        ("Device token", "From the Hub’s setup")
    };
    let gap = if section == HubSection::Saved {
        SECTION_GAP
    } else {
        controls
    };
    let token = rune::col()
        .key("reveal-HubToken")
        .mt(l.px(14.))
        .child(field(
            l,
            w,
            s,
            sheet,
            HubToken,
            EditField::Hub(HubField::Token),
            (label, placeholder, "Token entered"),
        ))
        // Right under the fields, so it reads as theirs.
        .children(failure.map(|line| line.mt(l.px(14.))));
    contents
        .child(
            rune::col()
                .key("reveal-HubAddress")
                .mt(l.px(gap))
                .child(field(
                    l,
                    w,
                    s,
                    sheet,
                    HubAddress,
                    EditField::Hub(HubField::Address),
                    ("Hub address", origin, "Address entered"),
                ))
                .child(token),
        )
        .child(
            rune::col()
                .key("reveal-HubSave")
                .mt(l.px(14.))
                .gap(l.px(CONTROL_LINE_GAP))
                .child(note(l, hub_flow::SAVE_SYNCS.to_owned(), false))
                .child(target(
                    action(
                        l,
                        sheet,
                        HubSave,
                        if sheet.hub.saving() {
                            "Checking the Hub…"
                        } else {
                            "Save and test"
                        },
                    ),
                    HubSave,
                )),
        )
}

/// A labelled text field of the sheet, from the label's top.
fn field(
    l: Layout,
    w: f32,
    s: &Guide,
    sheet: &Sheet,
    focus: SourceFocus,
    field: EditField,
    (label, placeholder, entered): (&'static str, &str, &'static str),
) -> El {
    let focused = sheet.focus == focus;
    let input = l
        .rect(0., FIELD_LABEL_HEIGHT, w, FIELD_HEIGHT)
        .radius(l.px(28.))
        .fill(Color::srgb(INK))
        .center_y()
        .px(l.px(FIELD_PADDING))
        .border(
            l.px(if focused { FOCUSED_FIELD_BORDER } else { 2. }),
            if focused {
                Color::srgb(ACCENT)
            } else {
                Color::srgba(FAINT)
            },
        )
        .hover_border(Color::srgb(ACCENT))
        .cursor(rune::Cursor::Text)
        .child(setup::field_text(s, l, field, placeholder, entered, 21.));
    let editing = matches!(&s.source.editor, Some((active, _)) if *active == field);
    el().size(l.px(w), l.px(FIELD_LABEL_HEIGHT + FIELD_HEIGHT))
        .child(l.text(label, SAIRA, 18., 24., 600.))
        .child(if editing {
            input.key(format!("sources-{focus:?}"))
        } else {
            target(input, focus)
        })
}

fn replacement(
    mut contents: El,
    l: Layout,
    w: f32,
    s: &Guide,
    sheet: &Sheet,
    p: SourcePositions,
    replace: bool,
) -> El {
    use SourceFocus::*;
    let heading = |label| l.text(label, SAIRA_NOTICE, 28., 34., 700.);
    contents = contents
        .child(l.rect(0., p.settings, w, 1.).fill(Color::srgba(FAINT)))
        .child(
            l.rect(0., p.settings + 24., w, 48.)
                .center_y()
                .child(heading(if replace {
                    "Replace sources"
                } else {
                    "Add your sources"
                })),
        )
        .child(
            l.rect(0., p.settings + 72., w, 30.).child(
                l.text(
                    "Use an M3U source and, if you have one, an XMLTV guide.",
                    SAIRA,
                    20.,
                    28.,
                    400.,
                )
                .color(Color::srgba(DIM))
                .truncate(),
            ),
        );
    for (focus, source, y, label, placeholder) in [
        (
            M3u,
            SetupField::M3u,
            p.m3u,
            "Channel source (required)",
            "https://…/channels.m3u",
        ),
        (
            Epg,
            SetupField::Epg,
            p.epg,
            "Guide source (optional)",
            "https://…/guide.xml",
        ),
    ] {
        let text = (label, placeholder, "Address entered");
        contents = contents.child(
            l.rect(
                0.,
                y - FIELD_LABEL_HEIGHT,
                w,
                FIELD_LABEL_HEIGHT + FIELD_HEIGHT,
            )
            .child(field(l, w, s, sheet, focus, source.into(), text)),
        );
    }
    contents = contents.child(l.rect(0., p.save, w, BUTTON_HEIGHT).child(target(
        action(
            l,
            sheet,
            Save,
            if s.source.saving {
                "Checking and saving"
            } else if replace {
                "Replace sources"
            } else {
                "Save sources"
            },
        ),
        Save,
    )));
    contents
}

fn diagnostics(
    mut contents: El,
    l: Layout,
    w: f32,
    sheet: &Sheet,
    p: SourcePositions,
    available: bool,
) -> El {
    use SourceFocus::*;
    let color = ink(sheet.focus == Diagnostics);
    let summary =
        l.rect(0., DIAGNOSTICS_Y, w, SUMMARY_HEIGHT)
            .radius(l.px(8.))
            .fill(Color::srgb(if sheet.focus == Diagnostics {
                ACCENT
            } else {
                CELL
            }))
            .px(l.px(21.))
            .center_y()
            .justify_between()
            .child(
                l.text("Diagnostics you can copy", SAIRA, 20., 28., 600.)
                    .color(color),
            )
            .child(l.icon(&icons::CHEVRON_DOWN, 18., color).rotate(
                if sheet.diagnostics.is_some() {
                    std::f32::consts::PI
                } else {
                    0.
                },
            ));
    contents = contents.child(if available {
        target(summary, Diagnostics)
    } else {
        summary.opacity(0.55)
    });
    if let Some(text) = &sheet.diagnostics {
        let mut body = l
            .rect(0., DIAGNOSTICS_TEXT_Y, w, p.diagnostics_height)
            .radius(l.px(8.))
            .fill(Color::srgb(INK))
            .clip_soft(0.);
        if sheet.focus == DiagnosticText {
            body = body.border(l.px(4.), Color::srgb(ACCENT));
        }
        for (index, line) in text.lines().enumerate() {
            body = body.child(
                l.rect(
                    21.,
                    16. + index as f32 * DIAGNOSTICS_LINE_HEIGHT,
                    w - 42.,
                    DIAGNOSTICS_LINE_HEIGHT,
                )
                .child(
                    l.text(line, SAIRA, 18., DIAGNOSTICS_LINE_HEIGHT, 400.)
                        .color(Color::srgba(DIM))
                        .truncate(),
                ),
            );
        }
        contents = contents.child(body.key("diagnostics-body")).child(
            l.rect(0., p.copy, w, BUTTON_HEIGHT)
                .key("diagnostics-copy")
                .child(target(
                    pill(l, sheet, CopyDiagnostics, el())
                        .gap(l.px(12.))
                        .child(l.icon(
                            copy_icon(sheet.copy == DiagnosticCopy::Copied),
                            24.,
                            ink(sheet.focus == CopyDiagnostics),
                        ))
                        .child(
                            l.text(sheet.copy.label("Copied"), SAIRA, 18., 24., 600.)
                                .color(ink(sheet.focus == CopyDiagnostics)),
                        ),
                    CopyDiagnostics,
                )),
        );
    }
    contents
}

fn status_card(l: Layout, w: f32, top: f32, title: &'static str, details: SourceDetails<'_>) -> El {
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
    let mut card = l
        .rect(0., top, w, CARD_HEIGHT)
        .radius(l.px(8.))
        .fill(Color::srgb(CELL))
        .clip_soft(0.)
        .child(
            l.rect(21., 12., w - 42., 30.)
                .center_y()
                .justify_between()
                .child(l.text(title, SAIRA_NOTICE, 24., 30., 700.))
                .child(
                    el().gap(l.px(9.))
                        .center_y()
                        .child(
                            el().size(l.px(8.), l.px(8.))
                                .radius(l.px(4.))
                                .fill(Color::srgba(dot)),
                        )
                        .child(l.text(label, SAIRA, 18., 25., 600.).truncate()),
                ),
        );
    for (i, (line, color, weight)) in [
        (detail.map(str::to_owned), Color::srgba(DIM), 400.),
        (telemetry, Color::srgba(DIM), 400.),
        (failure.map(failure_detail), Color::srgb(ERROR), 600.),
    ]
    .into_iter()
    .filter_map(|(line, color, weight)| line.map(|text| (text, color, weight)))
    .enumerate()
    {
        card = card.child(
            l.rect(21., 42. + i as f32 * 26., w - 42., 26.).child(
                l.text(line, SAIRA, 19., 25., weight)
                    .color(color)
                    .truncate(),
            ),
        );
    }
    card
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

#[derive(Clone, Copy)]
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
                        Some("Zippa is loading this source for the first time."),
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
                        Some("Refresh starts when Zippa is free to run it."),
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
