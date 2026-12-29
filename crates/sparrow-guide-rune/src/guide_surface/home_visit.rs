//! Notes for the private log what the viewer had in view on Home, and what they
//! chose there.

use super::*;
use crate::guide_view::layout::PocketMode;
use sparrow_core::ChannelId;
use sparrow_guide_session::viewing::{logged_channel, logged_event, logged_programme};
use sparrow_installed_catalog::{HomeLine, HomeLogItem, HomeLogRow, HomeShown};
use sparrow_tv_guide::home::{Home, HomeItem, HomeRow};

/// Anything shorter is passing by, unless the viewer chose something.
const SHORTEST: f64 = 2.;

/// Where Home shows an item.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum HomeSpot {
    /// The one that is described: the largest, or the one with the focus over the picture.
    Large,
    Card(HomeRow, usize),
}

#[derive(Default)]
pub(crate) struct HomeVisits {
    in_view: Vec<HomeSpot>,
    visit: Option<Visit>,
}

struct Visit {
    start: i64,
    clock: f64,
    shown: Vec<HomeShown>,
}

impl Visit {
    fn new(tx: &Tx) -> Self {
        Self {
            start: DateTime::<Local>::from(tx.wall_time()).timestamp(),
            clock: tx.clock(),
            shown: Vec::new(),
        }
    }

    /// The items can move or change under the viewer, so each is noted by what it
    /// is, once.
    fn note(&mut self, home: &Home, spot: HomeSpot) -> Option<&mut HomeShown> {
        let (row, place) = match spot {
            HomeSpot::Large => home.find(home.selected()?)?,
            HomeSpot::Card(row, place) => (row, place),
        };
        let item = home.item(row, place)?;
        let known = self
            .shown
            .iter()
            .position(|shown| is_same(shown, home, item));
        let index = if let Some(index) = known {
            index
        } else {
            let item = logged(home, item)?;
            self.shown.push(HomeShown {
                row: match row {
                    HomeRow::Live => HomeLogRow::Live,
                    HomeRow::Later => HomeLogRow::Later,
                    HomeRow::Channels => HomeLogRow::Channels,
                },
                place,
                large: false,
                chosen: Vec::new(),
                item,
            });
            self.shown.len() - 1
        };
        let shown = &mut self.shown[index];
        shown.large |= spot == HomeSpot::Large;
        Some(shown)
    }
}

fn is_same(shown: &HomeShown, home: &Home, item: HomeItem) -> bool {
    match (&shown.item, item) {
        (HomeLogItem::Event { event }, HomeItem::Event(index)) => {
            let other = &home.events()[index];
            event.start == other.starts_at.timestamp() && event.title == other.title
        }
        (HomeLogItem::Channel { channel, programme }, HomeItem::Channel(index)) => {
            let other = &home.channels()[index];
            let now = other.programme.as_ref();
            channel.id == other.channel.id().as_str()
                && programme.as_ref().map(|p| (p.start, p.title.as_str()))
                    == now.map(|p| (p.starts_at().timestamp(), p.title()))
        }
        _ => false,
    }
}

fn logged(home: &Home, item: HomeItem) -> Option<HomeLogItem> {
    match item {
        HomeItem::Event(index) => Some(HomeLogItem::Event {
            event: logged_event(&home.events()[index], None),
        }),
        HomeItem::Channel(index) => {
            let channel = &home.channels()[index];
            Some(HomeLogItem::Channel {
                channel: logged_channel(&channel.channel),
                programme: channel.programme.as_ref().map(logged_programme),
            })
        }
        HomeItem::Playing => None,
    }
}

impl Guide {
    /// Rune says that a part of Home came into view or left it.
    pub(crate) fn home_spot(&mut self, spot: HomeSpot, in_view: bool, tx: &mut Tx) {
        let spots = &mut self.home.visits.in_view;
        spots.retain(|other| *other != spot);
        if in_view {
            spots.push(spot);
        }
        self.note_home(tx);
        tx.live_only();
    }

    /// Begins, goes on with, or ends the visit to Home.
    pub(super) fn note_home(&mut self, tx: &Tx) {
        // Android draws no Home in picture-in-picture, but calls the window visible.
        let in_front = self.form == FormFactor::Desktop || self.host.focused;
        let open = in_front
            && self.activation.is_some()
            && self.home_open()
            && !self.fullscreen()
            && !self.covered()
            && self.pocket_mode(self.layout.profile) == PocketMode::Guide
            && tx.window_visible();
        if !open {
            self.end_home_visit(tx);
            return;
        }
        let home = &mut self.home;
        // Another layout takes every part away before it shows its own.
        if home.visits.in_view.is_empty() {
            return;
        }
        let visit = home.visits.visit.get_or_insert_with(|| Visit::new(tx));
        for &spot in &home.visits.in_view {
            visit.note(&home.state, spot);
        }
    }

    /// The viewer played an item.
    pub(super) fn note_home_choice(&mut self, item: HomeItem, channel: &ChannelId, tx: &Tx) {
        let home = &mut self.home;
        let Some((row, place)) = home.state.find(item) else {
            return;
        };
        let visit = home.visits.visit.get_or_insert_with(|| Visit::new(tx));
        if let Some(shown) = visit.note(&home.state, HomeSpot::Card(row, place)) {
            let channel = channel.as_str().to_owned();
            // Another press is for fullscreen.
            if !shown.chosen.contains(&channel) {
                shown.chosen.push(channel);
            }
        }
    }

    pub(super) fn end_home_visit(&mut self, tx: &Tx) {
        let Some(visit) = self.home.visits.visit.take() else {
            return;
        };
        let seconds = tx.clock() - visit.clock;
        if seconds >= SHORTEST || visit.shown.iter().any(|shown| !shown.chosen.is_empty()) {
            self.catalog.log_home(HomeLine {
                start: visit.start,
                seconds: seconds as u64,
                shown: visit.shown,
            });
        }
    }
}
