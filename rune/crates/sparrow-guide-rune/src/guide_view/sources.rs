use super::*;
use crate::guide_surface::source_flow::{DiagnosticCopy, Sheet, SourceFocus};
use chrono::{DateTime, Local, Utc};
use rune::{Color, Phase, Tx, el};
use sparrow_core::{CatalogStatus, SafeFailure, SourceState};
use sparrow_guide_session::UpdatePhase;
use sparrow_installed_catalog::GuideBackdrop;
use sparrow_tv_guide::setup::SetupField;
const CLIPBOARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/></svg>"#;
const CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m20 6-11 11-5-5"/></svg>"#;
fn copy_icon(copied: bool) -> &'static rune::Pixels {
    use std::sync::LazyLock;
    fn mask(svg: &[u8]) -> rune::Pixels {
        let (w, h, rgba) = rune::image::svg_rgba(svg, 96).expect("bundled Guide SVG");
        rune::Pixels::from_rgba(w, h, rgba)
    }
    static COPY_ICON: LazyLock<rune::Pixels> = LazyLock::new(|| mask(CLIPBOARD));
    static CHECK_ICON: LazyLock<rune::Pixels> = LazyLock::new(|| mask(CHECK));
    if copied { &CHECK_ICON } else { &COPY_ICON }
}

const PADDING: f32 = 30.;
const CONTENT_Y: f32 = 116.;
const BUTTON_HEIGHT: f32 = 48.;
const BACKDROP_Y: f32 = 42.;
const AMBIENT_Y: f32 = BACKDROP_Y + BUTTON_HEIGHT + 6.;
const UPDATE_HEADING_Y: f32 = AMBIENT_Y + BUTTON_HEIGHT + 18.;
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
const ERROR: u32 = 0xff8a75;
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

    fn scroll(self, content_height: f32, focus: SourceFocus, editing: bool) -> f32 {
        let (top, height) = match focus {
            SourceFocus::Close | SourceFocus::Backdrop => return 0.,
            SourceFocus::Refresh => (STATUS_Y, BUTTON_HEIGHT),
            SourceFocus::Diagnostics => (DIAGNOSTICS_Y, SUMMARY_HEIGHT),
            SourceFocus::DiagnosticText => (DIAGNOSTICS_TEXT_Y, self.diagnostics_height),
            SourceFocus::CopyDiagnostics => (self.copy, BUTTON_HEIGHT),
            SourceFocus::M3u => (self.m3u, FIELD_HEIGHT),
            SourceFocus::Epg => (self.epg, FIELD_HEIGHT),
            SourceFocus::Ambient => (AMBIENT_Y, BUTTON_HEIGHT),
            SourceFocus::Update => (UPDATE_ROW_Y, BUTTON_HEIGHT + UPDATE_DETAIL_HEIGHT + 6.),
            SourceFocus::Save => (self.save, BUTTON_HEIGHT),
        };
        if editing && matches!(focus, SourceFocus::M3u | SourceFocus::Epg) {
            return top - FIELD_LABEL_HEIGHT;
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

fn target(button: El, focus: SourceFocus) -> El {
    button
        .key(format!("sources-{focus:?}"))
        .role("button")
        .hover_brightness(1.2)
        .press_brightness(0.85)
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

pub(super) fn render(s: &Guide, sheet: &Sheet) -> El {
    use SourceFocus::*;
    let l = s.layout.region(s.layout.m.sheet);
    let width = l.sheet_width();
    let w = width - 2. * PADDING;
    let h = l.height - CONTENT_Y;
    let status = s.status.as_deref();
    let configured = status.map(|c| c.configuration().is_configured());
    let p = SourcePositions::new(sheet.diagnostics.as_deref());
    let editing = s.source.editor.is_some();
    let scroll = p.offset(h, sheet.focus, editing, sheet.scroll);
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
    let mut contents = l
        .rect(0., -scroll, w, p.save + BUTTON_HEIGHT)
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
    contents = diagnostics(contents, l, w, sheet, p, status.is_some());
    contents = replacement(contents, l, w, s, sheet, p, configured == Some(true));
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
    let mut viewport = l
        .rect(PADDING, CONTENT_Y, w, h)
        .key("sources-viewport")
        .clip_soft(0.)
        .child(contents);
    if !editing {
        let limit = (p.save + BUTTON_HEIGHT + 12. - h).max(0.);
        viewport = viewport
            .on_wheel(move |s: &mut Guide, event, _| {
                if let Some(sheet) = &mut s.source.sheet {
                    sheet.scroll =
                        Some((sheet.scroll.unwrap_or(scroll) - event.dy / l.unit).clamp(0., limit));
                }
                true
            })
            .on_drag(move |s: &mut Guide, drag, _| {
                if drag.phase == Phase::Down {
                    drag.data = scroll;
                }
                if let Some(sheet) = &mut s.source.sheet {
                    sheet.scroll = Some((drag.data - drag.dy / l.unit).clamp(0., limit));
                }
            });
    }
    let panel = l
        .rect(l.width - width, 0., width, l.height)
        .key("sources")
        .label("Sources")
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .modal_tx(true, Guide::close_sources)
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
    let editing = s.source.editor.is_some();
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
    for (focus, field, y, label, placeholder) in [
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
        let focused = sheet.focus == focus;
        let input = l
            .rect(0., y, w, FIELD_HEIGHT)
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
            .child(setup::address(s, l, field, placeholder, 21.));
        contents = contents
            .child(
                l.rect(0., y - FIELD_LABEL_HEIGHT, w, FIELD_LABEL_HEIGHT)
                    .child(l.text(label, SAIRA, 18., 24., 600.)),
            )
            .child(if focused && editing {
                input.key(format!("sources-{focus:?}"))
            } else {
                target(input, focus)
            });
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
                            l.text(sheet.copy.label(), SAIRA, 18., 24., 600.)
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
