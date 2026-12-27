//! What was watched on this device, and what Home showed. It never leaves the device.
//!
//! Each line of a file is one JSON object. A reader takes each line on its own and
//! skips those it can't parse, so a damaged line costs no other.
//!
//! In the viewing log, lines in a row with the same `start` are one stretch of
//! viewing: the first says what was on, and the last says how long it became. In the
//! Home log, each line is one visit.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use serde::Serialize;

use crate::config_store::validate_private_regular_file;

/// The files, without their extension.
pub(crate) const VIEWING_LOG: &str = "viewing-log-v1";
pub(crate) const HOME_LOG: &str = "home-log-v1";
/// Years of viewing, and about one of visits to Home. The old file is as large again.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// All times are in seconds, and moments count from 1970.
#[derive(Serialize)]
pub struct ViewingLine {
    pub start: i64,
    /// How long the picture has played since `start`, without interruptions.
    pub seconds: u64,
    /// Where the viewer chose the Channel, on the first line after that. `None` when
    /// earlier viewing goes on, as after a pause or when the next Programme starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<ChosenFrom>,
    /// `None` for a stretch that the log already has.
    #[serde(flatten)]
    pub on_air: Option<OnAir>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenFrom {
    Home,
    Guide,
    Search,
    Zap,
    AgentControl,
}

/// One visit to Home, until it closes or something covers it.
#[derive(Serialize)]
pub struct HomeLine {
    pub start: i64,
    pub seconds: u64,
    /// What the viewer had on screen, in the order it came.
    pub shown: Vec<HomeShown>,
}

#[derive(Serialize)]
pub struct HomeShown {
    pub row: HomeLogRow,
    /// Where in the row it was at first, from 0.
    pub place: usize,
    /// It was also shown large above the rows.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub large: bool,
    /// The Channels that the viewer pressed Watch for, first one first. Whether they
    /// played is in the viewing log.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<String>,
    #[serde(flatten)]
    pub item: HomeLogItem,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeLogRow {
    Live,
    Later,
    Channels,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum HomeLogItem {
    Event {
        event: LoggedEvent,
    },
    Channel {
        channel: LoggedChannel,
        #[serde(skip_serializing_if = "Option::is_none")]
        programme: Option<LoggedProgramme>,
    },
}

#[derive(Clone, Serialize)]
pub struct OnAir {
    pub channel: LoggedChannel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<LoggedEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub programme: Option<LoggedProgramme>,
}

impl OnAir {
    /// Whether both have the same event and Programme. A refresh can correct
    /// their other details.
    pub fn same_broadcast(&self, other: &Self) -> bool {
        let event = |on: &Self| on.event.as_ref().map(|e| (e.start, e.title.clone()));
        let programme = |on: &Self| on.programme.as_ref().map(|p| (p.start, p.title.clone()));
        event(self) == event(other) && programme(self) == programme(other)
    }
}

/// Names and groups also find the Channel in a playlist from another day.
#[derive(Clone, Serialize)]
pub struct LoggedChannel {
    pub id: String,
    pub name: String,
    pub group: String,
}

#[derive(Clone, Serialize)]
pub struct LoggedEvent {
    pub start: i64,
    /// A guess for most events.
    pub end: i64,
    pub title: String,
    /// Both sides of a match, or none.
    pub sides: Vec<LoggedSide>,
    pub competition: Option<&'static str>,
    pub other_squad: bool,
    /// The playlist made the Channel for this event. `None` without a Channel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dedicated: Option<bool>,
}

#[derive(Clone, Serialize)]
pub struct LoggedSide {
    pub name: String,
    pub team: Option<&'static str>,
}

#[derive(Clone, Serialize)]
pub struct LoggedProgramme {
    pub start: i64,
    pub end: i64,
    pub title: String,
}

/// A full log only makes room for a line that `begins` something, so that the lines
/// of one stretch stay together.
pub(crate) fn append(
    root: &Path,
    log: &str,
    line: &impl Serialize,
    begins: bool,
) -> io::Result<()> {
    let path = root.join(format!("{log}.jsonl"));
    let mut file = open(&path)?;
    let mut length = file.metadata()?.len();
    if length >= MAX_LOG_BYTES && begins {
        fs::rename(&path, root.join(format!("{log}.old.jsonl")))?;
        file = open(&path)?;
        length = 0;
    }
    let mut bytes = Vec::new();
    // Power can go in the middle of a line. The next one must not join it.
    if length > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            bytes.push(b'\n');
        }
    }
    serde_json::to_writer(&mut bytes, line)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()?;
    if length == 0 {
        File::open(root)?.sync_all()?;
    }
    Ok(())
}

fn open(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    validate_private_regular_file(&file.metadata()?).map_err(io::Error::other)?;
    Ok(file)
}
