use super::{Command, Guide, Message, channel_title};
use sparrow_core::{CatalogGeneration, ChannelDirection, ChannelId};
use sparrow_installed_catalog::ChosenFrom;
use sparrow_installed_playback::tv::TvTuneTarget;
use sparrow_tv_guide::{
    guide_screen::ScreenFocus, normalize_preference_title, now_focus::NowFocus,
    timeline_focus::TimelineFocus,
};

const MAX_ZAP_KEYS: usize = 32;

pub(crate) struct Zap {
    activation: u64,
    generation: CatalogGeneration,
    revision: u64,
    zap_revision: u64,
    target: Option<TvTuneTarget>,
}
pub(crate) struct Tune {
    revision: u64,
    activation: u64,
    generation: CatalogGeneration,
    pub(in super::super) target: TvTuneTarget,
    preference: Option<(String, String)>,
    pub(in super::super) fullscreen: bool,
}

impl Guide {
    pub(in super::super) fn tune(&mut self) {
        let (ScreenFocus::Board(NowFocus::Channel(index))
        | ScreenFocus::TimelineBoard(
            TimelineFocus::Channel(index) | TimelineFocus::Programme { family: index, .. },
        )) = self.screen.focus()
        else {
            return;
        };
        let Some(family) = self.screen.families().get(index) else {
            return;
        };
        let channel = family
            .preferred_variant(self.screen.variant_preferences())
            .channel()
            .id()
            .clone();
        self.tune_channel(channel, ChosenFrom::Guide);
        self.show_watch();
    }

    pub(crate) fn tune_channel(&mut self, channel: ChannelId, from: ChosenFrom) {
        self.home.state.follow_playing();
        self.start_tune(channel, false, Some(from), false);
    }

    pub(crate) fn tune_in_fullscreen(&mut self, channel: ChannelId, from: ChosenFrom) {
        self.start_tune(channel, false, Some(from), true);
    }

    /// Another Quality Variant of the Channel that plays. It becomes the preferred one.
    pub(crate) fn tune_quality(&mut self, channel: ChannelId) {
        let from = self.playback.shown().and_then(|target| target.from);
        self.start_tune(channel, true, from, false);
    }

    fn start_tune(
        &mut self,
        channel: ChannelId,
        prefer: bool,
        from: Option<ChosenFrom>,
        fullscreen: bool,
    ) {
        let (Some(activation), Some(generation)) = (self.activation, self.screen.generation())
        else {
            return;
        };
        self.playback.cancel_zap();
        let revision = self.playback.tune_revision;
        let Some(query) = self.catalog.playback_query(move |core| {
            let number = core.channel_number(generation, &channel).ok()??;
            let family = core.channel_family(generation, number).ok()??;
            let selected = family.variants().iter().find(|c| c.id() == &channel)?;
            let preference = family.variants().first().filter(|_| prefer).map(|first| {
                (
                    first.group().to_owned(),
                    normalize_preference_title(channel_title(first)),
                )
            });
            Some(Tune {
                revision,
                activation,
                generation,
                target: TvTuneTarget::from_family(&family, selected, from),
                preference,
                fullscreen,
            })
        }) else {
            return;
        };
        self.deliver(async move { query.await.ok()??.map(Message::Tune) });
    }

    pub(in super::super) fn finish_tune(&mut self, tune: Tune, clock: f64) -> bool {
        if self.activation != Some(tune.activation)
            || self.playback.tune_revision != tune.revision
            || self.screen.generation() != Some(tune.generation)
            || !self.send_playback(Command::Tune {
                target: tune.target.clone(),
                repeat: false,
            })
        {
            return false;
        }
        if tune.fullscreen {
            self.send_playback(Command::Fullscreen);
        }
        if let (Some((group, title)), Some(quality)) = (tune.preference, tune.target.quality) {
            self.catalog.prefer_variant(group, title, quality);
        }
        let p = &mut self.playback;
        let retunes = p
            .state
            .selected
            .as_ref()
            .is_some_and(|selected| selected.channel != tune.target.channel);
        if retunes {
            p.retuning = Some((tune.target, clock + 1.));
        }
        retunes
    }
    pub(crate) fn zap(&mut self, direction: ChannelDirection, repeat: bool, clock: f64) -> bool {
        let p = &mut self.playback;
        if p.state.selected.is_none() || p.zap_keys.len() >= MAX_ZAP_KEYS {
            return false;
        }
        let last = p.last_zap.replace(clock);
        p.turn = (!repeat && !p.zap_running && last.is_none_or(|t| clock - t >= 0.24))
            .then_some(direction);
        p.zap_keys.push_back(direction);
        self.advance_zap();
        true
    }
    fn advance_zap(&mut self) {
        let p = &mut self.playback;
        if p.zap_running {
            return;
        }
        let (Some(direction), Some(subject), Some(generation), Some(activation)) = (
            p.zap_keys.pop_front(),
            p.zap_target.as_ref().or_else(|| p.shown()),
            self.screen.generation(),
            self.activation,
        ) else {
            return;
        };
        let channel_id = subject.channel.clone();
        let excluded = self.screen.exclusions().clone();
        let preferences = std::sync::Arc::clone(self.screen.variant_preferences());
        let Some(query) = self.catalog.playback_query(move |core| {
            let number = core.channel_number(generation, &channel_id).ok()??;
            let family = core
                .adjacent_channel_family(generation, number, direction, &excluded)
                .ok()??;
            let channel = preferences.preferred_channel(&family)?;
            Some(TvTuneTarget::from_family(
                &family,
                channel,
                Some(ChosenFrom::Zap),
            ))
        }) else {
            return;
        };
        self.playback.zap_running = true;
        let revision = self.playback.tune_revision;
        let zap_revision = self.playback.state.zap_revision;
        self.deliver(async move {
            let target = query.await.ok().flatten().flatten();
            Some(Message::Zap(Zap {
                activation,
                generation,
                revision,
                zap_revision,
                target,
            }))
        });
    }
    pub(in super::super) fn finish_zap(&mut self, zap: Zap) {
        if zap.revision != self.playback.tune_revision
            || zap.zap_revision != self.playback.state.zap_revision
        {
            return;
        }
        self.playback.zap_running = false;
        if self.activation != Some(zap.activation)
            || self.screen.generation() != Some(zap.generation)
        {
            self.playback.cancel_zap();
            return;
        }
        if zap.target.is_none() {
            self.playback.turn = None;
        }
        if let Some(target) = zap.target
            && self.send_playback(Command::Zap {
                target: target.clone(),
                revision: zap.zap_revision,
            })
        {
            self.playback.zap_target = Some(target);
        }
        self.advance_zap();
    }
}
