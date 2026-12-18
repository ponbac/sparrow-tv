use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sparrow_installed_catalog::WatchedChannel;

use super::*;

fn channel(number: u32) -> ChannelId {
    ChannelId::parse(format!("ch1_{number:064x}")).unwrap()
}

/// A recorder on fabricated instants, with a catalog of invented Channels:
/// number → (display name, family numbers). It plays the driver's part:
/// it resolves Channels and creates ids.
struct Harness {
    recorder: Recorder,
    start: Instant,
    wall: DateTime<Utc>,
    /// Wall-clock time that passed while the monotonic clock stood still.
    asleep: Duration,
    catalog: HashMap<u32, (&'static str, Vec<u32>)>,
    /// The id of every viewing opened, in order.
    opened: Vec<WatchRecordId>,
    effects: Vec<RecorderEffect>,
}

impl Harness {
    fn new(catalog: &[(u32, &'static str, &[u32])]) -> Self {
        Self {
            recorder: Recorder::new(WatchPolicy::STANDARD),
            start: Instant::now(),
            wall: DateTime::parse_from_rfc3339("2026-12-05T19:00:00Z")
                .unwrap()
                .to_utc(),
            asleep: Duration::ZERO,
            catalog: catalog
                .iter()
                .map(|(number, name, family)| (*number, (*name, family.to_vec())))
                .collect(),
            opened: Vec::new(),
            effects: Vec::new(),
        }
    }

    fn at(&self, millis: u64) -> Instant {
        self.start + Duration::from_millis(millis)
    }

    fn wall_at(&self, millis: u64) -> DateTime<Utc> {
        self.wall + self.asleep + Duration::from_millis(millis)
    }

    fn moment(&self, millis: u64) -> Moment {
        Moment {
            at: self.at(millis),
            wall: self.wall_at(millis),
        }
    }

    /// A standby: the wall clock runs on, the monotonic clock does not.
    fn sleep(&mut self, duration: Duration) {
        self.asleep += duration;
    }

    fn confirmed(&mut self, number: u32, millis: u64) {
        let moment = self.moment(millis);
        let Self {
            recorder,
            catalog,
            opened,
            effects,
            ..
        } = self;
        let effect = recorder.picture_confirmed(&channel(number), moment, || {
            let (name, family) = catalog.get(&number)?;
            let id = WatchRecordId::random();
            opened.push(id.clone());
            Some(Opening {
                id,
                channel: WatchedChannel::new(name, "Fjordline", None).unwrap(),
                family: family.iter().copied().map(channel).collect(),
            })
        });
        effects.extend(effect);
    }

    fn lost(&mut self, millis: u64) {
        let effect = self.recorder.picture_lost(self.moment(millis));
        self.effects.extend(effect);
    }

    fn ended(&mut self, millis: u64) {
        let effect = self.recorder.session_ended(self.moment(millis));
        self.effects.extend(effect);
    }

    fn tick(&mut self, millis: u64) {
        let effect = self.recorder.tick(self.at(millis));
        self.effects.extend(effect);
    }

    fn take(&mut self) -> Vec<RecorderEffect> {
        std::mem::take(&mut self.effects)
    }

    fn closed(&mut self) -> Vec<WatchRecord> {
        self.take()
            .into_iter()
            .filter_map(|effect| match effect {
                RecorderEffect::Close(record) => Some(record),
                RecorderEffect::Checkpoint(_) => None,
            })
            .collect()
    }
}

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;

fn checkpoint_seconds(effects: &[RecorderEffect]) -> Vec<u32> {
    effects
        .iter()
        .map(|effect| match effect {
            RecorderEffect::Checkpoint(viewing) => viewing.watched_seconds(),
            other => panic!("expected a checkpoint, got {other:?}"),
        })
        .collect()
}

#[test]
fn only_confirmed_playing_time_counts() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND); // recovering
    run.confirmed(1, 130 * SECOND);
    run.lost(200 * SECOND); // paused
    run.confirmed(1, 1_000 * SECOND);
    run.ended(1_060 * SECOND);

    let records = run.closed();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.id(), &run.opened[0], "the id the driver created");
    assert_eq!(record.watched_seconds(), 100 + 70 + 60);
    assert_eq!(record.started_at(), run.wall_at(0));
    assert_eq!(record.ended_at(), run.wall_at(1_060 * SECOND));
    assert_eq!(record.channel().name(), "Fjord Sport");
}

#[test]
fn a_quality_switch_inside_the_family_continues_whatever_the_names() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1, 2]), (2, "FJORD sport", &[1, 2])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND);
    run.confirmed(2, 101 * SECOND);
    assert_eq!(run.opened.len(), 1, "the catalog is not asked again");
    run.ended(200 * SECOND);

    let records = run.closed();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].watched_seconds(), 199);
    assert_eq!(records[0].channel().name(), "Fjord Sport");
}

#[test]
fn a_same_named_channel_of_another_family_starts_a_new_viewing() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1, 2]), (3, "Fjord Sport", &[3])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND);
    run.confirmed(3, 101 * SECOND);
    run.ended(200 * SECOND);

    let records = run.closed();
    assert_eq!(records.len(), 2);
    assert_eq!(
        [records[0].id(), records[1].id()],
        [&run.opened[0], &run.opened[1]]
    );
    assert_eq!(records[0].ended_at(), run.wall_at(100 * SECOND));
    assert_eq!(records[1].started_at(), run.wall_at(101 * SECOND));
    assert_eq!(records[1].watched_seconds(), 99);
}

#[test]
fn a_viewing_under_a_minute_leaves_nothing() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(59 * SECOND);
    run.ended(59 * SECOND);
    assert_eq!(run.take(), []);

    // A Channel the catalog cannot resolve opens nothing.
    run.confirmed(9, MINUTE);
    run.lost(10 * MINUTE);
    run.ended(10 * MINUTE);
    assert_eq!(run.take(), []);
}

#[test]
fn a_stop_then_a_tune_to_the_same_channel_is_two_viewings() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND);
    run.ended(100 * SECOND);
    run.confirmed(1, 100 * SECOND);
    run.ended(200 * SECOND);

    let records = run.closed();
    assert_eq!(records.len(), 2);
    assert_ne!(records[0].id(), records[1].id());
}

#[test]
fn resuming_after_the_gap_splits_at_the_last_playing_moment() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND);
    // Exactly the gap still continues.
    run.confirmed(1, 100 * SECOND + 30 * MINUTE);
    run.lost(200 * SECOND + 30 * MINUTE);
    assert!(run.closed().is_empty());

    let resumed = 200 * SECOND + 60 * MINUTE + 1;
    run.confirmed(1, resumed);
    let first = run.closed();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].ended_at(), run.wall_at(200 * SECOND + 30 * MINUTE));
    assert_eq!(first[0].watched_seconds(), 200);

    run.ended(resumed + MINUTE);
    let second = run.closed();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].started_at(), run.wall_at(resumed));
    assert_eq!(second[0].watched_seconds(), 60);
}

#[test]
fn the_gap_is_read_on_the_wall_clock_so_a_standby_counts() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(100 * SECOND);
    let lost_at = run.wall_at(100 * SECOND);
    run.sleep(Duration::from_secs(31 * 60));
    // One monotonic second later, but 31 minutes on the wall clock.
    run.confirmed(1, 101 * SECOND);
    let first = run.closed();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].ended_at(), lost_at);
    assert_eq!(first[0].watched_seconds(), 100);

    run.ended(201 * SECOND);
    let second = run.closed();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].started_at(), run.wall_at(101 * SECOND));
    // Span and playing time stay on the monotonic clock.
    assert_eq!(second[0].watched_seconds(), 100);
    assert_eq!(second[0].ended_at(), run.wall_at(201 * SECOND));
}

#[test]
fn checkpoints_lag_at_most_an_interval_while_playing_and_are_current_otherwise() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    // (a) every five minutes of unsaved playing time.
    assert_eq!(run.recorder.next_checkpoint(), Some(run.at(5 * MINUTE)));
    run.tick(5 * MINUTE - 1);
    assert_eq!(run.take(), []);
    run.tick(5 * MINUTE);
    assert_eq!(checkpoint_seconds(&run.take()), [300]);
    assert_eq!(run.recorder.next_checkpoint(), Some(run.at(10 * MINUTE)));

    // (b) leaving `Playing` with anything unsaved, once.
    run.lost(6 * MINUTE);
    run.lost(6 * MINUTE + SECOND);
    assert_eq!(checkpoint_seconds(&run.take()), [360]);
    assert_eq!(run.recorder.next_checkpoint(), None);

    // The interval counts from that checkpoint.
    run.confirmed(1, 8 * MINUTE);
    assert_eq!(run.recorder.next_checkpoint(), Some(run.at(13 * MINUTE)));
}

#[test]
fn nothing_is_checkpointed_before_the_minimum() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    run.confirmed(1, 0);
    run.lost(30 * SECOND);
    assert_eq!(run.take(), []);
    run.confirmed(1, MINUTE);
    // Thirty seconds already played: the first checkpoint is still due when
    // five minutes have played.
    assert_eq!(
        run.recorder.next_checkpoint(),
        Some(run.at(MINUTE + 270 * SECOND))
    );
    run.lost(MINUTE + 30 * SECOND);
    assert_eq!(checkpoint_seconds(&run.take()), [60]);
}

#[test]
fn watched_seconds_never_exceed_the_span() {
    let mut run = Harness::new(&[(1, "Fjord Sport", &[1])]);
    let mut now = 0;
    for step in 0..400_u64 {
        now += 997 + (step * 7_919) % 61_003;
        match step % 5 {
            0 | 3 => run.confirmed(1, now),
            1 | 2 => run.lost(now),
            _ => run.tick(now),
        }
        if step % 97 == 96 {
            run.ended(now);
        }
    }
    run.ended(now);
    let records: Vec<WatchRecord> = run
        .take()
        .into_iter()
        .map(|effect| match effect {
            RecorderEffect::Checkpoint(record) | RecorderEffect::Close(record) => record,
        })
        .collect();
    assert!(records.len() > 10);
    for record in records {
        let span = record.ended_at().signed_duration_since(record.started_at());
        assert!(i64::from(record.watched_seconds()) <= span.num_seconds());
    }
}

#[test]
fn a_forgotten_viewing_records_nothing_more_and_the_next_picture_opens_a_new_one() {
    let mut run = Harness::new(&[(1, "Orbit Play", &[1])]);
    run.confirmed(1, 0);
    run.tick(5 * MINUTE);
    assert_eq!(checkpoint_seconds(&run.take()), [300]);

    run.recorder.forget();
    assert_eq!(run.recorder.next_checkpoint(), None);
    run.lost(7 * MINUTE);
    run.ended(7 * MINUTE);
    assert_eq!(run.take(), [], "the rest of the stretch is not recorded");

    run.confirmed(1, 8 * MINUTE);
    run.ended(10 * MINUTE);
    let records = run.closed();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id(), &run.opened[1], "a new viewing");
    assert_eq!(records[0].watched_seconds(), 120);
    assert_eq!(records[0].started_at(), run.wall_at(8 * MINUTE));
}

#[test]
fn a_restored_checkpoint_is_the_last_one_written_and_the_viewing_stays_unsaved() {
    let mut run = Harness::new(&[(1, "Orbit Play", &[1])]);
    run.confirmed(1, 0);
    assert_eq!(run.recorder.restore_checkpoint(), None, "none written yet");
    run.tick(5 * MINUTE);
    let written = run.take();
    assert_eq!(checkpoint_seconds(&written), [300]);

    // Two more minutes of playing change nothing that is restored.
    let restored = run.recorder.restore_checkpoint();
    assert_eq!(Vec::from_iter(restored), written);
    // Unsaved: the interval counts from nothing again, and a loss writes.
    assert_eq!(run.recorder.next_checkpoint(), Some(run.at(5 * MINUTE)));
    run.lost(7 * MINUTE);
    assert_eq!(checkpoint_seconds(&run.take()), [420]);
}
