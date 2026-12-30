pub mod ambient;
mod arrival;
mod backdrop;
pub(crate) mod band;
pub mod board;
pub mod channel_icon;
pub(crate) mod group_slide;
pub(crate) mod groups;
pub(crate) mod home;
pub mod icons;
pub(crate) mod interests;
pub(crate) mod lane;
pub mod layout;
pub mod minute;
pub(crate) mod navigation;
mod page;
mod playback;
pub mod playing_marker;
mod pocket;
pub(crate) mod search_panel;
mod setup;
mod sources;
mod sources_mark;
pub(crate) mod sport_art;
mod text_field;
pub(crate) mod timeline;

use crate::Guide;
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
pub use layout::Layout;
use rune::{Anim, Cx, El, Spring};
use sparrow_core::GuideProgramme;
use sparrow_installed_catalog::GuideBackdrop;
use sparrow_language::{Language, Text, say, text};

pub const INK: u32 = 0x100f1e;
pub const SCRIM: u32 = 0x090812;
pub const PANEL: u32 = 0x171527;
pub const CELL: u32 = 0x1c1b31;
pub const WASH: u32 = 0x514380;
pub const CARD_HOVER: u32 = 0x24223c;
pub const CELL_ELAPSED: u32 = 0x2b2947;
pub const PLATE: u32 = 0x383353;
pub const FOCUSED_PLATE: u32 = 0x584c7a;
pub const TEXT: u32 = 0xeef3f8;
/// Supporting text on top of artwork and coloured panels.
pub const SECONDARY: u32 = TEXT << 8 | 0xe6;
pub const DIM: u32 = TEXT << 8 | 0xb8;
pub const MUTE: u32 = TEXT << 8 | 0x94;
pub const FAINT: u32 = TEXT << 8 | 0x1f;
pub const ACCENT: u32 = 0xd1c1ff;
pub const PROGRESS: u32 = 0xff986a;
pub const ACCENT_ELAPSED: u32 = 0xb29af4;
pub const ON_ACCENT: u32 = 0x191332;
pub const ON_ACCENT_DIM: u32 = ON_ACCENT << 8 | 0xcc;
/// A control under the pointer on Desktop.
pub const CELL_HOVER: u32 = 0x3c345d;
pub const HOVER_EDGE: u32 = ACCENT << 8 | 0x47;

pub const SAIRA: &str = "Sparrow Guide 92";
pub const SAIRA_PREVIEW: &str = "Sparrow Guide 72";
pub const SAIRA_TITLE: &str = "Sparrow Guide 80";
pub const SAIRA_NOTICE: &str = "Sparrow Guide 84";
pub const SAIRA_CLOCK: &str = "Sparrow Guide 100";
pub const SAIRA_NUMBER: &str = "Sparrow Guide 110";

fn group_name(source_name: &str, language: Language) -> &str {
    if source_name.is_empty() {
        sparrow_tv_guide::names::UNGROUPED.get(language)
    } else {
        source_name
    }
}

const ERROR: u32 = 0xff8a75;

const HOME: Text = text("Home", "Hem");
const GUIDE: Text = text("Guide", "Guide");
const SEARCH: Text = text("Search", "Sök");
const SETTINGS: Text = text("Settings", "Inställningar");
const CHOOSE_GROUPS: Text = text("Choose groups", "Välj grupper");
const TRY_AGAIN: Text = text("Try again", "Försök igen");
const FULLSCREEN: Text = text("Fullscreen", "Helskärm");
const NO_GUIDE_DATA: Text = text(
    "No guide data. The channel still plays.",
    "Ingen programinfo. Kanalen kan ändå ses.",
);

trait ControlStyle {
    fn pressable(self) -> Self;
    fn control_hover(self) -> Self;
}
impl ControlStyle for El {
    fn pressable(self) -> Self {
        self.press_brightness(0.94)
    }
    fn control_hover(self) -> Self {
        self.hover_fill(rune::Color::srgb(CELL_HOVER))
    }
}

fn programme_title(programme: &GuideProgramme) -> String {
    if programme.title_truncated() {
        format!("{}…", programme.title())
    } else {
        programme.title().into()
    }
}

/// Fast `HH:MM` formatter that resolves each instant's local timezone offset (preserving DST
/// transitions) while avoiding `chrono::format` overhead.
pub(super) fn clock_time(instant: DateTime<Utc>) -> String {
    let local = instant.with_timezone(&Local);
    let h = local.hour();
    let m = local.minute();
    let bytes = [
        b'0' + (h / 10) as u8,
        b'0' + (h % 10) as u8,
        b':',
        b'0' + (m / 10) as u8,
        b'0' + (m % 10) as u8,
    ];
    String::from_utf8(bytes.to_vec()).unwrap_or_default()
}

/// Such as `Sat 4`.
fn short_weekday(day: &impl Datelike, language: Language) -> String {
    let weekday = day.weekday();
    let name = match language {
        Language::English => return format!("{weekday} {}", day.day()),
        Language::Swedish => ["mån", "tis", "ons", "tors", "fre", "lör", "sön"],
    };
    format!(
        "{} {}",
        name[weekday.num_days_from_monday() as usize],
        day.day()
    )
}

/// Such as `4 Jan`.
fn short_date(day: &impl Datelike, language: Language) -> String {
    let months = match language {
        Language::English => [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ],
        Language::Swedish => [
            "jan", "feb", "mars", "apr", "maj", "juni", "juli", "aug", "sep", "okt", "nov", "dec",
        ],
    };
    format!("{} {}", day.day(), months[day.month0() as usize])
}

/// Rune fades and springs every change after a key or click. The Guide moves only
/// where an element asks: a [`stage`] lets its children's transitions play.
fn still(el: El) -> El {
    el.instant_changes()
        .motion(Spring::NONE)
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
}

/// Keep this mounted from the first frame. An element inside it plays its own
/// transition when it comes and goes, so mark the element itself with
/// `instant_changes` to keep its contents still.
fn stage(key: &'static str) -> El {
    rune::el()
        .key(key)
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .animated_changes()
}

/// A press on a backdrop, scrim or panel behind the controls. It keeps the arrow,
/// since [`view`] gives everything else that takes a press the hand.
pub(crate) trait Backdrop {
    fn on_backdrop_press<M>(self, handler: impl rune::IntoPressHandler<M>) -> Self;
}
impl Backdrop for El {
    fn on_backdrop_press<M>(self, handler: impl rune::IntoPressHandler<M>) -> Self {
        self.cursor(rune::Cursor::Default).on_press(handler)
    }
}

pub(crate) fn view(s: &Guide, cx: &mut Cx<Guide>) -> El {
    cx.press_cursor(rune::Cursor::Pointer);
    let l = s.layout;
    let searching = s.search.flow.is_open();
    let calm = s.source.sheet.is_some()
        || searching
        || s.interests().is_some()
        || cx.is_reduced_motion()
        || s.screen.group_chooser().is_some();
    let [grown, chrome] = s.playback.growth.shown(cx.is_reduced_motion());
    let uncovered = (1. - grown * 1.45).max(0.);
    let mut root = rune::el()
        .key("guide")
        .w_full()
        .h_full()
        .clip_soft(0.)
        .on_layout_tx(move |s: &mut Guide, [_, _, w, h], tx| {
            s.resize((w, h), tx);
        });
    let home = s.home_open();
    if home || s.backdrop() == GuideBackdrop::Flat || uncovered < 1. || s.setup.is_some() {
        root = root.fill(rune::Color::srgb(INK));
    }
    root = still(root);
    let mut backdrop_stage = stage("backdrop");
    if !home {
        backdrop_stage = backdrop_stage.child(backdrop::render(s, l, calm));
    }
    if uncovered < 1. {
        backdrop_stage = backdrop_stage.opacity(uncovered);
    }
    root = root.child(backdrop_stage);
    if s.form == sparrow_guide_session::FormFactor::Handheld {
        let [top, right, bottom, left] = cx.safe_area();
        let insets = sparrow_guide_session::Insets {
            top,
            right,
            bottom,
            left,
            ime: cx.keyboard_inset(),
        };
        let size = cx.window_size();
        // Keep the placement slot mounted so IME changes never move the
        // focused editor to a different position in the element tree.
        let mut placement = rune::el().absolute(0., 0.);
        if l.insets != insets
            || l.pocket()
                .is_some_and(|p| p.mode != s.pocket_mode(l.profile))
        {
            placement = placement.child(rune::el().key("pocket-placement").on_mount(
                move |s: &mut Guide, tx| {
                    s.layout.geometry.insets = insets;
                    s.resize(size, tx);
                },
            ));
        }
        root = root.child(placement);
    }
    // Pocket layouts shrink to make room for the keyboard. It covers the others.
    let keyboard = if l.pocket().is_none() {
        cx.keyboard_inset() / l.unit
    } else {
        0.
    };
    if let Some(setup) = &s.setup {
        return root.child(setup::render(s, setup, calm, keyboard));
    }
    let loading = s.screen.notice() == Some(sparrow_tv_guide::guide_screen::ScreenNotice::Loading);
    if !s.band.presented && loading || s.home_undecided() {
        return root.child(arrival::loading(s, l));
    }
    let mut ambient = stage("ambient");
    if uncovered < 1. {
        ambient = ambient.opacity(uncovered);
    }
    if !home && !s.fullscreen() && s.playback.shown().is_some() && s.ambient_light() {
        ambient = s.playback.ambient.paint(ambient, l, s.playback.stage());
    }
    if l.pocket()
        .is_some_and(|p| p.mode == layout::PocketMode::Watch)
    {
        return playback::render(root.child(ambient), s, cx.is_reduced_motion());
    }
    let mut guide = rune::el()
        .key(if home { "home" } else { "guide-content" })
        .absolute(0., 0.)
        .w_full()
        .h_full();
    if uncovered < 1. {
        guide = guide.opacity(uncovered);
    }
    guide = if home {
        guide.child(home::render(s))
    } else {
        guide_content(guide, s, calm).child(ambient)
    };
    let content = rune::el().key("content").w_full().h_full();
    // The picture is a hole in what is drawn before it.
    let mut content = if s.home_over_picture() {
        if s.fullscreen() {
            guide = guide.inert();
        }
        playback::render(content, s, cx.is_reduced_motion()).child(guide)
    } else {
        playback::render(content.child(guide), s, cx.is_reduced_motion())
    };
    if home && !s.fullscreen() {
        // It comes back when the picture is in its place.
        content = content.child(home::front(s, cx.is_reduced_motion()).opacity(chrome));
    }
    if s.source.sheet.is_some() || searching || s.interests().is_some() {
        content = content.inert();
    }
    if s.screen.group_chooser().is_some() {
        let sheet = l.region(l.m.sheet);
        root = root
            .child(content.inert())
            .child(sheet.place(groups::render(s, sheet)));
    } else {
        root = root.child(content);
    }
    if let Some(sheet) = &s.source.sheet {
        root = root.child(sources::render(s, sheet, keyboard));
    } else if searching {
        root = root.child(search_panel::render(s, keyboard).key("search-layer"));
    } else if let Some(page) = s.interests() {
        root = root.child(interests::render(s, page));
    }
    if s.band.error.is_some() {
        root = root.child(
            l.rect(0., l.height - 88., l.width, 64.).center().child(
                l.text(
                    text(
                        "Couldn’t save channel groups.",
                        "Kunde inte spara kanalgrupperna.",
                    ),
                    SAIRA,
                    22.,
                    32.,
                    600.,
                )
                .fill(rune::Color::srgb(PANEL))
                .px(l.px(18.)),
            ),
        );
    }
    root
}

fn guide_content(mut guide: El, s: &Guide, calm: bool) -> El {
    let l = s.layout;
    let g = l.region(l.m.guide);
    let board = match s.screen.timeline() {
        Some(axis) => timeline::render(s, axis),
        None => board::render(s),
    };
    let board = rune::el()
        .key("board-arrival")
        .w_full()
        .h_full()
        .child(board);
    // Mount the static lane and upper preview band BEFORE the scrolling board so during
    // rapid scrolling (when `preview_hold` keeps the upper band steady) they sit in the
    // unchanged upload/damage prefix and leave zero opaque suffix occluders after the board,
    // unlocking Rune's `PreplanScroll::FastAccept` O(N) scroll-blit path.
    // Keep `ambient` and docked `playback` after `board` so idle docked video keeps 100%
    // upload-prefix reuse across lane + band + board.
    guide = guide.child(g.place(lane::render(s, g)));
    guide = guide.child(navigation::guide(s, calm));
    if g.compact_pocket() {
        if s.playback.shown().is_none() {
            guide = guide.child(playback::pocket::idle(l));
        }
    } else {
        guide = guide.child(g.place(band::render(s, g)));
    }
    guide.child(
        g.place(
            board
                .instant_changes()
                .transition(rune::Transition::identity()),
        ),
    )
}
