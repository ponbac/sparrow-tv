//! What was watched on this device, when and for how long. It never leaves the device.
//!
//! Each line of the file is one JSON object. Lines in a row with the same `start`
//! are one stretch of viewing: the first says what was on, and the last says how
//! long it became. A reader takes each line on its own and skips those it can't
//! parse, so a damaged line costs no other stretch.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use serde::Serialize;

use crate::config_store::validate_private_regular_file;

const LOG_FILE: &str = "viewing-log-v1.jsonl";
const OLD_LOG_FILE: &str = "viewing-log-v1.old.jsonl";
/// Years of ordinary viewing. The old file is as large again.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// All times are in seconds, and moments count from 1970.
#[derive(Serialize)]
pub struct ViewingLine {
    pub start: i64,
    /// How long the picture has played since `start`, without interruptions.
    pub seconds: u64,
    /// `None` for a stretch that the log already has.
    #[serde(flatten)]
    pub on_air: Option<OnAir>,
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
    /// The playlist made the Channel for this event.
    pub dedicated: bool,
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

pub(crate) fn append(root: &Path, line: &ViewingLine) -> io::Result<()> {
    let mut file = open(root)?;
    let mut length = file.metadata()?.len();
    // Only a new stretch starts a new file, so its lines stay together.
    if length >= MAX_LOG_BYTES && line.on_air.is_some() {
        fs::rename(root.join(LOG_FILE), root.join(OLD_LOG_FILE))?;
        file = open(root)?;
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

fn open(root: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(LOG_FILE))?;
    validate_private_regular_file(&file.metadata()?).map_err(io::Error::other)?;
    Ok(file)
}
