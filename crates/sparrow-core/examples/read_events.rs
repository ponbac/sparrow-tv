//! Prints every sports event that Home reads from a playlist and a guide on disk,
//! as one JSON object per line. `scripts/playlist-history/collect.py` runs it.
//!
//!     read_events PLAYLIST GUIDE NOW

#[path = "../tests/support/mod.rs"]
mod support;

use chrono::DateTime;
use chrono_tz::Europe::Stockholm;
use serde_json::json;
use sparrow_core::{SourceConfigurationInput, SparrowCore};
use support::{MemorySnapshotStore, ScriptedSource, adapters};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [playlist, guide, now] = &arguments[..] else {
        panic!("usage: read_events PLAYLIST GUIDE NOW");
    };
    let read = |path: &String| std::fs::read(path).expect("a readable file");
    let now = DateTime::parse_from_rfc3339(now)
        .expect("NOW such as 2026-12-27T18:30:00+01:00")
        .with_timezone(&Stockholm);
    let source = ScriptedSource::from_bytes(read(playlist)).with_epg_bytes(read(guide));
    let configuration = SparrowCore::parse_source_configuration(SourceConfigurationInput::new(
        "http://history.invalid/m3u",
        Some("http://history.invalid/epg"),
    ))
    .expect("a valid configuration");
    let core = SparrowCore::bootstrap(
        Some(configuration),
        adapters(source, MemorySnapshotStore::default()),
    )
    .await
    .expect("the core starts");
    let generation = core.status().generation().expect("a readable playlist");
    for event in &core.sports_events(generation, &now).expect("events") {
        let sides = event.sides.iter().flatten();
        let ways = event.ways.iter();
        let line = json!({
            "start": event.starts_at.timestamp(),
            "end": event.ends_at.timestamp(),
            "title": event.title,
            "competition": event.competition,
            "other_squad": event.other_squad,
            "appeal": event.appeal,
            "sides": sides
                .map(|side| json!({"name": side.name, "team": side.team.map(|team| team.name())}))
                .collect::<Vec<_>>(),
            "ways": ways
                .map(|way| json!({"channel": way.channel.name(), "label": way.label, "dedicated": way.dedicated}))
                .collect::<Vec<_>>(),
        });
        println!("{line}");
    }
}
