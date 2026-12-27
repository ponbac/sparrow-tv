//! Keeps the private logs: what the player shows, whichever window or TV it shows
//! it on, and what Home showed.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Local, Utc};
use sparrow_core::{
    CatalogAccess, CatalogGeneration, ChannelId, ChannelSummary, PageLimit, PageRequest,
    ProgrammeSummary, ScheduleQuery, SportsEvent,
};
use sparrow_installed_catalog::{
    ChosenFrom, HomeLine, InstalledCatalog, LoggedChannel, LoggedEvent, LoggedProgramme,
    LoggedSide, OnAir, ViewingLine,
};
use sparrow_installed_playback::tv::{TvPlaybackPhase, TvPlaybackSnapshot, TvTuneTarget};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

use crate::playback::family_order;

/// Anything shorter is zapping past.
const SHORTEST: Duration = Duration::from_secs(10);
/// The most that a power cut can take. Matches also start on these minutes of
/// the clock.
const CHECKPOINT_MILLIS: i64 = 5 * 60 * 1000;

/// One Channel that plays without a pause.
struct Stretch {
    target: TvTuneTarget,
    from: Option<ChosenFrom>,
    start: DateTime<Utc>,
    /// Until the last interruption.
    played: Duration,
    playing_since: Option<Instant>,
    due: Instant,
    on_air: Option<OnAir>,
    /// The log has a line that says what was on.
    logged: bool,
}

impl Stretch {
    fn new(target: TvTuneTarget, from: Option<ChosenFrom>, start: DateTime<Utc>) -> Self {
        let now = Instant::now();
        Self {
            target,
            from,
            start,
            played: Duration::ZERO,
            playing_since: Some(now),
            due: now + SHORTEST,
            on_air: None,
            logged: false,
        }
    }

    fn played(&self) -> Duration {
        self.played
            + self
                .playing_since
                .map_or(Duration::ZERO, |since| since.elapsed())
    }

    fn set_playing(&mut self, playing: bool) {
        if playing != self.playing_since.is_some() {
            self.played = self.played();
            self.playing_since = playing.then(Instant::now);
        }
    }

    /// Logs the viewing until now. If something else came on, a new stretch begins.
    async fn checkpoint(&mut self, listings: &mut Listings, now: DateTime<Utc>) {
        let left = SHORTEST.saturating_sub(self.played());
        if !left.is_zero() {
            self.due = Instant::now() + left;
            return;
        }
        // A refresh can take the Channel out of the catalog while it plays.
        let on_air = listings.on_air(self.target.channel.clone(), now).await;
        let changed = match (&self.on_air, &on_air) {
            (Some(was), Some(is)) => !was.same_broadcast(is),
            _ => false,
        };
        let next = next_checkpoint(on_air.as_ref(), now);
        if self.on_air.is_none() {
            self.on_air = on_air;
        }
        // A refresh can also come in the middle of the lookup. Then try again soon.
        let wait = if self.on_air.is_none() {
            SHORTEST
        } else {
            next
        };
        self.due = Instant::now() + wait;
        self.save(&listings.catalog).await;
        if changed {
            *self = Self::new(self.target.clone(), None, now);
        }
    }

    async fn save(&mut self, catalog: &Arc<InstalledCatalog>) {
        if self.on_air.is_none() {
            return;
        }
        let line = ViewingLine {
            start: self.start.timestamp(),
            seconds: self.played().as_secs(),
            from: self.from.filter(|_| !self.logged),
            on_air: self.on_air.clone().filter(|_| !self.logged),
        };
        match catalog.log_viewing(line).await {
            Ok(()) => self.logged = true,
            // The next line has the whole time again.
            Err(_) => log::warn!("The viewing log missed a line"),
        }
    }
}

/// Until the next five minutes of the clock, or until what is on ends before that.
fn next_checkpoint(on_air: Option<&OnAir>, now: DateTime<Utc>) -> Duration {
    let now = now.timestamp_millis();
    let event = on_air.and_then(|on| Some(on.event.as_ref()?.end));
    let programme = on_air.and_then(|on| Some(on.programme.as_ref()?.end));
    let ends = event.into_iter().chain(programme).map(|end| end * 1000);
    let clock = now - now.rem_euclid(CHECKPOINT_MILLIS) + CHECKPOINT_MILLIS;
    let next = ends.filter(|end| *end > now).fold(clock, i64::min);
    Duration::from_millis((next - now).unsigned_abs())
}

/// The task that keeps the log. Dropping `stop` ends it.
pub(crate) struct ViewingLog {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl ViewingLog {
    pub(crate) fn start(
        catalog: Arc<InstalledCatalog>,
        playback: watch::Receiver<TvPlaybackSnapshot>,
        now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Self {
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(keep_log(catalog, playback, now, stopped));
        Self { stop, task }
    }

    /// Waits until the log has everything that was watched.
    pub(crate) async fn finish(self) {
        drop(self.stop);
        self.task.await.ok();
    }
}

/// The task that writes visits to Home, in the order they end.
pub(crate) struct HomeLog {
    lines: mpsc::UnboundedSender<HomeLine>,
    task: JoinHandle<()>,
}

impl HomeLog {
    pub(crate) fn start(catalog: Arc<InstalledCatalog>) -> Self {
        let (lines, mut ended) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            while let Some(line) = ended.recv().await {
                if catalog.log_home(line).await.is_err() {
                    log::warn!("The Home log missed a visit");
                }
            }
        });
        Self { lines, task }
    }

    pub(crate) fn add(&self, line: HomeLine) {
        self.lines.send(line).ok();
    }

    /// Waits until the log has every visit.
    pub(crate) async fn finish(self) {
        drop(self.lines);
        self.task.await.ok();
    }
}

async fn keep_log(
    catalog: Arc<InstalledCatalog>,
    mut playback: watch::Receiver<TvPlaybackSnapshot>,
    now: impl Fn() -> DateTime<Utc>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut listings = Listings {
        catalog,
        events: None,
    };
    let mut stretch: Option<Stretch> = None;
    let mut choice = Choice::default();
    loop {
        let (selected, (target, playing)) = {
            let state = playback.borrow_and_update();
            (state.selected.clone(), watching(&state))
        };
        match (&mut stretch, target) {
            (Some(stretch), Some(target)) if stretch.target.same_family(&target) => {
                stretch.target = target;
                stretch.set_playing(playing);
            }
            (_, target) => {
                if let Some(mut ended) = stretch.take() {
                    ended.save(&listings.catalog).await;
                    if !ended.logged {
                        choice.from = ended.from;
                    }
                }
                choice.follow(selected.as_ref());
                stretch = target
                    .filter(|_| playing)
                    .map(|target| Stretch::new(target, choice.from.take(), now()));
            }
        }
        let due = stretch.as_ref().map_or_else(Instant::now, |s| s.due);
        tokio::select! {
            changed = playback.changed() => if changed.is_err() { break },
            _ = &mut stop => break,
            () = sleep_until(due), if playing => {
                if let Some(stretch) = &mut stretch {
                    stretch.checkpoint(&mut listings, now()).await;
                }
            }
        }
    }
    if let Some(mut last) = stretch {
        last.save(&listings.catalog).await;
    }
}

/// The last Channel that the viewer chose. The player selects it well before it plays.
#[derive(Default)]
struct Choice {
    channel: Option<TvTuneTarget>,
    /// Until the log has a stretch of it.
    from: Option<ChosenFrom>,
}

impl Choice {
    fn follow(&mut self, selected: Option<&TvTuneTarget>) {
        // Another quality, or another try after a failure, is still the same choice.
        let same = match (&self.channel, selected) {
            (Some(channel), Some(selected)) => channel.same_family(selected),
            _ => false,
        };
        if !same {
            self.from = selected.and_then(|target| target.from);
            self.channel = selected.cloned();
        }
    }
}

/// The Channel that plays, or will again in a moment, and whether it plays now.
fn watching(state: &TvPlaybackSnapshot) -> (Option<TvTuneTarget>, bool) {
    use TvPlaybackPhase::*;
    let over = matches!(state.phase, Idle | Pausing | Paused(_) | Failed { .. });
    let target = state.selected.clone().filter(|_| !over);
    let playing = target.is_some() && state.phase == Playing;
    (target, playing)
}

struct Listings {
    catalog: Arc<InstalledCatalog>,
    /// Reading them goes over the whole catalog.
    events: Option<(CatalogGeneration, Vec<SportsEvent>)>,
}

impl Listings {
    async fn on_air(&mut self, id: ChannelId, now: DateTime<Utc>) -> Option<OnAir> {
        let core = self.catalog.core().clone();
        let generation = core.status().generation()?;
        let known = self.events.take().filter(|(of, _)| *of == generation);
        let (events, on_air) = tokio::task::spawn_blocking(move || {
            let events = match known {
                Some((_, events)) => events,
                None => core
                    .sports_events(generation, &now.with_timezone(&Local))
                    .ok()?,
            };
            let on_air = on_air(&core, generation, &events, &id, now);
            Some((events, on_air))
        })
        .await
        .ok()??;
        self.events = Some((generation, events));
        on_air
    }
}

fn on_air(
    core: &CatalogAccess,
    generation: CatalogGeneration,
    events: &[SportsEvent],
    id: &ChannelId,
    now: DateTime<Utc>,
) -> Option<OnAir> {
    let number = core.channel_number(generation, id).ok()??;
    let family = core.channel_family(generation, number).ok()??;
    let channel = family.variants().iter().find(|c| c.id() == id)?;

    // An event has one of the qualities of an ordinary Channel.
    let event = events.iter().find_map(|event| {
        let way = event.ways.iter().find(|way| {
            let mut variants = family.variants().iter();
            variants.any(|variant| variant.id() == way.channel.id())
        })?;
        (event.is_live(now) || way.dedicated).then(|| logged_event(event, Some(way.dedicated)))
    });
    let page = PageRequest::first(PageLimit::new(1).ok()?);
    let programme = family_order(channel, family.variants()).find_map(|channel| {
        let query = ScheduleQuery::new(channel.id().clone(), page.clone()).with_from(now);
        let schedule = core.schedule(query).ok()?;
        let programme = schedule.items().first()?;
        (programme.starts_at() <= now).then(|| logged_programme(programme))
    });
    Some(OnAir {
        channel: logged_channel(channel),
        event,
        programme,
    })
}

pub fn logged_channel(channel: &ChannelSummary) -> LoggedChannel {
    LoggedChannel {
        id: channel.id().as_str().to_owned(),
        name: channel.name().to_owned(),
        group: channel.group().to_owned(),
    }
}

pub fn logged_event(event: &SportsEvent, dedicated: Option<bool>) -> LoggedEvent {
    let sides = event.sides.iter().flatten().map(|side| LoggedSide {
        name: side.name.clone(),
        team: side.team.map(|team| team.name()),
    });
    LoggedEvent {
        start: event.starts_at.timestamp(),
        end: event.ends_at.timestamp(),
        title: event.title.clone(),
        sides: sides.collect(),
        competition: event.competition,
        other_squad: event.other_squad,
        dedicated,
    }
}

pub fn logged_programme(programme: &ProgrammeSummary) -> LoggedProgramme {
    LoggedProgramme {
        start: programme.starts_at().timestamp(),
        end: programme.ends_at().timestamp(),
        title: programme.title().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chrono::TimeDelta;
    use serde_json::{Value, json};
    use sparrow_core::{ChannelQuery, RefreshTrigger};
    use sparrow_installed_catalog::SourceConfigurationUpdate;
    use sparrow_installed_playback::tv::{TvPauseCause, TvPlaybackFailure};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    use super::*;

    const RECOVERING: TvPlaybackPhase = TvPlaybackPhase::Recovering {
        attempt: 1,
        failure: TvPlaybackFailure::StreamInterrupted,
    };

    /// A player whose clock starts at 20:01:00, with a small invented catalog.
    struct Player {
        catalog: Arc<InstalledCatalog>,
        playback: watch::Sender<TvPlaybackSnapshot>,
        channels: Vec<ChannelSummary>,
        log: ViewingLog,
        guide: Arc<Mutex<String>>,
        _directory: tempfile::TempDir,
    }

    impl Player {
        async fn new() -> Self {
            let today = Local::now().date_naive();
            let clock = |hour, minute| today.and_hms_opt(hour, minute, 0).unwrap();
            let begin = clock(20, 1).and_local_timezone(Local).unwrap().to_utc();
            let stamp = |time: chrono::NaiveDateTime| {
                let time = time.and_local_timezone(Local).unwrap();
                time.format("%Y%m%d%H%M%S %z").to_string()
            };
            let guide = Arc::new(Mutex::new(format!(
                r#"<tv><channel id="c1"/><programme start="{}" stop="{}" channel="c1"><title>Tide tables</title></programme><programme start="{}" stop="{}" channel="c1"><title>Harbour news</title><desc>Not logged</desc></programme></tv>"#,
                stamp(clock(19, 0)),
                stamp(clock(20, 12)),
                stamp(clock(20, 12)),
                stamp(clock(23, 0)),
            )));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let mut playlist = "#EXTM3U\n".to_owned();
            for (id, group, name) in [
                ("c1", "Coast", "Coast One HD".to_owned()),
                ("c1", "Coast", "Coast One SD".to_owned()),
                ("c2", "Coast", "Coast Two".to_owned()),
                (
                    "",
                    "Arena SE",
                    format!(
                        "19:45 Harbour Town ‧ Barcelona Arena SE {}",
                        today.format("%d/%m")
                    ),
                ),
            ] {
                playlist += &format!(
                    "#EXTINF:-1 tvg-id=\"{id}\" group-title=\"{group}\",{name}\n{origin}/viewer/secret/{}.ts\n",
                    playlist.len()
                );
            }
            let served = Arc::clone(&guide);
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut request = String::new();
                    let mut reader = BufReader::new(&mut stream);
                    reader.read_line(&mut request).await.ok();
                    let body = if request.contains("guide.xml") {
                        served.lock().unwrap().clone()
                    } else {
                        playlist.clone()
                    };
                    let length = body.len();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                    );
                    stream.write_all((head + &body).as_bytes()).await.ok();
                }
            });

            let directory = tempfile::tempdir().unwrap();
            let prepared = InstalledCatalog::prepare(directory.path()).unwrap();
            let catalog = prepared.finish_open().await.unwrap();
            let sources = SourceConfigurationUpdate::parse(
                format!("{origin}/list.m3u"),
                Some(format!("{origin}/guide.xml")),
            );
            catalog
                .replace_configuration(sources.unwrap())
                .await
                .unwrap();
            let page = PageRequest::first(PageLimit::new(10).unwrap());
            let channels = catalog.core().list_channels(ChannelQuery::all(page));

            tokio::time::pause();
            let started = Instant::now();
            let now = move || begin + TimeDelta::from_std(started.elapsed()).unwrap();
            let playback = watch::Sender::new(TvPlaybackSnapshot::default());
            let log = ViewingLog::start(catalog.clone(), playback.subscribe(), now);
            Self {
                playback,
                channels: channels.unwrap().items().to_vec(),
                log,
                guide,
                catalog,
                _directory: directory,
            }
        }

        /// The player is in this phase for so many seconds.
        async fn shows(&self, name: &str, phase: TvPlaybackPhase, seconds: u64) {
            self.chosen(name, None, phase, seconds).await;
        }

        async fn chosen(
            &self,
            name: &str,
            from: impl Into<Option<ChosenFrom>>,
            phase: TvPlaybackPhase,
            seconds: u64,
        ) {
            let channel = self.channels.iter().find(|c| c.name().contains(name));
            let channel = channel.unwrap();
            let core = self.catalog.core();
            let generation = core.status().generation().unwrap();
            let family = core.channel_family(generation, channel.number());
            self.playback.send_modify(|state| {
                let family = family.unwrap().unwrap();
                state.selected = Some(TvTuneTarget::from_family(&family, channel, from.into()));
                state.phase = phase;
            });
            tokio::time::sleep(Duration::from_secs(seconds)).await;
        }

        async fn plays(&self, name: &str, seconds: u64) {
            self.shows(name, TvPlaybackPhase::Playing, seconds).await;
        }

        /// The guide now says that a Programme ends at another time.
        async fn corrects_guide(&self, was: &str, is: &str) {
            let guide = self.guide.lock().unwrap().replace(was, is);
            *self.guide.lock().unwrap() = guide;
            let core = self.catalog.core();
            let before = core.status().generation();
            tokio::time::resume();
            core.refresh(RefreshTrigger::Manual).await;
            tokio::time::pause();
            assert_ne!(core.status().generation(), before);
        }

        fn text(&self) -> String {
            let file = self.catalog.private_root().join("viewing-log-v1.jsonl");
            std::fs::read_to_string(file).unwrap_or_default()
        }

        /// Each stretch as its Channel, Programme and seconds.
        fn stretches(&self) -> Vec<(String, String, u64)> {
            let mut stretches = Vec::new();
            let mut start = Value::Null;
            for line in self.text().lines() {
                let line: Value = serde_json::from_str(line).unwrap();
                let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                if line.get("channel").is_some() {
                    start = line["start"].clone();
                    let programme = text(&line["programme"]["title"]);
                    stretches.push((text(&line["channel"]["name"]), programme, 0));
                }
                assert_eq!(line["start"], start);
                stretches.last_mut().unwrap().2 = line["seconds"].as_u64().unwrap();
            }
            stretches
        }
    }

    fn stretch(channel: &str, programme: &str, seconds: u64) -> (String, String, u64) {
        (channel.to_owned(), programme.to_owned(), seconds)
    }

    #[tokio::test]
    async fn each_channel_is_logged_with_what_was_on_but_zapping_past_is_not() {
        let player = Player::new().await;
        player.plays("Coast Two", 9).await;
        player.plays("Harbour Town", 40).await;
        player.plays("Coast One HD", 60).await;
        player.shows("Coast One HD", TvPlaybackPhase::Idle, 1).await;

        let text = player.text();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let start = lines[0]["start"].as_i64().unwrap();
        let kickoff = start - 9 - 16 * 60;
        let event = &player.channels[3];
        assert_eq!(
            lines[0],
            json!({
                "start": start,
                "seconds": 10,
                "channel": {
                    "id": event.id().as_str(),
                    "name": event.name(),
                    "group": "Arena SE",
                },
                "event": {
                    "start": kickoff,
                    "end": lines[0]["event"]["end"],
                    "title": lines[0]["event"]["title"],
                    "sides": [
                        { "name": "Harbour Town", "team": null },
                        { "name": "Barcelona", "team": "Barcelona" },
                    ],
                    "competition": null,
                    "other_squad": false,
                    "dedicated": true,
                },
            })
        );
        assert_eq!(lines[1], json!({ "start": start, "seconds": 40 }));
        assert_eq!(lines[2]["programme"]["title"], "Tide tables");
        assert_eq!(lines[3], json!({ "start": start + 40, "seconds": 60 }));
        assert_eq!(lines.len(), 4);
        for private in ["http", "127.0.0.1", "secret", "Not logged"] {
            assert!(!text.contains(private));
        }
    }

    #[tokio::test]
    async fn an_interruption_or_another_quality_goes_on_but_a_pause_ends_the_stretch() {
        let player = Player::new().await;
        player.plays("Coast One HD", 6).await;
        // Time without a picture does not count.
        player.shows("Coast One HD", RECOVERING, 60).await;
        player.plays("Coast One HD", 3).await;
        assert!(player.text().is_empty());
        player.plays("Coast One HD", 11).await;
        player
            .shows("Coast One SD", TvPlaybackPhase::Stopping, 5)
            .await;
        player.plays("Coast One SD", 20).await;
        let paused = TvPlaybackPhase::Paused(TvPauseCause::User);
        player.shows("Coast One SD", paused, 60).await;
        player.plays("Coast One SD", 30).await;
        player.shows("Coast One SD", RECOVERING, 30).await;
        let failed = TvPlaybackPhase::Failed {
            failure: TvPlaybackFailure::StreamInterrupted,
            can_restart: true,
        };
        player.shows("Coast One SD", failed, 1).await;
        assert_eq!(
            player.stretches(),
            [
                stretch("Coast One HD", "Tide tables", 40),
                stretch("Coast One SD", "Tide tables", 30),
            ]
        );
    }

    #[tokio::test]
    async fn only_the_first_stretch_of_a_choice_says_where_it_was_made() {
        use ChosenFrom::{Guide, Home, Zap};
        use TvPlaybackPhase::{Idle, Playing, Starting, Stopping};
        let failed = TvPlaybackPhase::Failed {
            failure: TvPlaybackFailure::StreamInterrupted,
            can_restart: true,
        };
        let player = Player::new().await;
        // The player selects a Channel before it plays, and a retry is the same choice.
        player.chosen("Coast Two", Home, Starting, 2).await;
        player.chosen("Coast Two", Home, failed, 5).await;
        player.chosen("Coast Two", Home, Starting, 2).await;
        player.chosen("Coast Two", Home, Playing, 5).await;
        player.chosen("Coast Two", Home, failed, 5).await;
        player.chosen("Coast Two", Home, Starting, 2).await;
        player.chosen("Coast Two", Home, Playing, 20).await;
        // Zapping past one more, to a Channel whose best quality does not play.
        player.chosen("Harbour Town", Zap, Stopping, 1).await;
        player.chosen("Coast One HD", Guide, Starting, 1).await;
        player.chosen("Coast One SD", Guide, Starting, 1).await;
        // Until after the next Programme starts.
        player.chosen("Coast One SD", Guide, Playing, 12 * 60).await;
        let paused = TvPlaybackPhase::Paused(TvPauseCause::User);
        player.chosen("Coast One SD", Guide, paused, 60).await;
        player.chosen("Coast One SD", Guide, Playing, 20).await;
        player.playback.send_modify(|state| {
            state.selected = None;
            state.phase = Idle;
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        player.chosen("Coast One SD", Zap, Playing, 20).await;

        let lines = player.text();
        let lines = lines
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap());
        let (first, later): (Vec<_>, Vec<_>) =
            lines.partition(|line| line.get("channel").is_some());
        let from: Vec<_> = first.iter().map(|line| line["from"].as_str()).collect();
        assert_eq!(from, [Some("home"), Some("guide"), None, None, Some("zap")]);
        assert!(later.iter().all(|line| line.get("from").is_none()));
    }

    #[tokio::test]
    async fn the_next_programme_begins_a_stretch_but_a_late_match_does_not() {
        let player = Player::new().await;
        // From 20:01 to 20:23, and then longer than Home gives a match.
        player.plays("Coast One HD", 22 * 60).await;
        player.plays("Harbour Town", 2 * 3600).await;
        // A crash costs what came after 22:20.
        player.log.task.abort();
        assert_eq!(
            player.stretches(),
            [
                stretch("Coast One HD", "Tide tables", 11 * 60),
                stretch("Coast One HD", "Harbour news", 11 * 60),
                stretch(player.channels[3].name(), "", 117 * 60),
            ]
        );
    }

    #[tokio::test]
    async fn a_corrected_guide_does_not_split_a_programme() {
        let player = Player::new().await;
        player.plays("Coast One HD", 13 * 60).await;
        player.corrects_guide("230000", "223000").await;
        player.plays("Coast One HD", 9 * 60).await;
        let programmes = player.stretches().into_iter().map(|(_, title, _)| title);
        assert!(programmes.eq(["Tide tables", "Harbour news"]));
    }

    #[tokio::test]
    async fn quitting_saves_the_last_minutes_and_a_lost_channel_stays_in_the_log() {
        let player = Player::new().await;
        player.plays("Coast Two", 60).await;
        // The next refresh finds a playlist without this Channel.
        let elsewhere = SourceConfigurationUpdate::parse("http://127.0.0.1:9/".into(), None);
        player
            .catalog
            .replace_configuration(elsewhere.unwrap())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(7 * 60)).await;
        player.log.finish().await;
        let file = player.catalog.private_root().join("viewing-log-v1.jsonl");
        let text = std::fs::read_to_string(file).unwrap();
        let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(text.matches("Coast Two").count(), 1);
        assert_eq!(last["seconds"], 8 * 60);
    }
}
