use super::*;
use crate::guide_surface::{
    DiagnosticCopy,
    source_flow::{Sheet, SourceFocus},
};
use chrono::{DateTime, Local, Utc};
use rune::{Color, Tx, el};
use sparrow_core::{
    CatalogStatus, SafeFailure, SourceAccessError, SourceReadError, SourceState, StoreError,
};
use sparrow_guide_session::UpdatePhase;
use sparrow_guide_session::icons::CHECK;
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

const REPLACE_SOURCES: Text = text("Replace sources", "Byt källor");
const LAST_CHECKED: Text = text("Last checked", "Senast kontrollerad");

const PADDING: f32 = 30.;
const CONTENT_Y: f32 = 116.;
const BUTTON_HEIGHT: f32 = 48.;
const BACKDROP_Y: f32 = 42.;
const AMBIENT_Y: f32 = BACKDROP_Y + BUTTON_HEIGHT + 6.;
const LANGUAGE_Y: f32 = AMBIENT_Y + BUTTON_HEIGHT + 6.;
const UPDATE_HEADING_Y: f32 = LANGUAGE_Y + BUTTON_HEIGHT + 18.;
const UPDATE_ROW_Y: f32 = UPDATE_HEADING_Y + 38.;
const AUTOMATIC_Y: f32 = UPDATE_ROW_Y + BUTTON_HEIGHT + 6.;
const UPDATE_DETAIL_Y: f32 = AUTOMATIC_Y + BUTTON_HEIGHT + 6.;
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
fn target(button: El, focus: SourceFocus) -> El {
    button
        .key(format!("sources-{focus:?}"))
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

fn action(l: Layout, sheet: &Sheet, focus: SourceFocus, label: Text) -> El {
    pill(l, sheet, focus, el()).child(
        l.text(label, SAIRA, 18., 24., 600.)
            .color(ink(sheet.focus == focus)),
    )
}

fn choice(word: &str) -> String {
    format!("‹  {word}  ›")
}

fn on_off(on: bool, language: Language) -> String {
    let word = if on {
        text("On", "På")
    } else {
        text("Off", "Av")
    };
    choice(word.get(language))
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
    let heading = |label: Text| l.text(label, SAIRA_NOTICE, 28., 34., 700.);
    let setting = |focus, y, title: Text, value: String| {
        let color = ink(sheet.focus == focus);
        let button = pill(l, sheet, focus, l.rect(0., y, w, BUTTON_HEIGHT))
            .child(l.text(title, SAIRA, 22., 30., 600.).color(color))
            .child(l.text(value, SAIRA, 21., 30., 500.).color(color).truncate());
        if matches!(focus, Update | AutomaticUpdates) && !s.update.enabled() {
            button.opacity(0.55)
        } else {
            target(button, focus)
        }
    };
    let mut app = l
        .rect(0., UPDATE_HEADING_Y, w, 34.)
        .center_y()
        .justify_between()
        .child(heading(text("App update", "Appuppdatering")));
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
            text("Refresh in progress", "Uppdaterar källor")
        } else {
            text("Refresh sources", "Uppdatera källor")
        },
    );
    let refresh = if configured == Some(true) {
        target(refresh, Refresh)
    } else {
        refresh.opacity(0.55)
    };
    let mut contents = el()
        .size(l.px(w), l.px(p.save + BUTTON_HEIGHT + 12.))
        .child(heading(text("Appearance", "Utseende")))
        .child(setting(
            Backdrop,
            BACKDROP_Y,
            text("Backdrop", "Bakgrund"),
            choice(
                match s.backdrop() {
                    GuideBackdrop::Flat => text("Flat", "Enfärgad"),
                    GuideBackdrop::NordicGradient => text("Soft Iris", "Mjuk iris"),
                    GuideBackdrop::ChannelTint => text("Channel tint", "Kanalens färg"),
                    GuideBackdrop::AuroraDrift => text("Aurora drift", "Norrsken"),
                }
                .get(l.language),
            ),
        ))
        .child(setting(
            Ambient,
            AMBIENT_Y,
            text("Ambient light", "Stämningsljus"),
            on_off(s.ambient_light(), l.language),
        ))
        .child(setting(
            Language,
            LANGUAGE_Y,
            text("Language", "Språk"),
            choice(l.language.name()),
        ))
        .child(app)
        .child(setting(
            Update,
            UPDATE_ROW_Y,
            text("Updates", "Uppdateringar"),
            s.update.action_label(l.language),
        ))
        .child(setting(
            AutomaticUpdates,
            AUTOMATIC_Y,
            text("Automatic updates", "Uppdatera automatiskt"),
            on_off(s.automatic_updates(), l.language),
        ))
        .child(
            l.rect(0., UPDATE_DETAIL_Y, w, UPDATE_DETAIL_HEIGHT)
                .clip_soft(0.)
                .child(
                    l.text(s.update.status_summary(l.language), SAIRA, 18., 22., 400.)
                        .color(summary_color)
                        .w_full()
                        .wrap(),
                ),
        )
        .child(
            l.rect(0., STATUS_Y, w, BUTTON_HEIGHT)
                .center_y()
                .justify_between()
                .child(heading(text("Source status", "Källornas status")))
                .child(refresh),
        )
        .child(status_card(
            l,
            w,
            CARD_Y,
            text("Channel source", "Kanalkälla"),
            SourceDetails::new(
                status.map(CatalogStatus::m3u),
                configured,
                text(
                    "Add an M3U source to load channels.",
                    "Lägg till en M3U-källa för att hämta kanaler.",
                ),
            ),
        ))
        .child(status_card(
            l,
            w,
            GUIDE_CARD_Y,
            text("Programme guide", "Programguide"),
            SourceDetails::new(
                status.and_then(CatalogStatus::epg),
                status.map(|c| c.configuration().has_epg()),
                text(
                    "An XMLTV source adds programme listings.",
                    "En XMLTV-källa ger dig programtablåer.",
                ),
            ),
        ));
    contents = diagnostics(contents, l, w, sheet, p, status.is_some());
    contents = replacement(contents, l, w, s, sheet, p, configured == Some(true));
    let close = target(
        l.rect(width - 78., 30., 48., 48.)
            .center()
            .radius(l.px(24.))
            .label(text("Close settings", "Stäng inställningar").get(l.language))
            .fill(Color::srgb(if sheet.focus == Close {
                ACCENT
            } else {
                CELL_ELAPSED
            }))
            .child(l.icon(&icons::CLOSE, 24., ink(sheet.focus == Close))),
        Close,
    );
    let subtitle = sheet.feedback.unwrap_or(text(
        "Source locations stay on this device. Only their status is shown here.",
        "Källornas adresser stannar på enheten. Här visas bara deras status.",
    ));
    let viewport = rune::col()
        .absolute(l.px(PADDING), l.px(CONTENT_Y))
        .size(l.px(w), l.px(h))
        .key("sources-viewport")
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(l.px(12.))
        .clip_soft(0.)
        .child(contents);
    let panel = l
        .rect(l.width - width, 0., width, l.height)
        .key("sources")
        .label(SETTINGS.get(l.language))
        .fill(Color::srgb(PANEL))
        .clip_soft(0.)
        .modal_tx(true, Guide::close_sources)
        .child(l.rect(PADDING, 30., width - 130., 48.).child(l.text(
            SETTINGS,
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
    let heading = |label: Text| l.text(label, SAIRA_NOTICE, 28., 34., 700.);
    contents = contents
        .child(l.rect(0., p.settings, w, 1.).fill(Color::srgba(FAINT)))
        .child(
            l.rect(0., p.settings + 24., w, 48.)
                .center_y()
                .child(heading(if replace {
                    REPLACE_SOURCES
                } else {
                    text("Add your sources", "Lägg till dina källor")
                })),
        )
        .child(
            l.rect(0., p.settings + 72., w, 30.).child(
                l.text(
                    text(
                        "Use an M3U source and, if you have one, an XMLTV guide.",
                        "Ange en M3U-källa och en XMLTV-guide om du har en.",
                    ),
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
            text("Channel source (required)", "Kanalkälla (krävs)"),
            text("https://…/channels.m3u", "https://…/kanaler.m3u"),
        ),
        (
            Epg,
            SetupField::Epg,
            p.epg,
            text("Guide source (optional)", "Guidekälla (valfri)"),
            text("https://…/guide.xml", "https://…/guide.xml"),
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
            .cursor(rune::Cursor::Text)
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
                text("Checking and saving", "Kontrollerar och sparar")
            } else if replace {
                REPLACE_SOURCES
            } else {
                text("Save sources", "Spara källor")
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
                l.text(
                    text("Diagnostics you can copy", "Diagnostik att kopiera"),
                    SAIRA,
                    20.,
                    28.,
                    600.,
                )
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
    if let Some(lines) = &sheet.diagnostics {
        let mut body = l
            .rect(0., DIAGNOSTICS_TEXT_Y, w, p.diagnostics_height)
            .radius(l.px(8.))
            .fill(Color::srgb(INK))
            .clip_soft(0.);
        if sheet.focus == DiagnosticText {
            body = body.border(l.px(4.), Color::srgb(ACCENT));
        }
        for (index, line) in lines.lines().enumerate() {
            body = body.child(
                l.rect(
                    21.,
                    16. + index as f32 * DIAGNOSTICS_LINE_HEIGHT,
                    w - 42.,
                    DIAGNOSTICS_LINE_HEIGHT,
                )
                .child(
                    l.text(line.to_owned(), SAIRA, 18., DIAGNOSTICS_LINE_HEIGHT, 400.)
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
                            l.text(
                                sheet.copy.label(text("Copied", "Kopierat")),
                                SAIRA,
                                18.,
                                24.,
                                600.,
                            )
                            .color(ink(sheet.focus == CopyDiagnostics)),
                        ),
                    CopyDiagnostics,
                )),
        );
    }
    contents
}

fn status_card(l: Layout, w: f32, top: f32, title: Text, details: SourceDetails<'_>) -> El {
    let SourceDetails {
        label,
        dot,
        detail,
        checked,
        next,
        failure,
    } = details;
    let time = |(label, at): (Text, _)| {
        let label = label.get(l.language);
        format!("{label} {}", local_time(at, l.language))
    };
    let next = next.map(|at| (text("Next attempt", "Nästa försök"), at));
    let times: Vec<_> = checked.into_iter().chain(next).map(time).collect();
    let telemetry = (!times.is_empty()).then(|| times.join(" · "));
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
        (
            detail.map(|detail| detail.get(l.language).to_owned()),
            Color::srgba(DIM),
            400.,
        ),
        (telemetry, Color::srgba(DIM), 400.),
        (
            failure.map(|failure| failure_detail(failure).get(l.language).to_owned()),
            Color::srgb(ERROR),
            600.,
        ),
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
fn local_time(at: DateTime<Utc>, language: Language) -> String {
    let date = short_date(&at.with_timezone(&Local), language);
    format!("{date}, {}", clock_time(at))
}

const fn failure_detail(failure: &SafeFailure) -> Text {
    match failure {
        SafeFailure::SourceAccess { reason, .. } => match reason {
            SourceAccessError::Unavailable => {
                text("The source is unavailable", "Källan är inte tillgänglig")
            }
            SourceAccessError::Rejected => {
                text("The source refused access", "Källan nekade åtkomst")
            }
            SourceAccessError::TimedOut => text(
                "The source took too long to answer",
                "Källan svarade inte i tid",
            ),
            SourceAccessError::InvalidResponse => text(
                "The source gave an invalid answer",
                "Källan gav ett ogiltigt svar",
            ),
        },
        SafeFailure::SourceRead { reason, .. } => match reason {
            SourceReadError::Interrupted => {
                text("The download was interrupted", "Hämtningen avbröts")
            }
            SourceReadError::InvalidBody => text(
                "The source’s content is invalid",
                "Källans innehåll är ogiltigt",
            ),
        },
        SafeFailure::Snapshot { reason, .. } => match reason {
            StoreError::Unavailable => text(
                "The saved copy is unavailable",
                "Den sparade kopian är inte tillgänglig",
            ),
            StoreError::Capacity => text(
                "There is no room for a saved copy",
                "Det finns inte plats för en sparad kopia",
            ),
            StoreError::Corrupt => {
                text("The saved copy is damaged", "Den sparade kopian är skadad")
            }
        },
        SafeFailure::SnapshotRecovery { .. } => text(
            "The saved copy can’t be used",
            "Den sparade kopian går inte att använda",
        ),
        SafeFailure::DecodedLimitExceeded { .. } => {
            text("The source is too large", "Källan är för stor")
        }
        SafeFailure::InvalidEncoding { .. } => {
            text("The source isn’t UTF-8 text", "Källan är inte text i UTF-8")
        }
        SafeFailure::InvalidFormat { .. } => text(
            "The source isn’t a valid M3U list",
            "Källan är ingen giltig M3U-lista",
        ),
        SafeFailure::NoPlayableChannels => text(
            "The list has no channels Zippa can play",
            "Listan har inga kanaler som Zippa kan spela",
        ),
        SafeFailure::InvalidEpgFormat { .. } => text(
            "The source isn’t a valid XMLTV guide",
            "Källan är ingen giltig XMLTV-guide",
        ),
        SafeFailure::NoEpgChannels => text("The guide has no channels", "Guiden har inga kanaler"),
    }
}

#[derive(Clone, Copy)]
struct SourceDetails<'a> {
    label: Text,
    dot: u32,
    detail: Option<Text>,
    checked: Option<(Text, DateTime<Utc>)>,
    next: Option<DateTime<Utc>>,
    failure: Option<&'a SafeFailure>,
}

impl<'a> SourceDetails<'a> {
    fn new(state: Option<&'a SourceState>, configured: Option<bool>, setup: Text) -> Self {
        if configured == Some(false) {
            return Self::label(text("Not set up", "Inte inställd"), FAINT, Some(setup));
        }
        match state {
            None => Self::label(text("Checking", "Kontrollerar"), DIM, None),
            Some(SourceState::Fresh { validated_at }) => Self {
                checked: Some((text("Checked", "Kontrollerad"), *validated_at)),
                ..Self::label(text("Fresh", "Aktuell"), 0x8ed9a1ff, None)
            },
            Some(SourceState::Stale {
                validated_at,
                next_attempt_at,
            }) => Self {
                checked: Some((LAST_CHECKED, *validated_at)),
                next: *next_attempt_at,
                ..Self::label(
                    text(
                        "Stale, showing the saved copy",
                        "Gammal, visar sparad kopia",
                    ),
                    0xffc76aff,
                    None,
                )
            },
            Some(SourceState::Refreshing {
                validated_at,
                started_at,
            }) => Self {
                checked: Some((text("Started", "Startade"), *started_at)),
                ..if validated_at.is_some() {
                    Self::label(
                        text(
                            "Refreshing, showing the saved copy",
                            "Uppdaterar, visar sparad kopia",
                        ),
                        DIM,
                        None,
                    )
                } else {
                    Self::label(
                        text("Refreshing", "Uppdaterar"),
                        DIM,
                        Some(text(
                            "Zippa is loading this source for the first time.",
                            "Zippa hämtar källan för första gången.",
                        )),
                    )
                }
            },
            Some(SourceState::Deferred {
                validated_at,
                deferred_at,
            }) => Self {
                checked: Some((text("Waiting since", "Väntar sedan"), *deferred_at)),
                ..if validated_at.is_some() {
                    Self::label(
                        text(
                            "Waiting, showing the saved copy",
                            "Väntar, visar sparad kopia",
                        ),
                        DIM,
                        None,
                    )
                } else {
                    Self::label(
                        text("Waiting", "Väntar"),
                        DIM,
                        Some(text(
                            "Refresh starts when Zippa is free to run it.",
                            "Uppdateringen startar när Zippa hinner.",
                        )),
                    )
                }
            },
            Some(SourceState::Failed {
                validated_at,
                next_attempt_at,
                failure,
            }) => Self {
                checked: validated_at.map(|at| (LAST_CHECKED, at)),
                next: Some(*next_attempt_at),
                failure: Some(failure),
                ..if validated_at.is_some() {
                    Self::label(
                        text(
                            "Failed, showing the saved copy",
                            "Misslyckades, visar sparad kopia",
                        ),
                        ERROR << 8 | 0xff,
                        None,
                    )
                } else {
                    Self::label(text("Failed", "Misslyckades"), ERROR << 8 | 0xff, None)
                }
            },
            Some(SourceState::Unavailable { failure }) => Self {
                failure: failure.as_ref(),
                ..Self::label(
                    text("Unavailable", "Inte tillgänglig"),
                    ERROR << 8 | 0xff,
                    Some(text(
                        "This source has not loaded yet.",
                        "Källan har inte hämtats än.",
                    )),
                )
            },
        }
    }

    fn label(label: Text, dot: u32, detail: Option<Text>) -> Self {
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
