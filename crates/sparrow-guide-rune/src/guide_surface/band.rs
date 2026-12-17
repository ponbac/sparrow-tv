use super::{follows::FollowOrigin, *};
use rune::TextEdit;
use sparrow_core::{ChannelSummary, GuideProgramme};
use sparrow_guide_session::Shown;
use sparrow_installed_catalog::{GuideBackdrop, GuidePreferenceChange};
use sparrow_tv_guide::{
    GuideFamily,
    group_chooser::{GroupChooserFocus, GroupChooserIntent},
    guide_screen::{GroupVisibilityChange, ScreenAction, ScreenFocus},
    home::{ChannelCard, HomeCard},
    preview::{DescriptionPage, PreviewProgramme, select_programme},
};

/// How long a line about something that did not work stays.
const FEEDBACK: f64 = 3.;

pub(crate) enum Said {
    Plain(&'static str),
    /// The newest Channel Group choice was not saved.
    GroupsNotSaved,
    /// What became of a Follow press, and where it was made.
    Follow(&'static str, FollowOrigin),
}

#[derive(Default)]
pub(crate) struct Band {
    pub refresh: bool,
    pub filter: TextEdit,
    pub description: Option<String>,
    pub presented: bool,
    /// The Guide's entrance, while it plays.
    pub arrival: Deadline<()>,
    pub tint: Option<f32>,
    /// A line about something that did not work, the newest one.
    pub feedback: Deadline<Said>,
    pub slide: guide_view::group_slide::Slide,
    pending_write: Option<u64>,
    programme: Option<PreviewProgramme>,
    dwell: Deadline<()>,
    read: Option<AbortOnDrop>,
    revision: u64,
    tint_target: Option<u32>,
    tint_dwell: Deadline<()>,
}

impl Guide {
    /// The Channel family the band previews: the Guide's focused one, or the
    /// one on Home's focused card, unless that card is an Event's.
    pub(crate) fn previewed(&self) -> Option<&GuideFamily> {
        match self.shown {
            Shown::Home => Some(self.home.focused_card()?.channel()?.family()),
            Shown::Guide => self.screen.preview_family(),
        }
    }

    pub(crate) fn programme(&self) -> Option<(&GuideWindowChannel, &GuideProgramme)> {
        let cell = match self.shown {
            Shown::Home => None,
            Shown::Guide => self.screen.preview_cell(),
        };
        select_programme(
            self.previewed()?,
            self.screen.variant_preferences(),
            cell,
            self.now.to_utc(),
        )
    }

    pub(super) fn sync_band(&mut self, clock: f64) {
        self.layout.translucent = self.backdrop() != GuideBackdrop::Flat;
        self.place_toolbars();
        self.band.presented |= !self.loading();
        // Only the shown screen's Channel is described, in the catalog its
        // schedule came from.
        let generation = match self.shown {
            Shown::Home => (self.home.focused_card())
                .and_then(HomeCard::channel)
                .map(ChannelCard::generation),
            Shown::Guide => self.screen.generation(),
        };
        let programme = generation.and_then(|generation| {
            let (row, p) = self.programme()?;
            PreviewProgramme::for_row(generation, row, p)
        });
        if programme != self.band.programme {
            self.band.cancel_preview();
            self.band.dwell = programme.as_ref().map(|_| ((), clock + 0.3));
            self.band.programme = programme;
        }
        if self.screen.group_chooser().is_none() && !self.band.filter.text.is_empty() {
            self.band.filter = TextEdit::default();
        }
    }

    pub(super) fn poll_band(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if due(&mut self.band.dwell, clock, tx).is_some() {
            self.read_description();
        }
        let mut changed = due(&mut self.band.feedback, clock, tx).is_some();
        if self.backdrop() == GuideBackdrop::ChannelTint {
            let target = self.tint_channel().map(ChannelSummary::number);
            if target != self.band.tint_target {
                self.band.tint_target = target;
                self.band.tint_dwell = self.marker.is_none().then_some(((), clock + 0.38));
            }
            due(&mut self.band.tint_dwell, clock, tx);
            if self.band.tint_dwell.is_none() {
                let tint = (self.tint_channel())
                    .and_then(ChannelSummary::icon)
                    .and_then(|i| self.icons.get(i))
                    .and_then(|i| i.tint);
                changed |= self.band.tint != tint;
                self.band.tint = tint;
            }
        }
        changed
    }

    /// The Channel whose icon tints the backdrop: the playing one where the
    /// shown screen lists it, or the focused one.
    fn tint_channel(&self) -> Option<&ChannelSummary> {
        let marker = self.marker.as_ref();
        match self.shown {
            Shown::Home => match marker {
                Some(marker) => (self.home.rows().iter())
                    .flat_map(|row| &row.cards)
                    .find(|card| card.holds(&marker.channel)),
                None => self.home.focused_card(),
            }
            .map(HomeCard::shown_channel),
            Shown::Guide => match marker {
                Some(marker) => {
                    (self.screen.families().iter()).find(|family| marker.matches(family))
                }
                None => self.previewed(),
            }
            .and_then(|family| Some(family.variants().first()?.channel())),
        }
    }

    fn read_description(&mut self) {
        let Some(key) = self.band.programme.clone() else {
            return;
        };
        let Some(rt) = self.catalog.runtime() else {
            return;
        };
        let catalog = Arc::clone(&self.catalog);
        let start = self.screen.displayed_window().starts_at();
        let revision = self.band.revision;
        let sender = self.sender.clone();
        self.band.read = Some(AbortOnDrop(
            rt.spawn(async move {
                let mut lookup = key.description(start);
                let description = loop {
                    let query = lookup.query();
                    let Some(read) = catalog.read(move |core| core.schedule(query)) else {
                        break None;
                    };
                    let _cancel = AbortOnDrop(read.abort_handle());
                    let Ok(Ok(page)) = read.await else { break None };
                    match lookup.accept(&page) {
                        DescriptionPage::Next(next) => lookup = next,
                        DescriptionPage::Finished(description) => {
                            break description;
                        }
                    }
                };
                sender.send(Message::Description(revision, description));
            })
            .abort_handle(),
        ));
    }

    pub(super) fn prepare_description(
        &mut self,
        deadline: std::time::Instant,
    ) -> Result<(), &'static str> {
        while self.band.dwell.take().is_some() {
            self.read_description();
            while self.band.read.is_some() {
                let msg = self
                    .inbox
                    .recv_timeout(deadline.saturating_duration_since(rune::time::now()))
                    .map_err(|_| "Timed out preparing the preview.")?;
                self.apply(msg, 0.);
            }
        }
        Ok(())
    }

    pub(crate) fn activate_control(&mut self, focus: ScreenFocus, tx: &mut Tx) {
        if self.activation.is_some() && self.screen.set_focus(focus) {
            self.hour_focus = None;
            self.playback.dock_focus = false;
            self.layout.focus_visible = false;
            self.press(sparrow_tv_guide::guide_screen::ScreenKey::Activate, tx);
        }
    }

    pub(crate) fn choose(&mut self, intent: GroupChooserIntent, tx: &mut Tx) {
        let previous = (self.screen.mode(), self.screen.selected_lane());
        let action = self.screen.group_chooser_intent(intent);
        self.band.slide.change(previous, &self.screen, tx);
        self.group_action(action, tx);
        self.sync(tx.clock());
    }

    pub(super) fn group_action(&mut self, action: ScreenAction, tx: &mut Tx) {
        match action {
            ScreenAction::EditGroupFilter => tx.focus("group-filter", true),
            ScreenAction::GroupVisibilityChanged(change) => {
                self.sync_search(tx.clock());
                self.refresh_playback_subject();
                let update = match change {
                    GroupVisibilityChange::Set { name, hidden } => {
                        GuidePreferenceChange::SetGroupVisibility { name, hidden }
                    }
                    GroupVisibilityChange::ShowAll => GuidePreferenceChange::ShowAllGroups,
                };
                if let Some((revision, saved)) = self.catalog.save_group_visibility(update) {
                    self.band.pending_write = Some(revision);
                    self.deliver(async move {
                        Some(Message::GroupSaved(revision, saved.await.unwrap_or(false)))
                    });
                } else {
                    self.restore_groups(false, tx.clock());
                }
            }
            _ => {}
        }
        if let Some(chooser) = self.screen.group_chooser() {
            if let Some(row) = chooser.focus().row() {
                tx.scroll_into_view(format!("group-row-{row}"));
            } else if chooser.focus() == GroupChooserFocus::Filter {
                tx.scroll_to_y("group-list", 0.);
            }
        }
    }

    /// Shows a line about something that did not work, for a few seconds.
    pub(super) fn say(&mut self, line: &'static str, clock: f64) {
        self.band.feedback = Some((Said::Plain(line), clock + FEEDBACK));
    }

    /// Shows what became of a Follow press made in `origin`.
    pub(super) fn say_of_follow(&mut self, line: &'static str, origin: FollowOrigin, clock: f64) {
        self.band.feedback = Some((Said::Follow(line, origin), clock + FEEDBACK));
    }

    /// What shows, when it is about a Follow press made in `origin`.
    fn said_of(&self, origin: &FollowOrigin) -> Option<&'static str> {
        match &self.band.feedback {
            Some((Said::Follow(line, of), _)) if of == origin => Some(line),
            _ => None,
        }
    }

    /// The open Event sheet's line about a Follow press made in it.
    pub(crate) fn sheet_words(&self) -> Option<&'static str> {
        let (chooser, _) = self.home.chooser()?;
        self.said_of(&FollowOrigin::Event(chooser.event().clone()))
    }

    /// The open list of Follows' line about a press made in it.
    pub(crate) fn list_words(&self) -> Option<&'static str> {
        self.said_of(&FollowOrigin::List(self.open_list()?.opening))
    }

    /// What shows over the screen: the newest line, unless an open sheet
    /// shows it.
    pub(crate) fn toast(&self) -> Option<&'static str> {
        let line = match &self.band.feedback.as_ref()?.0 {
            Said::Plain(line) | Said::Follow(line, _) => line,
            Said::GroupsNotSaved => "Couldn’t save channel groups.",
        };
        (self.sheet_words().or(self.list_words()))
            .is_none()
            .then_some(line)
    }

    fn restore_groups(&mut self, saved: bool, clock: f64) -> bool {
        let said = matches!(self.band.feedback, Some((Said::GroupsNotSaved, _)));
        if !saved {
            self.band.feedback = Some((Said::GroupsNotSaved, clock + FEEDBACK));
        } else if said {
            self.band.feedback = None;
        }
        let changed = self
            .catalog
            .group_exclusions()
            .is_some_and(|groups| self.screen.set_group_exclusions(groups));
        if changed {
            self.sync_search(clock);
            self.refresh_playback_subject();
            self.sync(clock);
        }
        changed || !saved || said
    }

    pub(super) fn group_saved(&mut self, revision: u64, saved: bool, clock: f64) -> bool {
        if self.band.pending_write != Some(revision) {
            return false;
        }
        self.band.pending_write = None;
        self.restore_groups(saved, clock)
    }
}
impl Band {
    pub(super) fn cancel_preview(&mut self) {
        self.read = None;
        self.dwell = None;
        self.programme = None;
        self.description = None;
        self.revision = self.revision.wrapping_add(1);
    }
    pub(super) fn complete(&mut self, revision: u64, description: Option<String>) -> bool {
        if self.revision != revision {
            return false;
        }
        self.read = None;
        self.description = description;
        self.description.is_some()
    }
}
