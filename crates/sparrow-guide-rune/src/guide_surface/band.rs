use super::*;
use rune::TextEdit;
use sparrow_core::GuideProgramme;
use sparrow_guide_session::catalog::GroupSave;
use sparrow_installed_catalog::{GuideBackdrop, GuidePreferenceChange};
use sparrow_tv_guide::{
    group_chooser::{GroupChooserFocus, GroupChooserIntent},
    guide_screen::{GroupVisibilityChange, ScreenAction, ScreenFocus, ScreenNotice},
    preview::{PreviewProgramme, select_programme},
};

#[derive(Default)]
pub(crate) struct Band {
    pub refresh: bool,
    pub filter: TextEdit,
    pub description: Option<String>,
    pub presented: bool,
    pub tint: Option<f32>,
    pub error: Deadline<()>,
    pub slide: guide_view::group_slide::Slide,
    pending_write: Option<u64>,
    programme: Option<PreviewProgramme>,
    dwell: Deadline<()>,
    read: Option<AbortOnDrop>,
    pub(crate) revision: u64,
    tint_target: Option<u32>,
    tint_dwell: Deadline<()>,
    /// Frozen `(family_number, preview_cell)` held during rapid TV directional scrolling so
    /// 66px preview re-shaping and upper-band redraws don't stall 60 FPS scrolling.
    preview_hold: Option<(u32, Option<usize>)>,
    preview_settle: Deadline<()>,
    nav_last: Option<f64>,
    nav_streak: u8,
}

impl Guide {
    /// Family currently displayed in the top preview band (may briefly lag behind focus during
    /// rapid TV scrolling, snapping immediately once scrolling pauses).
    pub(crate) fn displayed_preview_family(&self) -> Option<&sparrow_tv_guide::GuideFamily> {
        if let Some((number, _)) = self.band.preview_hold
            && let Some(family) = self.screen.families().iter().find(|f| f.number() == number)
        {
            return Some(family);
        }
        self.screen.preview_family()
    }

    /// Programme currently displayed in the top preview band.
    pub(crate) fn displayed_programme(&self) -> Option<(&GuideWindowChannel, &GuideProgramme)> {
        if let Some((number, cell)) = self.band.preview_hold
            && let Some(family) = self.screen.families().iter().find(|f| f.number() == number)
        {
            return select_programme(
                family,
                self.screen.variant_preferences(),
                cell,
                self.now.to_utc(),
            );
        }
        self.programme()
    }

    pub(super) fn note_board_nav(&mut self, arrow: bool, tx: &mut Tx) {
        if self.form != FormFactor::Television || !arrow {
            self.clear_preview_hold();
            return;
        }
        let on_board = matches!(
            self.screen.focus(),
            ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_)
        );
        if !on_board {
            self.clear_preview_hold();
            return;
        }
        let clock = tx.clock();
        let rapid = tx.key_repeat() || self.band.nav_last.is_some_and(|last| clock - last < 0.18);
        self.band.nav_last = Some(clock);
        if rapid {
            self.band.nav_streak = self.band.nav_streak.saturating_add(1);
        } else {
            self.band.nav_streak = 0;
        }
        if self.band.nav_streak >= 2 || tx.key_repeat() {
            if self.band.preview_hold.is_none()
                && let Some(family) = self.screen.preview_family()
            {
                self.band.preview_hold = Some((family.number(), self.screen.preview_cell()));
            }
            let settle = clock + 0.12;
            self.band.preview_settle = Some(((), settle));
            tx.wake_at(settle);
        } else {
            self.band.preview_hold = None;
            self.band.preview_settle = None;
        }
    }

    pub(super) fn clear_preview_hold(&mut self) {
        self.band.preview_hold = None;
        self.band.preview_settle = None;
        self.band.nav_streak = 0;
    }

    pub(crate) fn programme(&self) -> Option<(&GuideWindowChannel, &GuideProgramme)> {
        select_programme(
            self.screen.preview_family()?,
            self.screen.variant_preferences(),
            self.screen.preview_cell(),
            self.now.to_utc(),
        )
    }

    pub(super) fn hydrate_startup_preview(
        &mut self,
        programme: PreviewProgramme,
        description: Option<String>,
    ) {
        let Some(generation) = self.screen.generation() else {
            return;
        };
        let matches = self
            .displayed_programme()
            .and_then(|(row, p)| PreviewProgramme::for_row(generation, row, p))
            .as_ref()
            == Some(&programme);
        if matches {
            self.band.programme = Some(programme);
            self.band.description = description;
            self.band.dwell = None;
            self.band.read = None;
        }
    }

    pub(super) fn sync_update_toolbar(&mut self) {
        self.screen.set_update_toolbar_visible(
            self.update.shows_indicator() && guide_view::navigation::fits_update(self),
        );
    }
    pub(super) fn sync_band(&mut self, clock: f64) {
        self.layout.translucent = self.backdrop() != GuideBackdrop::Flat;
        self.screen
            .set_home_toolbar_visible(self.home.state.is_available());
        if let Some(tab) = self.search.tab
            && !self.screen.tabs().any(|t| t == tab)
        {
            self.search.tab = Some(sparrow_tv_guide::home::HomeTab::Search);
        }
        self.sync_update_toolbar();
        self.band.presented |= self.screen.notice() != Some(ScreenNotice::Loading);
        if self.band.preview_hold.is_some()
            && !matches!(
                self.screen.focus(),
                ScreenFocus::Board(_) | ScreenFocus::TimelineBoard(_)
            )
        {
            self.clear_preview_hold();
        }
        let programme = self.screen.generation().and_then(|generation| {
            let (row, p) = self.displayed_programme()?;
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
        let mut changed = false;
        if due(&mut self.band.preview_settle, clock, tx).is_some() {
            if self.band.preview_hold.take().is_some() {
                changed = true;
            }
            self.band.nav_streak = 0;
            self.sync_band(clock);
        }
        if due(&mut self.band.dwell, clock, tx).is_some() {
            self.read_description();
        }
        changed |= due(&mut self.band.error, clock, tx).is_some();
        if self.backdrop() == GuideBackdrop::ChannelTint {
            let family = match &self.marker {
                Some(marker) => self.screen.families().iter().find(|f| marker.matches(f)),
                None => self.screen.preview_family(),
            };
            let target = family.map(|f| f.number());
            if target != self.band.tint_target {
                let initial = self.band.tint_target.is_none();
                self.band.tint_target = target;
                self.band.tint_dwell =
                    (!initial && self.marker.is_none()).then_some(((), clock + 0.38));
            }
            due(&mut self.band.tint_dwell, clock, tx);
            if self.band.tint_dwell.is_none() {
                let tint = family
                    .and_then(guide_view::channel_icon::family_icon)
                    .and_then(|i| self.icons.get(i))
                    .and_then(|i| i.tint);
                changed |= self.band.tint != tint;
                self.band.tint = tint;
            }
        }
        changed
    }

    fn read_description(&mut self) {
        let Some(key) = self.band.programme.clone() else {
            return;
        };
        let start = self.screen.displayed_window().starts_at();
        let revision = self.band.revision;
        let sender = self.sender.clone();
        self.band.read = self
            .catalog
            .read(move |core| {
                let description = key.read_description(core, start);
                sender.send(Message::Description(revision, description));
            })
            .map(|read| AbortOnDrop(read.abort_handle()));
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
        let previous = guide_view::group_slide::Shown::on(&self.screen);
        let action = self.screen.group_chooser_intent(intent);
        self.band.slide.change(&previous, &self.screen, tx);
        self.group_action(action, tx);
        self.sync(tx.clock());
        self.sync_board_scroll(tx);
    }

    pub(super) fn group_action(&mut self, action: ScreenAction, tx: &mut Tx) {
        match action {
            ScreenAction::EditGroupFilter => tx.focus("group-filter", true),
            ScreenAction::GroupVisibilityChanged(change) => {
                self.sync_search(tx.clock());
                self.refresh_playback_subject();
                let set = |name, hidden| GuidePreferenceChange::SetGroupVisibility { name, hidden };
                let changes = match change {
                    GroupVisibilityChange::Set { name, hidden } => vec![set(name, hidden)],
                    GroupVisibilityChange::Hide(names) => {
                        names.into_iter().map(|name| set(name, true)).collect()
                    }
                    GroupVisibilityChange::ShowAll => vec![GuidePreferenceChange::ShowAllGroups],
                };
                self.await_group_save(self.catalog.save_group_visibility(changes), tx.clock());
            }
            ScreenAction::GroupOrderChanged(order) => {
                // Names of other lengths can move the selected group without changing its index.
                guide_view::lane::reveal(&self.screen, self.screen.selected_lane(), tx);
                self.await_group_save(self.catalog.save_group_order(order), tx.clock());
            }
            _ => {}
        }
        self.reveal_chooser_focus(tx);
    }

    pub(super) fn reveal_chooser_focus(&self, tx: &mut Tx) {
        if let Some(chooser) = self.screen.group_chooser() {
            if let Some(row) = chooser.focus().row() {
                tx.scroll_into_view(guide_view::groups::row_key(&self.screen, row));
            } else if chooser.focus() == GroupChooserFocus::Filter {
                tx.scroll_to_y("group-list", 0.);
            }
        }
    }

    fn await_group_save(&mut self, save: Option<GroupSave>, clock: f64) {
        if let Some((revision, saved)) = save {
            self.band.pending_write = Some(revision);
            self.deliver(async move {
                Some(Message::GroupSaved(revision, saved.await.unwrap_or(false)))
            });
        } else if self.band.pending_write.is_none() {
            self.restore_groups(false, clock);
        }
    }

    /// The Guide shows edits before they are saved. Once no write is pending it returns to
    /// the saved groups, and any difference is an edit that an earlier write lost.
    fn restore_groups(&mut self, saved: bool, clock: f64) -> bool {
        let cleared = self.band.error.is_some();
        let hidden_changed = self
            .catalog
            .group_exclusions()
            .is_some_and(|groups| self.screen.set_group_exclusions(groups));
        let order_changed = self
            .catalog
            .group_order()
            .is_some_and(|order| self.screen.set_group_order(order));
        let failed = !saved || hidden_changed || order_changed;
        self.band.error = failed.then_some(((), clock + 3.));
        if hidden_changed {
            self.sync_search(clock);
            self.refresh_playback_subject();
            self.sync(clock);
        }
        failed || cleared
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
    #[cfg(test)]
    pub(super) fn writes_groups(&self) -> bool {
        self.pending_write.is_some()
    }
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

#[cfg(test)]
mod tests {
    use super::{super::tests::seeded, *};

    #[test]
    fn a_description_read_does_not_keep_the_catalog_open() {
        let (mut guide, _dir) = seeded(None);
        guide.prepare_snapshot().unwrap();
        assert_eq!(guide.band.description.as_deref(), Some("Åland today"));

        // A fresh slot, so only the read below reports. The waker runs inside the read's task.
        let (owners, finished) = mpsc::channel();
        let catalog = Arc::downgrade(&guide.catalog);
        guide.sender.1 = Arc::default();
        guide.sender.1.get_or_init(|| {
            Arc::new(move || {
                owners.send(catalog.strong_count()).ok();
            })
        });
        let before = Arc::strong_count(&guide.catalog);
        guide.read_description();

        assert_eq!(
            finished.recv_timeout(Duration::from_secs(30)).unwrap(),
            before,
            "the Catalog owns the runtime the read runs on, so the read must not own the Catalog"
        );
    }
}
