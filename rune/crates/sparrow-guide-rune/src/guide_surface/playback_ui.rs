use super::{AbortOnDrop, Guide, HOST, Message, PlayingMarker};
use sparrow_core::CatalogGeneration;
use sparrow_installed_playback::tv::{TvPlaybackCommand, TvTuneTarget};
use sparrow_tv_guide::{
    guide_screen::ScreenFocus, normalize_preference_title, now_focus::NowFocus,
    timeline_focus::TimelineFocus,
};

pub(crate) struct Tune {
    revision: u64,
    activation: u64,
    generation: CatalogGeneration,
    target: TvTuneTarget,
    preference: Option<(String, String)>,
}

impl Guide {
    pub(super) fn viewports(&self, scale: f32) {
        if let Some(host) = self.catalog.playback() {
            let l = self.layout;
            let physical = |v| (l.px(v) * scale).round() as i32;
            host.set_picture_bounds(
                HOST,
                Some(l.m.dock.map(physical)),
                Some([0, 0, physical(l.width), physical(l.height)]),
            );
        }
    }

    pub(super) fn observe_playback(&mut self) {
        let (Some(rt), Some(runner)) = (self.catalog.runtime(), self.catalog.runner()) else {
            return;
        };
        let mut updates = runner.subscribe();
        let sender = self.sender.clone();
        self.playback_updates = Some(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    {
                        let state = updates.borrow_and_update();
                        sender.send(Message::Playback(
                            PlayingMarker::new(&state),
                            state.controls.fullscreen,
                        ));
                    }
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
    }

    pub(super) fn tune(&mut self) {
        let (index, chip) = match self.screen.focus() {
            ScreenFocus::Board(NowFocus::Channel(index))
            | ScreenFocus::TimelineBoard(
                TimelineFocus::Channel(index) | TimelineFocus::Programme { family: index, .. },
            ) => (index, None),
            ScreenFocus::Board(NowFocus::Variant { family, chip })
            | ScreenFocus::TimelineBoard(TimelineFocus::Variant { family, chip }) => {
                (family, Some(chip))
            }
            _ => return,
        };
        let family = &self.screen.families()[index];
        let selected = chip.and_then(|chip| family.quality_variants().nth(chip));
        let prefer = selected.is_some();
        let channel = selected
            .unwrap_or_else(|| family.preferred_variant(self.screen.variant_preferences()))
            .channel()
            .id()
            .clone();
        self.tune_channel(channel, prefer);
    }

    pub(super) fn tune_channel(&mut self, channel: sparrow_core::ChannelId, prefer: bool) {
        let (Some(activation), Some(generation)) = (self.activation, self.screen.generation())
        else {
            return;
        };
        self.tune_revision = self.tune_revision.wrapping_add(1);
        let revision = self.tune_revision;
        let Some(query) = self.catalog.playback_query(move |core| {
            let number = core.channel_number(generation, &channel).ok()??;
            let family = core.channel_family(generation, number).ok()??;
            let selected = family.variants().iter().find(|c| c.id() == &channel)?;
            let preference = family.variants().first().filter(|_| prefer).map(|first| {
                let title = first
                    .variant()
                    .map_or_else(|| first.name(), |v| v.base_name());
                (first.group().to_owned(), normalize_preference_title(title))
            });
            Some(Tune {
                revision,
                activation,
                generation,
                target: TvTuneTarget::from_family(&family, selected),
                preference,
            })
        }) else {
            return;
        };
        self.deliver(async { query.await.ok()??.map(Message::Tune) });
    }

    pub(super) fn finish_tune(&self, tune: Tune) {
        if self.activation != Some(tune.activation)
            || self.tune_revision != tune.revision
            || self.screen.generation() != Some(tune.generation)
        {
            return;
        }
        let quality = tune.target.quality;
        if let Some(runner) = self.catalog.runner()
            && runner
                .commands()
                .try_send(TvPlaybackCommand::Tune {
                    target: tune.target,
                    repeat: false,
                })
                .is_ok()
            && let (Some((group, title)), Some(quality)) = (tune.preference, quality)
        {
            self.catalog.prefer_variant(group, title, quality);
        }
    }
}
