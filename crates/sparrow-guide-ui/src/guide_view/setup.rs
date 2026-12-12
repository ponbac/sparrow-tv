//! First-launch Setup, one question per screen, in profile layout units.

use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use gpui::{
    Animation, AnimationExt, Div, ElementId, IntoElement, SharedString, Window, div,
    ease_out_quint, linear_color_stop, linear_gradient, prelude::*, rgb, rgba,
};
use sparrow_tv_guide::setup::{
    DraftView, FailureReason, FoundSummary, Setup, SetupControl, SetupMessage, SetupStep,
};

use super::{
    ACCENT, ACCENT_ELAPSED, CELL, DIM, FAINT, GUTTER, INK, Layout, MUTE, ON_ACCENT, PLATE,
    POCKET_GUTTER, SAIRA, SAIRA_CLOCK, SAIRA_NUMBER, SAIRA_PREVIEW, SAIRA_TITLE, TEXT,
    band::{BAND_TOP, TOOLBAR_HEIGHT},
    clock_time,
    lane::measure_in,
};

const CONTENT_MAX_WIDTH: f32 = 1600.;
const MIN_LEFT: f32 = 80.;
const PROGRESS_Y: f32 = 96.;
const HEADLINE_Y: f32 = 150.;
const FIELD_Y: f32 = 298.;
const FIELD_HEIGHT: f32 = 96.;
const FIELD_BORDER: f32 = 3.;
const FIELD_PADDING: f32 = 32.;
const CLEAR_WIDTH: f32 = 170.;
const CLEAR_GAP: f32 = 20.;
const COPY_WIDTH: f32 = 1000.;
const BUTTON_HEIGHT: f32 = 62.;
const SWEEP_Y: f32 = 470.;
const SWEEP_WIDTH: f32 = 640.;
const ERROR: u32 = 0xff8a75;
/// Four names, their counts and "and K more" fit the content width.
const GROUP_NAME_WIDTH: f32 = 280.;
const MESSAGE_HEIGHT: f32 = 40.;
const COPY_HEIGHT: f32 = 120.;
const LOADING_HEADLINE_Y: f32 = 330.;
const LOADING_COPY_Y: f32 = 520.;
const FAILED_COPY_Y: f32 = 300.;
const FAILED_ACTIONS_Y: f32 = 420.;
const FAILED_MESSAGE_Y: f32 = 510.;
const FOUND_COUNT_Y: f32 = 170.;
const FOUND_COUNT_SIZE: f32 = 300.;
/// The count a short layout lifts the Found rows up to. It bounds the lift;
/// a narrow column can still set the count smaller.
const FOUND_LIFT_COUNT_SIZE: f32 = 72.;
/// How far down a line box as tall as its type the count's baseline sits.
const FOUND_COUNT_BASELINE: f32 = 0.848;
const FOUND_LINE_Y: f32 = 500.;
const FOUND_LINE_HEIGHT: f32 = 70.;
const FOUND_LINE_SIZE: f32 = 56.;
const FOUND_NAMES_Y: f32 = 590.;
const FOUND_NAMES_HEIGHT: f32 = 40.;
/// The gap between a Found count lifted beside the clock and the clock.
const FOUND_CLOCK_GAP: f32 = 34.;
/// Aligns the rows under the count with its first digit's stroke.
const FOUND_INSET: f32 = 10.;
const FOUND_ACTIONS_Y: f32 = 700.;
/// Room the action row keeps above the bottom edge.
const BOTTOM_MARGIN: f32 = 24.;
/// The shipped 96-unit headline needs a column this wide to keep to one line.
const HEADLINE_LINE_WIDTH: f32 = 1500.;

pub(in super::super) struct SetupPanel<'a> {
    pub(in super::super) setup: &'a Setup,
    pub(in super::super) draft: DraftView,
    /// An Android editor sits on the field and paints its own text.
    pub(in super::super) editing: bool,
    /// A save is waiting for the catalog to accept the draft.
    pub(in super::super) saving: bool,
    pub(in super::super) now: DateTime<FixedOffset>,
}

/// The centred column: 160 units in from each edge on television, and the
/// Pocket gutter on handheld widths.
fn left(layout: Layout) -> f32 {
    let min = if layout.pocket().is_some() {
        POCKET_GUTTER
    } else {
        MIN_LEFT
    };
    ((layout.width - CONTENT_MAX_WIDTH) / 2.).max(min)
}

/// The Setup page on screen, which sets the rows it lays out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Question { message: bool },
    Failed,
    Loading,
    Found { counted: bool },
}

impl Page {
    fn of(setup: &Setup) -> Self {
        match setup.step() {
            SetupStep::Channels | SetupStep::Guide => Self::Question {
                message: setup.message().is_some(),
            },
            SetupStep::Failed(_) => Self::Failed,
            SetupStep::Loading => Self::Loading,
            SetupStep::Found => match setup.summary() {
                None => Self::Loading,
                Some(summary) => Self::Found {
                    counted: matches!(summary, FoundSummary::Counted { .. }),
                },
            },
        }
    }

    fn copy_y(self) -> f32 {
        match self {
            Self::Question { message: true } => 470.,
            Self::Question { message: false } => 430.,
            Self::Failed => FAILED_COPY_Y,
            Self::Loading | Self::Found { .. } => LOADING_COPY_Y,
        }
    }

    /// Where the page's action row starts on the shipped canvas.
    fn actions_y(self) -> Option<f32> {
        match self {
            Self::Question { .. } => Some(self.copy_y() + 130.),
            Self::Failed => Some(FAILED_ACTIONS_Y),
            Self::Found { .. } => Some(FOUND_ACTIONS_Y),
            Self::Loading => None,
        }
    }

    /// Whether a row ends above the action row. A layout too short for both
    /// keeps the actions.
    fn shows_row(self, layout: Layout, top: f32, height: f32) -> bool {
        self.actions_top(layout)
            .is_none_or(|actions| top + height <= actions)
    }

    /// The row top the lift keeps below the clock band's top, and the bottom
    /// of the page's last row.
    fn extent(self) -> (f32, f32) {
        match self {
            Self::Question { .. } => (PROGRESS_Y - 12., self.copy_y() + 130. + BUTTON_HEIGHT),
            Self::Failed => (HEADLINE_Y, FAILED_MESSAGE_Y + MESSAGE_HEIGHT),
            Self::Loading => (LOADING_HEADLINE_Y, LOADING_COPY_Y + COPY_HEIGHT),
            Self::Found { counted } => (
                if counted {
                    found_count_top(FOUND_LIFT_COUNT_SIZE)
                } else {
                    LOADING_HEADLINE_Y
                },
                FOUND_ACTIONS_Y + BUTTON_HEIGHT,
            ),
        }
    }

    /// How far the page's rows move up so its last row ends above the bottom
    /// edge. They never rise into the clock's band.
    fn lift(self, layout: Layout) -> f32 {
        let (top, bottom) = self.extent();
        (bottom + BOTTOM_MARGIN - layout.height).clamp(0., (top - BAND_TOP).max(0.))
    }

    /// The action row's top in the lifted rows. A layout too short for the
    /// lifted page still keeps the row on screen.
    fn actions_top(self, layout: Layout) -> Option<f32> {
        let lowest = layout.height + self.lift(layout) - BOTTOM_MARGIN - BUTTON_HEIGHT;
        Some(self.actions_y()?.min(lowest))
    }
}

fn content_width(layout: Layout) -> f32 {
    layout.width - 2. * left(layout)
}

/// The top of the Found count's line box, which keeps the shipped baseline
/// above the rule at every size.
fn found_count_top(size: f32) -> f32 {
    FOUND_COUNT_Y + (FOUND_COUNT_SIZE - size) * FOUND_COUNT_BASELINE
}

/// The Found count's size: the shipped one, or smaller so the count keeps to
/// one line in the column. On a page lifted up a short layout it also stays
/// under the clock band's top and beside the clock.
fn found_count_size(layout: Layout, window: &Window, channels: u64) -> f32 {
    let top = FOUND_COUNT_Y - Page::Found { counted: true }.lift(layout);
    let room = if top < BAND_TOP + TOOLBAR_HEIGHT {
        let clock = layout.width - GUTTER - clock_width(layout, window);
        content_width(layout).min(clock - FOUND_CLOCK_GAP - left(layout))
    } else {
        content_width(layout)
    };
    let tallest = FOUND_COUNT_SIZE - (BAND_TOP - top).max(0.) / FOUND_COUNT_BASELINE;
    let width = measure_in(
        layout,
        window,
        SAIRA_NUMBER,
        &channels.to_string().into(),
        FOUND_COUNT_SIZE,
        250.,
    );
    (FOUND_COUNT_SIZE * room / width).min(tallest)
}

/// The size that keeps the line under the Found count to one line.
fn found_line_size(layout: Layout, window: &Window, line: &SharedString) -> f32 {
    let width = measure_in(layout, window, SAIRA_TITLE, line, FOUND_LINE_SIZE, 650.);
    (FOUND_LINE_SIZE * (content_width(layout) - FOUND_INSET) / width).min(FOUND_LINE_SIZE)
}

fn field_width(layout: Layout, filled: bool) -> f32 {
    if filled {
        content_width(layout) - CLEAR_WIDTH - CLEAR_GAP
    } else {
        content_width(layout)
    }
}

/// The control under a point in layout units, mirroring `render`.
pub(in super::super) fn setup_hit(
    layout: Layout,
    window: &Window,
    panel: &SetupPanel<'_>,
    [x, y]: [f32; 2],
) -> Option<SetupControl> {
    let [field_row, actions] = panel.setup.rows(panel.draft);
    let page = Page::of(panel.setup);
    let y = y + page.lift(layout);
    let x = x - left(layout);
    let filled = field_row.contains(&SetupControl::Clear);
    let within = |top: f32, height: f32| (top..top + height).contains(&y);
    if !field_row.is_empty() && within(FIELD_Y, FIELD_HEIGHT) {
        let width = field_width(layout, filled);
        if (0. ..width).contains(&x) {
            return Some(SetupControl::Field);
        }
        let clear = width + CLEAR_GAP;
        return (filled && (clear..clear + CLEAR_WIDTH).contains(&x))
            .then_some(SetupControl::Clear);
    }
    if !within(page.actions_top(layout)?, BUTTON_HEIGHT) {
        return None;
    }
    let mut left = if panel.setup.step() == SetupStep::Found {
        FOUND_INSET
    } else {
        0.
    };
    for &control in actions {
        let label = action_label(control, panel.setup.guide_ready());
        let width = measure_in(layout, window, SAIRA, &label.into(), 24., 600.) + 60.;
        if (left..left + width).contains(&x) {
            return Some(control);
        }
        left += width + 18.;
    }
    None
}

/// Physical x, y, width and height of the text inside the Setup field.
pub(in super::super) fn setup_editor_rect(
    layout: Layout,
    pixel_scale: f32,
    setup: &Setup,
    filled: bool,
) -> Option<[i32; 4]> {
    let field_y = FIELD_Y - Page::of(setup).lift(layout);
    let height = FIELD_HEIGHT.min(layout.height - field_y);
    if height <= 0. {
        return None;
    }
    let scale = layout.unit * pixel_scale;
    let inset = FIELD_BORDER + FIELD_PADDING;
    Some([
        ((left(layout) + inset) * scale).round() as i32,
        (field_y * scale).round() as i32,
        ((field_width(layout, filled) - 2. * inset) * scale).round() as i32,
        (height * scale).round() as i32,
    ])
}

pub(in super::super) fn render(layout: Layout, window: &Window, panel: SetupPanel<'_>) -> Div {
    let page = Page::of(panel.setup);
    let lift = page.lift(layout);
    // The page's rows, in shipped positions, lifted to end above the bottom edge.
    let rows = layout.rect(0., -lift, layout.width, layout.height + lift);
    let rows = match panel.setup.step() {
        SetupStep::Channels => rows.children(question(
            layout,
            &panel,
            Question {
                step: 0,
                headline: "Where do your channels come from?",
                placeholder: "Enter the M3U address",
                copy: "Your TV provider gives you this as an M3U link. Zippa loads \
                       your channels from it and keeps the address on this device.",
                filled: panel.draft.has_m3u,
            },
        )),
        SetupStep::Guide => rows.children(question(
            layout,
            &panel,
            Question {
                step: 1,
                headline: "Add programme times?",
                placeholder: "Enter the XMLTV address",
                copy: "A guide source shows what is on now and next. \
                       You can add it later in Sources.",
                filled: panel.draft.has_epg,
            },
        )),
        SetupStep::Loading => rows.children(loading(layout)),
        SetupStep::Failed(reason) => rows
            .child(headline(layout, HEADLINE_Y, "Couldn’t load your channels"))
            .child(copy(layout, FAILED_COPY_Y, failure_copy(reason)))
            .children(
                page.actions_top(layout)
                    .map(|top| buttons(layout, top, &panel)),
            )
            .children(
                panel
                    .setup
                    .message()
                    .map(|message| message_line(layout, FAILED_MESSAGE_Y, message)),
            ),
        SetupStep::Found => match panel.setup.summary() {
            None => rows.children(loading(layout)),
            Some(summary) => rows.children(found(layout, window, summary, &panel)),
        },
    };
    div()
        .size_full()
        .relative()
        .overflow_hidden()
        .bg(rgb(INK))
        .text_color(rgb(TEXT))
        .font_family(SAIRA)
        .child(clock(layout, panel.now))
        .child(rows)
}

fn clock_width(layout: Layout, window: &Window) -> f32 {
    measure_in(layout, window, SAIRA_CLOCK, &"00:00".into(), 30., 600.)
}

fn clock(layout: Layout, now: DateTime<FixedOffset>) -> Div {
    layout
        .rect(layout.width - GUTTER - 200., BAND_TOP, 200., TOOLBAR_HEIGHT)
        .flex()
        .items_center()
        .justify_end()
        .child(
            layout
                .text(SAIRA_CLOCK, 30., 30., 600.)
                .child(clock_time(now.to_utc())),
        )
}

struct Question {
    step: usize,
    headline: &'static str,
    placeholder: &'static str,
    copy: &'static str,
    filled: bool,
}

fn question(layout: Layout, panel: &SetupPanel<'_>, question: Question) -> Vec<Div> {
    let focus = panel.setup.focus();
    let message = panel.setup.message();
    let page = Page::Question {
        message: message.is_some(),
    };
    let width = field_width(layout, question.filled);
    let field_focus = focus == SetupControl::Field;
    let mut parts = vec![
        progress(layout, question.step),
        headline(layout, HEADLINE_Y, question.headline),
        layout
            .rect(left(layout), FIELD_Y, width, FIELD_HEIGHT)
            .rounded(layout.px(12.))
            .bg(rgb(CELL))
            .border(layout.px(if field_focus { FIELD_BORDER } else { 1.5 }))
            .border_color(if field_focus {
                rgb(ACCENT)
            } else {
                rgba(FAINT)
            })
            .flex()
            .items_center()
            .px(layout.px(FIELD_PADDING + if field_focus { 0. } else { 1.5 }))
            .when(!panel.editing, |field| {
                field.child(
                    layout
                        .text(SAIRA, 32., 40., 400.)
                        .text_color(if question.filled {
                            rgb(TEXT)
                        } else {
                            rgba(MUTE)
                        })
                        .truncate()
                        .child(if question.filled {
                            "Address entered"
                        } else {
                            question.placeholder
                        }),
                )
            }),
    ];
    if question.filled {
        let clear_focus = focus == SetupControl::Clear;
        parts.push(
            layout
                .rect(
                    left(layout) + width + CLEAR_GAP,
                    FIELD_Y,
                    CLEAR_WIDTH,
                    FIELD_HEIGHT,
                )
                .rounded(layout.px(12.))
                .bg(rgb(if clear_focus { ACCENT } else { PLATE }))
                .text_color(rgb(if clear_focus { ON_ACCENT } else { TEXT }))
                .flex()
                .items_center()
                .justify_center()
                .child(layout.text(SAIRA, 26., 32., 600.).child("Clear")),
        );
    }
    if let Some(message) = message {
        parts.push(message_line(layout, 412., message));
    }
    parts.push(copy(layout, page.copy_y(), question.copy));
    parts.extend(
        page.actions_top(layout)
            .map(|top| buttons(layout, top, panel)),
    );
    parts
}

fn progress(layout: Layout, step: usize) -> Div {
    let segment = |index: usize| {
        let fill = match index.cmp(&step) {
            std::cmp::Ordering::Less => ACCENT_ELAPSED,
            std::cmp::Ordering::Equal => ACCENT,
            std::cmp::Ordering::Greater => PLATE,
        };
        div()
            .w(layout.px(150.))
            .h(layout.px(6.))
            .rounded_full()
            .bg(rgb(fill))
    };
    layout
        .rect(left(layout), PROGRESS_Y - 12., 600., 30.)
        .flex()
        .items_center()
        .gap(layout.px(10.))
        .child(segment(0))
        .child(segment(1))
        .child(
            layout
                .text(SAIRA, 22., 30., 500.)
                .text_color(rgba(MUTE))
                .ml(layout.px(18.))
                .child(format!("{} of 2", step + 1)),
        )
}

/// The headline's size and line height. A column too narrow for the shipped
/// one-line headline sets it smaller, in up to two lines above the next row.
fn headline_type(layout: Layout) -> (f32, f32) {
    let width = content_width(layout);
    if width >= HEADLINE_LINE_WIDTH {
        (96., 104.)
    } else {
        let size = (width / 18.).clamp(48., 68.);
        (size, size + 6.)
    }
}

fn headline(layout: Layout, top: f32, text: &'static str) -> Div {
    let (size, line) = headline_type(layout);
    layout
        .rect(left(layout), top, content_width(layout), 2. * line)
        .child(layout.text(SAIRA_PREVIEW, size, line, 700.).child(text))
}

fn copy_width(layout: Layout) -> f32 {
    COPY_WIDTH.min(content_width(layout))
}

fn copy(layout: Layout, top: f32, text: &'static str) -> Div {
    layout
        .rect(left(layout), top, copy_width(layout), COPY_HEIGHT)
        .child(
            layout
                .text(SAIRA, 27., 40., 400.)
                .text_color(rgba(DIM))
                .child(text),
        )
}

fn message_line(layout: Layout, top: f32, message: SetupMessage) -> Div {
    layout
        .rect(left(layout), top, content_width(layout), MESSAGE_HEIGHT)
        .child(
            layout
                .text(SAIRA, 24., 34., 600.)
                .text_color(rgb(ERROR))
                .child(message_copy(message)),
        )
}

/// The step's actions, as the Setup state machine lists them.
fn buttons(layout: Layout, top: f32, panel: &SetupPanel<'_>) -> Div {
    let focus = panel.setup.focus();
    let ready = panel.setup.guide_ready();
    let enabled = !panel.saving && (panel.setup.step() != SetupStep::Found || ready);
    layout
        .rect(left(layout), top, content_width(layout), BUTTON_HEIGHT)
        .flex()
        .gap(layout.px(18.))
        .children(panel.setup.rows(panel.draft)[1].iter().map(|&control| {
            let focused = control == focus;
            let label = if panel.saving && focused {
                "Checking…"
            } else {
                action_label(control, ready)
            };
            button(layout, label, focused, enabled)
        }))
}

const fn action_label(control: SetupControl, guide_ready: bool) -> &'static str {
    match control {
        SetupControl::Next => "Next",
        SetupControl::Skip => "Skip for now",
        SetupControl::Load => "Load channels",
        SetupControl::TryAgain => "Try again",
        SetupControl::ChangeSources => "Change sources",
        SetupControl::OpenGuide if guide_ready => "Open the guide",
        SetupControl::OpenGuide => "Finishing the guide…",
        SetupControl::Field | SetupControl::Clear => "",
    }
}

fn button(layout: Layout, label: &'static str, focused: bool, enabled: bool) -> Div {
    layout
        .text(SAIRA, 24., 32., 600.)
        .h(layout.px(BUTTON_HEIGHT))
        .px(layout.px(30.))
        .rounded_full()
        .flex()
        .items_center()
        .bg(rgb(if focused { ACCENT } else { PLATE }))
        .text_color(rgb(if focused { ON_ACCENT } else { TEXT }))
        .when(!enabled, |button| button.opacity(0.6))
        .child(label)
}

fn sweep(layout: Layout) -> impl IntoElement {
    let half = |left: bool| {
        let (from, to) = if left {
            (rgba(ACCENT << 8), rgb(ACCENT))
        } else {
            (rgb(ACCENT), rgba(ACCENT << 8))
        };
        div()
            .w(layout.px(SWEEP_WIDTH / 2.))
            .h_full()
            .bg(linear_gradient(
                90.,
                linear_color_stop(from, 0.),
                linear_color_stop(to, 1.),
            ))
    };
    layout
        .rect(-SWEEP_WIDTH, SWEEP_Y, SWEEP_WIDTH, 2.)
        .flex()
        .child(half(true))
        .child(half(false))
        .with_animation(
            ElementId::Name("setup-sweep".into()),
            Animation::new(Duration::from_millis(1600))
                .repeat()
                .with_max_fps(30.),
            move |line, delta| {
                line.left(layout.px(-SWEEP_WIDTH + delta * (layout.width + SWEEP_WIDTH)))
            },
        )
}

fn loading(layout: Layout) -> Vec<gpui::AnyElement> {
    vec![
        headline(layout, LOADING_HEADLINE_Y, "Loading your channels").into_any_element(),
        sweep(layout).into_any_element(),
        copy(
            layout,
            LOADING_COPY_Y,
            "Zippa is reading your channel source for the first time. \
             Large lists can take a minute.",
        )
        .into_any_element(),
    ]
}

fn found(
    layout: Layout,
    window: &Window,
    summary: &FoundSummary,
    panel: &SetupPanel<'_>,
) -> Vec<gpui::AnyElement> {
    let page = Page::Found {
        counted: matches!(summary, FoundSummary::Counted { .. }),
    };
    let action = page
        .actions_top(layout)
        .map(|top| buttons(layout, top, panel).ml(layout.px(FOUND_INSET)));
    let rule = layout
        .rect(0., SWEEP_Y, layout.width, 2.)
        .bg(linear_gradient(
            90.,
            linear_color_stop(rgba(ACCENT << 8), 0.),
            linear_color_stop(rgba(ACCENT << 8 | 0x99), 1.),
        ));
    let FoundSummary::Counted {
        channels,
        groups,
        first,
    } = summary
    else {
        return vec![
            rule.into_any_element(),
            headline(layout, LOADING_HEADLINE_Y, "Your channels are ready").into_any_element(),
        ]
        .into_iter()
        .chain(action.map(IntoElement::into_any_element))
        .collect();
    };
    let total = *channels;
    // The figures are tabular, so every number of the roll-up fits too.
    let size = found_count_size(layout, window, total);
    // Rolls up once per counted generation. The id keeps the finished state
    // across later frames.
    let generation = panel
        .setup
        .summary_generation()
        .map_or(0, |generation| generation.get());
    let count = layout
        .rect(
            left(layout),
            found_count_top(size),
            content_width(layout),
            size,
        )
        .whitespace_nowrap()
        .with_animation(
            ElementId::Name(format!("setup-found-count-{generation}").into()),
            Animation::new(Duration::from_millis(1200)).with_easing(ease_out_quint()),
            move |count, delta| {
                let shown = (total as f64 * f64::from(delta)).round() as u64;
                count.child(
                    layout
                        .text(SAIRA_NUMBER, size, size, 250.)
                        .child(shown.to_string()),
                )
            },
        );
    let more = groups.saturating_sub(first.len());
    let line = found_line(total, *groups);
    let line_size = found_line_size(layout, window, &line);
    // A narrow column shows the names that fit on the one line. The rest wrap
    // out of the row, so the column's edge never cuts an entry.
    let names = layout
        .rect(
            left(layout) + FOUND_INSET,
            FOUND_NAMES_Y,
            content_width(layout) - FOUND_INSET,
            FOUND_NAMES_HEIGHT,
        )
        .overflow_hidden()
        .flex()
        .flex_wrap()
        .gap(layout.px(34.))
        .text_size(layout.px(26.))
        .line_height(layout.px(36.))
        .children(first.iter().map(|(name, count)| {
            // Provider names can be long. Each keeps a bounded, single-line slot.
            div()
                .flex()
                .flex_none()
                .gap(layout.px(8.))
                .font_weight(gpui::FontWeight(600.))
                .text_color(rgba(DIM))
                .child(div().max_w(layout.px(GROUP_NAME_WIDTH)).truncate().child(
                    if name.is_empty() {
                        "Ungrouped".to_owned()
                    } else {
                        name.clone()
                    },
                ))
                .child(
                    div()
                        .font_weight(gpui::FontWeight(400.))
                        .text_color(rgba(MUTE))
                        .child(count.to_string()),
                )
        }))
        .when(more > 0, |names| {
            names.child(
                div()
                    .text_color(rgba(MUTE))
                    .child(format!("and {more} more")),
            )
        });
    let subtitle = layout
        .rect(
            left(layout) + FOUND_INSET,
            FOUND_LINE_Y,
            content_width(layout) - FOUND_INSET,
            FOUND_LINE_HEIGHT,
        )
        .whitespace_nowrap()
        .child(layout.text(SAIRA_TITLE, line_size, 68., 650.).child(line));
    let shown = [
        (FOUND_LINE_Y, FOUND_LINE_HEIGHT, subtitle),
        (FOUND_NAMES_Y, FOUND_NAMES_HEIGHT, names),
    ]
    .into_iter()
    .filter(|&(top, height, _)| page.shows_row(layout, top, height))
    .map(|(_, _, row)| row.into_any_element());
    vec![rule.into_any_element(), count.into_any_element()]
        .into_iter()
        .chain(shown)
        .chain(action.map(IntoElement::into_any_element))
        .collect()
}

/// The line under the big count, which supplies the number of channels.
fn found_line(channel_count: u64, group_count: usize) -> SharedString {
    let channels = if channel_count == 1 {
        "channel"
    } else {
        "channels"
    };
    let groups = if group_count == 1 { "group" } else { "groups" };
    format!("{channels} in {group_count} {groups}").into()
}

const fn failure_copy(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::Unreachable => {
            "Zippa couldn’t reach the channel source. Check the address and this TV’s network connection."
        }
        FailureReason::Interrupted => {
            "The download stopped before it finished. Try again in a moment."
        }
        FailureReason::Refused => {
            "The channel source refused the request. Check the address with your TV provider."
        }
        FailureReason::TimedOut => {
            "The channel source took too long to answer. Try again in a moment."
        }
        FailureReason::NotChannelList => {
            "The address didn’t return an M3U channel list. Check that it is the M3U link from your provider."
        }
        FailureReason::NoChannels => "The channel list has no channels Zippa can play.",
        FailureReason::TooLarge => "The channel list is too large for this TV.",
        FailureReason::Storage => {
            "Zippa couldn’t store the channels on this TV. Try again, or restart the TV if it keeps happening."
        }
    }
}

const fn message_copy(message: SetupMessage) -> &'static str {
    match message {
        SetupMessage::InvalidM3u | SetupMessage::InvalidEpg => {
            "Enter a full web address that starts with http:// or https://."
        }
        SetupMessage::SaveFailed => "Couldn’t save the sources. Try again.",
        SetupMessage::KeyboardUnavailable => "Couldn’t open the keyboard.",
        SetupMessage::SavedAddressesUnavailable => {
            "Couldn’t read the saved addresses. Enter them again."
        }
        SetupMessage::RetryUnavailable => "Couldn’t start loading. Try again.",
        SetupMessage::DraftUnavailable => "Couldn’t open the address editor.",
    }
}

#[cfg(test)]
mod tests {
    use gpui::{px, size};

    use super::*;
    use crate::{
        FormFactor, Insets,
        guide_view::{PocketMode, Profile},
    };

    /// Setup's region on a phone with its status bar and gesture or cutout insets.
    fn phone(width: f32, height: f32) -> Layout {
        let insets = if width < height {
            Insets {
                top: 32.,
                bottom: 24.,
                ..Insets::default()
            }
        } else {
            Insets {
                top: 24.,
                left: 32.,
                ..Insets::default()
            }
        };
        phone_inset(width, height, insets)
    }

    fn phone_inset(width: f32, height: f32, insets: Insets) -> Layout {
        let profile = Profile::select(FormFactor::Handheld, (width, height), None);
        let layout = Layout::placed(
            profile,
            size(px(width), px(height)),
            insets,
            PocketMode::Guide,
        );
        layout.region(layout.m.safe)
    }

    #[test]
    fn setup_fits_a_phone_in_portrait_and_landscape() {
        for (layout, name) in [
            (phone(412., 915.), "portrait"),
            (phone(915., 412.), "landscape"),
        ] {
            // The column and its copy keep inside the gutters.
            let (left, width) = (left(layout), content_width(layout));
            assert!(left >= POCKET_GUTTER, "{name}");
            assert!(
                left + width <= layout.width - POCKET_GUTTER + 0.01,
                "{name}"
            );
            assert!(copy_width(layout) <= width, "{name}");
            // A two-line headline ends above the field.
            let (_, line) = headline_type(layout);
            assert!(HEADLINE_Y + 2. * line <= FIELD_Y, "{name}");

            for page in [
                Page::Question { message: false },
                Page::Question { message: true },
                Page::Failed,
                Page::Loading,
                Page::Found { counted: true },
                Page::Found { counted: false },
            ] {
                let lift = page.lift(layout);
                let (top, bottom) = page.extent();
                assert!(top - lift >= BAND_TOP, "{name} {page:?}");
                assert!(bottom - lift <= layout.height, "{name} {page:?}");
                // Continue and the other actions keep their place under the
                // page's rows and stay on screen.
                assert_eq!(
                    page.actions_top(layout),
                    page.actions_y(),
                    "{name} {page:?}"
                );
                if let Some(actions) = page.actions_top(layout) {
                    let on_screen = actions - lift;
                    assert!(on_screen >= 0., "{name} {page:?}");
                    assert!(
                        on_screen + BUTTON_HEIGHT <= layout.height,
                        "{name} {page:?}"
                    );
                }
            }
        }
    }

    /// Android's smallest resizable window, under a status bar.
    fn split_screen(bottom: f32) -> Layout {
        let insets = Insets {
            top: 24.,
            bottom,
            ..Insets::default()
        };
        phone_inset(640., 220., insets)
    }

    #[test]
    fn found_drops_only_the_rows_its_actions_would_reach() {
        for (layout, line, names) in [
            (phone(412., 915.), true, true),
            (phone(800., 360.), true, true),
            (phone(640., 320.), true, true),
            (split_screen(0.), true, false),
            (split_screen(24.), false, false),
        ] {
            let page = Page::Found { counted: true };
            let shows = |top, height| page.shows_row(layout, top, height);
            assert_eq!(shows(FOUND_LINE_Y, FOUND_LINE_HEIGHT), line);
            assert_eq!(shows(FOUND_NAMES_Y, FOUND_NAMES_HEIGHT), names);
        }
    }

    /// Runs a check against the shipped fonts' own metrics.
    #[cfg(target_os = "linux")]
    fn with_shipped_fonts(check: impl FnOnce(&Window)) {
        let fonts = gpui_wgpu::CosmicTextSystem::new_without_system_fonts("Sparrow Guide 92");
        let mut cx = gpui::TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            std::sync::Arc::new(fonts),
        );
        cx.update(|cx| crate::guide_fonts::register(cx));
        cx.add_empty_window().update(|window, _| check(window));
        cx.quit();
    }

    #[cfg(target_os = "linux")]
    fn desktop(width: f32, height: f32, previous: Option<Profile>) -> Layout {
        let profile = Profile::select(FormFactor::Desktop, (width, height), previous);
        Layout::new(profile, size(px(width), px(height)))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn found_rows_fit_every_layout_and_count() {
        let resized = desktop(900., 520., None).profile;
        with_shipped_fonts(|window| {
            for (layout, name) in [
                (phone(412., 915.), "portrait"),
                (phone(360., 800.), "narrow portrait"),
                (phone(320., 640.), "narrowest portrait"),
                (phone(915., 412.), "landscape"),
                (phone(800., 360.), "short landscape"),
                (phone(640., 320.), "shortest landscape"),
                (split_screen(0.), "split screen"),
                (split_screen(24.), "split screen between bars"),
                (phone(800., 1280.), "tablet"),
                (desktop(480., 900., None), "desktop Pocket"),
                // Short of the class edge, so still Desktop while resizing.
                (desktop(876., 496., Some(resized)), "smallest desktop"),
                (desktop(1280., 720., None), "desktop"),
                (Layout::new(Profile::Tv, size(px(960.), px(540.))), "TV"),
            ] {
                let page = Page::Found { counted: true };
                let width = content_width(layout);
                let clock = clock_width(layout, window);
                for channels in [1, 97, 999, 6_579, 12_345, 100_000, 1_234_567] {
                    let count = found_count_size(layout, window, channels);
                    let shown = channels.to_string().into();
                    let drawn = measure_in(layout, window, SAIRA_NUMBER, &shown, count, 250.);
                    assert!(drawn <= width + 0.1, "{name} {channels}: {drawn} > {width}");
                    let top = found_count_top(count);
                    let on_screen = top - page.lift(layout);
                    assert!(on_screen >= BAND_TOP - 0.01, "{name} {channels}");
                    if on_screen < BAND_TOP + TOOLBAR_HEIGHT {
                        let right = left(layout) + drawn;
                        assert!(
                            right <= layout.width - GUTTER - clock,
                            "{name} {channels}: meets the clock"
                        );
                    }
                    assert!(top + count <= SWEEP_Y, "{name} {channels}");
                }
                for groups in [1, 97, 999, 12_345] {
                    let line = found_line(6_579, groups);
                    let line_size = found_line_size(layout, window, &line);
                    let drawn = measure_in(layout, window, SAIRA_TITLE, &line, line_size, 650.);
                    assert!(drawn <= width - FOUND_INSET + 0.1, "{name} {groups} groups");
                }
                let actions = page.actions_top(layout).unwrap();
                assert!(actions >= SWEEP_Y, "{name}");
                let bottom = actions + BUTTON_HEIGHT - page.lift(layout);
                assert!(bottom <= layout.height, "{name}");
            }
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn found_keeps_the_shipped_type_where_it_fits() {
        with_shipped_fonts(|window| {
            for (layout, channels, name) in [
                (phone(412., 915.), 999, "portrait"),
                (phone(915., 412.), 100_000, "landscape"),
                (desktop(900., 520., None), 100_000, "compact desktop"),
                (desktop(1280., 720., None), 100_000, "desktop"),
                (
                    Layout::new(Profile::Tv, size(px(1920.), px(1080.))),
                    1_234_567,
                    "TV",
                ),
            ] {
                let count = found_count_size(layout, window, channels);
                assert_eq!(count, FOUND_COUNT_SIZE, "{name}");
                assert_eq!(found_count_top(count), FOUND_COUNT_Y, "{name}");
                let line = found_line(channels, 97);
                let line_size = found_line_size(layout, window, &line);
                assert_eq!(line_size, FOUND_LINE_SIZE, "{name}");
            }
        });
    }

    #[test]
    fn television_keeps_the_shipped_setup_rows() {
        let tv = Layout::new(Profile::Tv, size(px(1920.), px(1080.)));
        assert_eq!(left(tv), 160.);
        assert_eq!(headline_type(tv), (96., 104.));
        assert_eq!(copy_width(tv), COPY_WIDTH);
        for page in [
            Page::Question { message: true },
            Page::Failed,
            Page::Found { counted: true },
        ] {
            assert_eq!(page.lift(tv), 0.);
            assert_eq!(page.actions_top(tv), page.actions_y());
        }
    }
}
