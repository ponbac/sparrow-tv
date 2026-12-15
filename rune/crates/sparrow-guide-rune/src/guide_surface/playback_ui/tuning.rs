use super::{Command, Guide, Message, channel_title};
use sparrow_core::{CatalogGeneration, ChannelDirection, ChannelFamily, ChannelId, ChannelSummary};
use sparrow_installed_playback::tv::TvTuneTarget;
use sparrow_tv_guide::{
    VariantPreferences, guide_screen::ScreenFocus, normalize_preference_title, now_focus::NowFocus,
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
    target: TvTuneTarget,
    preference: Option<(String, String)>,
}

impl Guide {
    pub(in super::super) fn tune(&mut self) {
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
        let Some(family) = self.screen.families().get(index) else {
            return;
        };
        let preferred = family.preferred_variant(self.screen.variant_preferences());
        let channel = chip
            .and_then(|chip| family.quality_variants().nth(chip))
            .unwrap_or(preferred)
            .channel()
            .id()
            .clone();
        self.tune_channel(channel, chip.is_some());
    }
    pub(super) fn cancel_zap(&mut self) {
        self.playback.reset_zap();
        self.tune_revision = self.tune_revision.wrapping_add(1);
    }
    pub(crate) fn tune_channel(&mut self, channel: ChannelId, prefer: bool) {
        let (Some(activation), Some(generation)) = (self.activation, self.screen.generation())
        else {
            return;
        };
        self.cancel_zap();
        let revision = self.tune_revision;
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
                target: TvTuneTarget::from_family(&family, selected),
                preference,
            })
        }) else {
            return;
        };
        let sender = self.sender.clone();
        self.catalog.runtime().unwrap().spawn(async move {
            if let Ok(Some(Some(tune))) = query.await {
                sender.send(Message::Tune(tune));
            }
        });
    }

    pub(in super::super) fn finish_tune(&self, tune: Tune) {
        if self.activation != Some(tune.activation)
            || self.tune_revision != tune.revision
            || self.screen.generation() != Some(tune.generation)
        {
            return;
        }
        let quality = tune.target.quality;
        if self.send_playback(Command::Tune {
            target: tune.target,
            repeat: false,
        }) && let (Some((group, title)), Some(quality)) = (tune.preference, quality)
        {
            self.catalog.prefer_variant(group, title, quality);
        }
    }
    pub fn zap(&mut self, direction: ChannelDirection, repeat: bool, clock: f64) -> bool {
        let p = &mut self.playback;
        if p.state.selected.is_none() || p.zap_keys.len() >= MAX_ZAP_KEYS {
            return false;
        }
        let last = p.last_zap.replace(clock);
        p.roll = (!repeat && !p.zap_running && last.is_none_or(|t| clock - t >= 0.24))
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
        let preferences = self.screen.variant_preferences().clone();
        let Some(query) = self.catalog.playback_query(move |core| {
            let number = core.channel_number(generation, &channel_id).ok()??;
            let family = core
                .adjacent_channel_family(generation, number, direction, &excluded)
                .ok()??;
            let channel = preferred(&family, &preferences)?;
            Some(TvTuneTarget::from_family(&family, channel))
        }) else {
            return;
        };
        self.playback.zap_running = true;
        let revision = self.tune_revision;
        let zap_revision = self.playback.state.zap_revision;
        let sender = self.sender.clone();
        self.catalog.runtime().unwrap().spawn(async move {
            let target = query.await.ok().flatten().flatten();
            sender.send(Message::Zap(Zap {
                activation,
                generation,
                revision,
                zap_revision,
                target,
            }));
        });
    }
    pub(in super::super) fn finish_zap(&mut self, zap: Zap) {
        if zap.revision != self.tune_revision
            || zap.zap_revision != self.playback.state.zap_revision
        {
            return;
        }
        self.playback.zap_running = false;
        if self.activation != Some(zap.activation)
            || self.screen.generation() != Some(zap.generation)
        {
            self.cancel_zap();
            return;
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
fn preferred<'a>(
    family: &'a ChannelFamily,
    preferences: &VariantPreferences,
) -> Option<&'a ChannelSummary> {
    let first = family.variants().first()?;
    let wanted = preferences.quality(first.group(), channel_title(first));
    family.variants().iter().max_by_key(|channel| {
        let quality = channel.variant().map(|variant| variant.quality());
        (quality.is_some() && quality == wanted, quality)
    })
}
