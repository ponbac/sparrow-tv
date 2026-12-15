mod backdrop;
mod band;
pub mod board;
pub mod channel_icon;
pub mod icons;
mod lane;
pub mod layout;
pub mod minute;
mod playback;
pub mod playing_marker;
mod pocket;
pub(crate) mod search_panel;
mod setup;
mod sources;
pub(crate) mod timeline;
mod text_field;

use crate::Guide;
use chrono::{DateTime, Local, Utc};
pub use layout::Layout;
use rune::{Cx, El};
use sparrow_core::GuideProgramme;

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

pub const SAIRA: &str = "Sparrow Guide 92";
pub const SAIRA_PREVIEW: &str = "Sparrow Guide 72";
pub const SAIRA_TITLE: &str = "Sparrow Guide 80";
pub const SAIRA_NOTICE: &str = "Sparrow Guide 84";
pub const SAIRA_CLOCK: &str = "Sparrow Guide 100";
pub const SAIRA_NUMBER: &str = "Sparrow Guide 110";

fn programme_title(programme: &GuideProgramme) -> String {
    if programme.title_truncated() {
        format!("{}…", programme.title())
    } else {
        programme.title().into()
    }
}

pub(super) fn clock_time(instant: DateTime<Utc>) -> String {
    instant.with_timezone(&Local).format("%H:%M").to_string()
}

pub(crate) fn view(s: &Guide, _cx: &mut Cx<Guide>) -> El {
    let l = s.layout;
    let mut root = backdrop::render(l)
        .key("guide")
        .w_full()
        .h_full()
        .clip_soft(0.)
        .on_layout_tx(move |s: &mut Guide, [_, _, w, h], tx| {
            s.resize((w, h), tx);
        });
    if s.fullscreen() {
        root = root.on_pointer_move_any(|_, tx| {
            tx.set_cursor(None);
            tx.live_only();
        });
    }
    if s.marker.is_some() {
        root = root.child(playback::picture(l, &s.picture));
    }
    let content = match s.screen.timeline() {
        Some(axis) => timeline::render(s, axis),
        None => board::render(s),
    };
    root.child(l.region(l.m.guide).place(content)).child(search_panel::render(s))
}
