//! Measures how much of an M3U payload becomes Events.
//!
//! ```text
//! cargo run -p sparrow-core --example event_coverage -- <path-to-m3u> [--show-unparsed] [--acquired-at <RFC 3339>]
//! ```
//!
//! It runs the parser and catalog build a publication uses and prints counts.
//! The acquisition time, which Event listings take their year from, defaults
//! to the file's modification time: an installed app writes a payload file
//! only when it acquires new bytes.
//!
//! Only counts are printed by default, including on errors. `--show-unparsed`
//! also prints the names of Channels in Channel Groups that hold Events but
//! did not parse; use it for local debugging and do not paste its output
//! anywhere. A name carrying a URL-like value is never printed, only counted.
//! Nothing else from the payload, and never a Playback Source, is printed.

use std::{fs::File, io::BufReader, process::ExitCode};

use chrono::{DateTime, Utc};
use sparrow_core::SparrowCore;

const USAGE: &str =
    "usage: event_coverage <path-to-m3u> [--show-unparsed] [--acquired-at <RFC 3339>]";

fn main() -> ExitCode {
    let mut path = None;
    let mut show_unparsed = false;
    let mut acquired_at = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--show-unparsed" => show_unparsed = true,
            "--acquired-at" => {
                let Some(value) = args.next().and_then(|value| {
                    DateTime::parse_from_rfc3339(&value)
                        .ok()
                        .map(|value| value.with_timezone(&Utc))
                }) else {
                    eprintln!("--acquired-at needs an RFC 3339 instant");
                    return ExitCode::FAILURE;
                };
                acquired_at = Some(value);
            }
            _ if path.is_none() => path = Some(arg),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("cannot open the M3U payload: {}", error.kind());
            return ExitCode::FAILURE;
        }
    };
    let acquired_at = acquired_at.unwrap_or_else(|| {
        file.metadata()
            .and_then(|metadata| metadata.modified())
            .map_or_else(|_| Utc::now(), DateTime::<Utc>::from)
    });

    let coverage = match SparrowCore::measure_event_coverage(&mut BufReader::new(file), acquired_at)
    {
        Ok(coverage) => coverage,
        Err(failure) => {
            // `SafeFailure` describes a failure without payload content.
            eprintln!("the M3U payload did not parse: {failure}");
            return ExitCode::FAILURE;
        }
    };

    println!(
        "acquired at                     {}",
        acquired_at.to_rfc3339()
    );
    println!("live Channels                   {}", coverage.live_channels);
    println!(
        "Event Channels                  {}",
        coverage.event_channels()
    );
    println!(
        "  time-first                    {}",
        coverage.time_first_channels
    );
    println!(
        "  status-first                  {}",
        coverage.status_first_channels
    );
    println!(
        "  slot-suffixed                 {}",
        coverage.slot_suffixed_channels
    );
    println!(
        "listings with two sides         {}",
        coverage.two_sided_listings
    );
    println!("Events after merging            {}", coverage.events);
    println!(
        "  carried by several Channels   {}",
        coverage.events_with_several_carriers
    );
    println!(
        "unparsed in Event groups        {}",
        coverage.unparsed_in_event_groups.len() + coverage.unparsed_with_url_in_event_groups
    );
    println!(
        "  carrying a URL-like value     {}",
        coverage.unparsed_with_url_in_event_groups
    );
    if show_unparsed {
        for name in &coverage.unparsed_in_event_groups {
            debug_assert!(!name.contains("://"));
            println!("  {name}");
        }
    }
    ExitCode::SUCCESS
}
