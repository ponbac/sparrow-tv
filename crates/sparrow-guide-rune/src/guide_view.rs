pub mod ambient;
mod arrival;
mod backdrop;
pub(crate) mod band;
pub mod board;
pub(crate) mod carrier_sheet;
pub mod channel_icon;
pub(crate) mod group_slide;
mod groups;
pub(crate) mod home;
pub mod icons;
pub(crate) mod lane;
pub mod layout;
pub mod minute;
mod playback;
pub mod playing_marker;
mod pocket;
pub(crate) mod search_panel;
mod setup;
mod sources;
mod sources_mark;
mod text_field;
pub(crate) mod timeline;

use crate::Guide;
use chrono::{DateTime, Local, Utc};
pub use layout::Layout;
use rune::{Anim, Cx, El, Spring};
use sparrow_core::GuideProgramme;
use sparrow_guide_session::Shown;
use sparrow_tv_guide::guide_screen::ToolbarFocus;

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

pub(crate) const ARRIVAL_SECONDS: f64 = 0.8;

pub const SAIRA: &str = "Sparrow Guide 92";
pub const SAIRA_PREVIEW: &str = "Sparrow Guide 72";
pub const SAIRA_TITLE: &str = "Sparrow Guide 80";
pub const SAIRA_NOTICE: &str = "Sparrow Guide 84";
pub const SAIRA_CLOCK: &str = "Sparrow Guide 100";
pub const SAIRA_NUMBER: &str = "Sparrow Guide 110";

fn group_name(source_name: &str) -> &str {
    if source_name.is_empty() {
        "Ungrouped"
    } else {
        source_name
    }
}

const ERROR: u32 = 0xff8a75;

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

/// The controls the toolbar draws over `shown` in this layout and the keys
/// step along, left to right.
pub(crate) fn toolbar_controls(s: &Guide, shown: Shown) -> Vec<ToolbarFocus> {
    use ToolbarFocus::{Search, Sources, Switch, Update};
    let l = s.layout.region(s.layout.m.guide);
    if l.compact_pocket() {
        // Where Home draws the Switch, the Guide draws its group lane's Choose
        // groups, which the keys reach from the lane.
        return match shown {
            Shown::Home => vec![Search, Switch, Sources],
            Shown::Guide => vec![Search, Sources],
        };
    }
    let mut controls = vec![Search];
    if band::fits_switch(s) {
        controls.insert(0, Switch);
    }
    if band::fits_update(s) && s.update.shows_indicator() {
        controls.push(Update);
    }
    controls.push(Sources);
    controls
}

fn programme_title(programme: &GuideProgramme) -> String {
    if programme.title_truncated() {
        format!("{}…", programme.title())
    } else {
        programme.title().into()
    }
}

/// How far a wheel moves what is under it, sideways and down. Shift turns a
/// wheel that only moves down sideways.
fn wheel_travel(event: &rune::WheelEvent) -> (f32, f32) {
    if event.mods.shift && event.dx == 0. {
        (event.dy, 0.)
    } else {
        (event.dx, event.dy)
    }
}

pub(super) fn clock_time(instant: DateTime<Utc>) -> String {
    instant.with_timezone(&Local).format("%H:%M").to_string()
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
    let searching = s.search.flow.state().view() != sparrow_tv_guide::search::SearchView::Closed;
    let calm = s.source.sheet.is_some()
        || searching
        || cx.is_reduced_motion()
        || s.screen.group_chooser().is_some()
        || s.choosing_carrier();
    let [grown, _] = s.playback.growth.shown(cx.is_reduced_motion());
    let uncovered = (1. - grown * 1.45).max(0.);
    let mut root = rune::el()
        .fill(rune::Color::srgb(INK))
        .key("guide")
        .w_full()
        .h_full()
        .clip_soft(0.)
        .on_layout_tx(move |s: &mut Guide, [_, _, w, h], tx| {
            s.resize((w, h), tx);
        });
    if s.band.arrival.is_none() {
        root = still(root);
    }
    root = root.child(
        stage("backdrop")
            .opacity(uncovered)
            .child(backdrop::render(s, l, calm)),
    );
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
    if !s.band.presented && s.loading() {
        return root.child(arrival::loading(s, l));
    }
    let mut ambient = stage("ambient").opacity(uncovered);
    if !s.fullscreen() && s.playback.shown().is_some() && s.ambient_light() {
        ambient = s.playback.ambient.paint(ambient, l, s.playback.stage());
    }
    root = root.child(ambient);
    if l.pocket()
        .is_some_and(|p| p.mode == layout::PocketMode::Watch)
    {
        return playback::render(root, s, cx.is_reduced_motion());
    }
    let g = l.region(l.m.guide);
    let mut guide = rune::el()
        .key("guide-content")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .opacity(uncovered);
    if g.compact_pocket() {
        guide = guide.child(g.place(pocket::toolbar(s, g, calm)));
        if s.playback.shown().is_none() {
            guide = guide.child(playback::pocket::idle(s));
        }
    } else {
        guide = guide.child(g.place(band::render(s, g, calm)));
    }
    if s.shown == Shown::Home {
        guide = guide.child(g.place(home::render(s, g)));
    } else {
        let board = match s.screen.timeline() {
            Some(axis) => timeline::render(s, axis),
            None => board::render(s),
        };
        let board = rune::el()
            .key("board-arrival")
            .w_full()
            .h_full()
            .child(board);
        guide = guide
            .child(
                g.place(
                    lane::render(s, g)
                        .key("group-lane")
                        .instant_changes()
                        .transition(rune::Transition::identity()),
                ),
            )
            .child(
                g.place(
                    board
                        .instant_changes()
                        .transition(rune::Transition::identity()),
                ),
            );
    }
    let content = rune::el().key("content").w_full().h_full().child(guide);
    let mut content = playback::render(content, s, cx.is_reduced_motion());
    if s.source.sheet.is_some() || searching {
        content = content.inert();
    }
    let sheet = l.region(l.m.sheet);
    if let Some((chooser, card)) = s.home.chooser() {
        root = root
            .child(content.inert())
            .child(sheet.place(carrier_sheet::render(s, sheet, chooser, card)));
    } else if s.screen.group_chooser().is_some() {
        root = root
            .child(content.inert())
            .child(sheet.place(groups::render(s, sheet)));
    } else {
        root = root.child(content);
    }
    if let Some((line, _)) = s.band.feedback {
        root = root.child(
            l.rect(0., l.height - 88., l.width, 64.).center().child(
                l.text(line, SAIRA, 22., 32., 600.)
                    .fill(rune::Color::srgb(PANEL))
                    .px(l.px(18.)),
            ),
        );
    }
    if let Some(sheet) = &s.source.sheet {
        root.child(sources::render(s, sheet, keyboard))
    } else if searching {
        root.child(search_panel::render(s).key("search-layer"))
    } else {
        root
    }
}
