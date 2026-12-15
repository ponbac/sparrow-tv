use crate::{
    channel_icons::{ChannelIcons, Completion},
    guide_view::{
        self,
        layout::{Layout, Profile},
        minute::Rollover,
        playing_marker::PlayingMarker,
    },
};
use chrono::{DateTime, FixedOffset, Local, Timelike};
use rune::{AppSpec, Pixels, Tx, Waker};
use sparrow_core::{CatalogStatus, ChannelGroupView, CoreError, GuideWindowChannel, Page};
use sparrow_guide_session::{
    FormFactor,
    catalog::{Catalog, Phase},
    channel_icons::AbortOnDrop,
};
use sparrow_tv_guide::{
    GroupPageRequest, GuidePageRequest, PageUpdate, VariantPreferences,
    guide_screen::{GROUP_PREFETCH_DELAY, GroupPrefetchTicket, GuideRead, GuideScreen},
    now_focus::NowFocus,
    setup::{Setup, SetupGate},
};
use std::{
    sync::{Arc, OnceLock, mpsc},
    time::{Duration, Instant},
};
mod input;
mod playback_ui;
mod setup_ui;
pub(crate) mod source_flow;
use playback_ui::Tune;

pub const HOST: u64 = 1;
const SIZE: (f32, f32) = (1280., 720.);

pub struct Guide {
    setup_gate: SetupGate,
    pub(crate) count_text: rune::LiveText,
    count: Deadline<(u64, f64)>,
    pub(crate) setup: Option<Setup>,
    pub(crate) source: source_flow::SourceFlow,
    pub(crate) update: sparrow_guide_session::UpdateSnapshot,
    pub(crate) status: Option<Arc<CatalogStatus>>,
    pub(crate) screen: GuideScreen,
    pub(crate) layout: Layout,
    pub(crate) now: DateTime<FixedOffset>,
    pub(crate) hover: Option<NowFocus>,
    pub(crate) icons: ChannelIcons,
    pub(crate) picture: Pixels,
    pub(crate) marker: Option<PlayingMarker>,
    catalog: Arc<Catalog>,
    activation: Option<u64>,
    status_revision: Option<u64>,
    tune_revision: u64,
    group_dwell: Deadline<GroupPrefetchTicket>,
    minute: Deadline<()>,
    pub(crate) rollover: Deadline<Rollover>,
    inbox: mpsc::Receiver<Message>,
    sender: Sender,
    observers: Vec<AbortOnDrop>,
    playback_updates: Option<AbortOnDrop>,
}

/// Work to do at a time on Rune's clock. Clearing it cancels the work.
type Deadline<T> = Option<(T, f64)>;

/// Take a deadline that is due, or arm the window to wake when it will be.
/// Every deadline must pass through here in `poll`, after anything that can set it.
fn due<T>(deadline: &mut Deadline<T>, clock: f64, tx: &mut Tx) -> Option<T> {
    let at = deadline.as_ref()?.1;
    if clock >= at {
        return deadline.take().map(|(work, _)| work);
    }
    tx.wake_at(at);
    None
}

pub(crate) enum Message {
    Catalog {
        activation: Option<u64>,
        phase: Phase,
        revision: u64,
        status: Option<Arc<CatalogStatus>>,
    },
    Variants(Arc<VariantPreferences>),
    Groups(GroupPageRequest, Result<Page<ChannelGroupView>, CoreError>),
    Guide(
        GuidePageRequest,
        Result<Page<GuideWindowChannel>, CoreError>,
    ),
    Icon(Completion),
    Source(u64, source_flow::SourceResult),
    Tune(Tune),
    Playback(Option<PlayingMarker>),
}

#[derive(Clone)]
pub(crate) struct Sender(mpsc::Sender<Message>, Arc<OnceLock<Waker>>);
impl Sender {
    pub(crate) fn send(&self, msg: Message) {
        if self.0.send(msg).is_ok()
            && let Some(wake) = self.1.get()
        {
            wake();
        }
    }
}

impl Guide {
    pub fn new(catalog: Arc<Catalog>, picture: Pixels, size: (f32, f32)) -> Self {
        let now = Local::now().fixed_offset();
        let mut screen = GuideScreen::new(now.to_utc(), *now.offset(), Default::default());
        let profile = Profile::select(FormFactor::Desktop, size, None);
        let mut layout = Layout::placed(profile, size, Default::default(), Default::default());
        layout.focus_visible = false;
        screen.set_board_metrics(layout.m.board);
        let (send, inbox) = mpsc::channel();
        let mut state = Self {
            setup_gate: Default::default(),
            setup: None,
            source: Default::default(),
            update: Default::default(),
            status: None,
            count_text: rune::LiveText::new("0"),
            count: None,
            screen,
            layout,
            now,
            hover: None,
            icons: ChannelIcons::new(),
            picture,
            marker: None,
            catalog,
            activation: None,
            status_revision: None,
            tune_revision: 0,
            group_dwell: None,
            minute: None,
            rollover: None,
            inbox,
            sender: Sender(send, Arc::default()),
            observers: Vec::new(),
            playback_updates: None,
        };
        state.observe();
        state
    }

    pub fn app(self) -> rune::App<Self> {
        AppSpec {
            fonts: crate::guide_fonts::FONTS,
            families: (guide_view::SAIRA, "ui-monospace"),
            min_size: Some((480., 360.)),
            setup: Some(|s: &mut Guide, wake| {
                let _ = s.sender.1.set(wake);
            }),
            poll: Some(Self::poll),
            on_key: Some(Self::key),
            ..AppSpec::without_init("Zippa", SIZE, guide_view::view)
        }
        .with_state(self)
    }

    fn observe(&mut self) {
        let Some(rt) = self.catalog.runtime() else {
            self.screen.catalog_open_failed();
            return;
        };

        let mut updates = self.catalog.subscribe();
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    {
                        let p = updates.borrow_and_update();
                        sender.send(Message::Catalog {
                            activation: p.activation(HOST),
                            phase: p.phase(),
                            revision: p.status_revision,
                            status: p.status.clone(),
                        });
                    }
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
        let mut variants = self.catalog.variant_preferences();
        let sender = self.sender.clone();
        self.observers.push(AbortOnDrop(
            rt.spawn(async move {
                loop {
                    sender.send(Message::Variants(variants.borrow_and_update().clone()));
                    if variants.changed().await.is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        ));
    }

    /// Headless frames advance virtual time without waiting for real I/O.
    pub fn prepare_snapshot(&mut self) -> Result<(), &'static str> {
        // XMLTV fixtures are generated relative to the current whole minute.
        self.now = self.now.with_second(0).unwrap().with_nanosecond(0).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.screen.notice() == Some(sparrow_tv_guide::guide_screen::ScreenNotice::Loading)
            || self.icons.pending()
            || self.source.draft().busy
        {
            let msg = self
                .inbox
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "Timed out preparing the guide snapshot.")?;
            self.apply(msg, 0.);
            self.icons.admit(&self.catalog, &self.sender);
        }
        Ok(())
    }

    pub(crate) fn resize(&mut self, size: (f32, f32), tx: &mut Tx) {
        let profile = Profile::select(FormFactor::Desktop, size, Some(self.layout.profile));
        let mut layout = Layout::placed(profile, size, self.layout.insets, Default::default());
        layout.focus_visible = self.layout.focus_visible;
        self.layout = layout;
        self.screen.set_board_metrics(layout.m.board);
        self.viewports(tx.scale());
        self.sync(tx.clock());
    }

    fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        let activation = self.activation;
        while let Ok(msg) = self.inbox.try_recv() {
            changed |= self.apply(msg, clock);
        }
        if self.activation.is_none() {
            return changed;
        }
        if self.activation != activation {
            self.viewports(tx.scale());
        }
        // The next minute is set here, so check again to arm it.
        while due(&mut self.minute, clock, tx).is_some() {
            let now = DateTime::<Local>::from(tx.wall_time()).fixed_offset();
            self.minute = Some(((), clock + guide_view::minute::until_boundary(now)));
            if self.now.timestamp().div_euclid(60) != now.timestamp().div_euclid(60)
                || self.now.offset() != now.offset()
            {
                self.rollover = Rollover::at(&self.screen, self.now, now)
                    .map(|roll| (roll, clock + Rollover::SECONDS));
                self.now = now;
                self.screen.set_clock(now.to_utc(), *now.offset());
                self.sync(clock);
                changed = true;
            }
        }
        self.tick_count(clock, tx);
        changed |= due(&mut self.rollover, clock, tx).is_some();
        if let Some(ticket) = due(&mut self.group_dwell, clock, tx) {
            self.screen.prefetch(ticket);
            self.dispatch_reads();
        }
        if let Some(wait) = self.icons.admit(&self.catalog, &self.sender) {
            tx.wake_at(clock + wait.as_secs_f64());
        }
        changed
    }

    fn apply(&mut self, msg: Message, clock: f64) -> bool {
        let update = match msg {
            Message::Catalog {
                activation,
                phase,
                revision,
                status,
            } => {
                let resumed = self.activation != activation;
                if resumed {
                    self.activation = activation;
                    self.minute = activation.map(|_| ((), clock));
                    self.rollover = None;
                    self.group_dwell = None;
                    self.icons.hide();
                }
                if phase == Phase::StartupFailed {
                    self.screen.catalog_open_failed();
                    return true;
                }
                if activation.is_none() || (!resumed && self.status_revision == Some(revision)) {
                    return false;
                }
                let Some(status) = status else { return false };
                if self.status_revision.is_none()
                    && let Some(groups) = self.catalog.group_exclusions()
                {
                    self.screen.set_group_exclusions(groups);
                }
                self.status_revision = Some(revision);
                let previous = self.screen.generation();
                self.screen.catalog_status(&status);
                self.setup_catalog(&status);
                self.status = Some(status);
                if previous != self.screen.generation() {
                    self.icons.reset();
                }
                if resumed {
                    self.observe_playback();
                }
                PageUpdate::Applied
            }
            Message::Groups(request, result) => self.screen.groups_completed(request, result),
            Message::Guide(request, result) => self.screen.guide_completed(request, result),
            Message::Variants(preferences) => {
                if self.screen.variant_preferences() == &preferences {
                    return false;
                }
                self.screen.set_variant_preferences(preferences);
                PageUpdate::Applied
            }
            Message::Icon(completion) => return self.icons.apply(completion),
            Message::Source(session, result) => {
                if !self.source_result(session, result) {
                    return false;
                }
                PageUpdate::Applied
            }
            Message::Tune(tune) => {
                self.finish_tune(tune);
                return false;
            }
            Message::Playback(marker) => {
                if self.marker == marker {
                    return false;
                }
                self.marker = marker;
                return true;
            }
        };
        if update == PageUpdate::Superseded || self.activation.is_none() {
            return false;
        }
        self.sync(clock);
        true
    }

    fn sync(&mut self, clock: f64) {
        if self.activation.is_none() {
            return;
        }
        if let Some(setup) = &mut self.setup {
            setup.roster(
                self.screen.generation(),
                self.screen.group_roster_status(),
                self.screen.group_roster(),
            );
        }
        self.catalog.publish_guide(
            &self.screen,
            None,
            sparrow_guide_session::WorkflowDiagnostics {
                hidden_groups: self.screen.exclusions().len(),
                sources_open: self.source.sheet.is_some(),
                editor_open: self.source.editor.is_some(),
                setup: self
                    .setup
                    .as_ref()
                    .map_or("None", |s| setup_ui::step_name(s.step())),
                setup_focus: self
                    .setup
                    .as_ref()
                    .map_or("None", |s| setup_ui::control_name(s.focus())),
                ..Default::default()
            },
        );
        self.dispatch_reads();
        let ticket = self.screen.prefetch_ticket();
        if self.group_dwell.map(|(t, _)| t) != ticket {
            self.group_dwell = ticket.map(|t| (t, clock + GROUP_PREFETCH_DELAY.as_secs_f64()));
        }
        self.icons
            .reconcile(&self.screen, &self.catalog, &self.sender);
    }

    fn dispatch_reads(&mut self) {
        for read in self.screen.take_reads() {
            let task = match read {
                GuideRead::Status => {
                    self.catalog.reconcile_status();
                    continue;
                }
                GuideRead::Groups(request) => self.catalog.read(move |core| {
                    let result = core.list_groups(request.query().clone());
                    Message::Groups(request, result)
                }),
                GuideRead::Guide(request) => self.catalog.read(move |core| {
                    let result = core.guide_window(request.query().clone());
                    Message::Guide(request, result)
                }),
            };
            if let Some(task) = task {
                let sender = self.sender.clone();
                self.catalog.runtime().unwrap().spawn(async move {
                    if let Ok(result) = task.await {
                        sender.send(result);
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
