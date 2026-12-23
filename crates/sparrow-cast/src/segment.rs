//! Cuts a live transport stream into pieces a Cast receiver can download.
//!
//! Video is copied untouched. Audio goes through [`AudioConverter`].

mod ts;

use bytes::Bytes;
use sparrow_installed_playback::mpegts::{
    PTS_MASK, PacketFramer, PacketHeader, SectionAssembler, StreamKind, TS_PACKET_BYTES, parse_pat,
    parse_pmt, read_pts_dts, signed_delta,
};

use crate::{
    audio::{AacFrame, AudioConverter},
    nal,
};

/// Short segments start sooner. Receivers begin three behind the newest one.
const SHORTEST_TICKS: i64 = 2 * 90_000 - 9_000;
/// Cut here even without a picture to start from, so memory stays bounded.
const LONGEST_TICKS: i64 = 12 * 90_000;
/// A decode-time step beyond this means the source changed its clock.
const LARGEST_STEP_TICKS: i64 = 3 * 90_000;
/// A 4K picture stays well under this.
const MAX_PICTURE_BYTES: usize = 16 * 1024 * 1024;
/// More than the longest segment takes. A source whose clock stands still
/// would never finish one.
const MAX_SEGMENT_BYTES: usize = 64 * 1024 * 1024;
const H264: u8 = 0x1b;

#[derive(Clone, Debug)]
pub struct Segment {
    pub data: Bytes,
    pub seconds: f64,
    /// The clock or the source changed since the previous segment.
    pub discontinuity: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SegmentError {
    #[error("the stream has no video a Cast receiver can play")]
    UnsupportedVideo,
    #[error("the stream's programme tables are invalid")]
    InvalidProgramme,
    #[error("the stream's clock stands still")]
    Endless,
}

pub struct Segmenter {
    framer: PacketFramer,
    pat: SectionAssembler,
    pmt: SectionAssembler,
    pmt_pid: Option<u16>,
    streams: Option<Streams>,
}

struct Streams {
    writer: ts::Writer,
    video: Pes,
    audio: Option<(Pes, AudioConverter)>,
    pcr_pid: u16,
    codecs: Option<String>,
    current: Option<Current>,
    discontinuity: bool,
}

/// The segment being filled.
struct Current {
    content: Vec<Content>,
    /// How much of the source went into it.
    bytes: usize,
    starts_at: u64,
    last_decode: u64,
    last_step: i64,
    discontinuity: bool,
}

enum Content {
    Picture(Vec<[u8; TS_PACKET_BYTES]>),
    Audio(Vec<AacFrame>),
    Clock([u8; TS_PACKET_BYTES]),
}

/// Collects the packets of one elementary stream until its PES packet ends.
struct Pes {
    pid: u16,
    packets: Vec<[u8; TS_PACKET_BYTES]>,
    payload: Vec<u8>,
}

struct Unit {
    packets: Vec<[u8; TS_PACKET_BYTES]>,
    pts: Option<u64>,
    dts: Option<u64>,
    data: Vec<u8>,
}

impl Default for Segmenter {
    fn default() -> Self {
        Self::new()
    }
}

impl Segmenter {
    pub fn new() -> Self {
        Self {
            framer: PacketFramer::default(),
            pat: SectionAssembler::default(),
            pmt: SectionAssembler::default(),
            pmt_pid: None,
            streams: None,
        }
    }

    /// The RFC 6381 names of the streams, once the first picture has arrived.
    pub fn codecs(&self) -> Option<&str> {
        self.streams.as_ref()?.codecs.as_deref()
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Segment>, SegmentError> {
        let mut finished = Vec::new();
        for packet in self.framer.push(bytes) {
            // A damaged packet costs one glitch. The decoder conceals it.
            let Ok(header) = PacketHeader::parse(&packet) else {
                continue;
            };
            if let Some(streams) = &mut self.streams {
                streams.accept(header, &packet, &mut finished)?;
                continue;
            }
            if header.pid == 0 {
                for section in self.pat.ingest(header, &packet).unwrap_or_default() {
                    self.pmt_pid = parse_pat(&section)
                        .ok()
                        .and_then(|pat| Some(pat.programmes.first()?.pmt_pid));
                }
            } else if Some(header.pid) == self.pmt_pid {
                for section in self.pmt.ingest(header, &packet).unwrap_or_default() {
                    // The tables repeat, so a damaged one isn't the last word.
                    if let Ok(programme) = parse_pmt(&section, header.pid) {
                        self.streams = Some(Streams::new(&programme)?);
                    }
                }
            }
        }
        Ok(finished)
    }
}

impl Streams {
    fn new(
        programme: &sparrow_installed_playback::mpegts::Programme,
    ) -> Result<Self, SegmentError> {
        let video = programme
            .streams
            .iter()
            .find(|stream| matches!(stream.kind, StreamKind::Video))
            .filter(|stream| stream.stream_type == H264)
            .ok_or(SegmentError::UnsupportedVideo)?;
        let audio = programme
            .streams
            .iter()
            .find_map(|stream| match stream.kind {
                StreamKind::Audio(codec) => Some((stream, codec)),
                StreamKind::Video | StreamKind::Other => None,
            });
        Ok(Self {
            writer: ts::Writer::new(programme, video, audio.map(|(stream, _)| stream))
                .ok_or(SegmentError::InvalidProgramme)?,
            video: Pes::new(video.pid),
            audio: audio.map(|(stream, codec)| (Pes::new(stream.pid), AudioConverter::new(codec))),
            pcr_pid: programme.pcr_pid,
            codecs: None,
            current: None,
            discontinuity: false,
        })
    }

    fn accept(
        &mut self,
        header: PacketHeader<'_>,
        packet: &[u8; TS_PACKET_BYTES],
        finished: &mut Vec<Segment>,
    ) -> Result<(), SegmentError> {
        let audio = self.audio.as_ref().map(|(pes, _)| pes.pid);
        if ![Some(self.video.pid), Some(self.pcr_pid), audio].contains(&Some(header.pid)) {
            return Ok(());
        }
        if let Some(current) = &mut self.current {
            current.bytes += TS_PACKET_BYTES;
            if current.bytes > MAX_SEGMENT_BYTES {
                return Err(SegmentError::Endless);
            }
        }
        if header.pid == self.video.pid {
            if let Some(unit) = self.video.push(header, packet) {
                self.picture(unit, finished);
            }
            return Ok(());
        }
        // The converted audio replaces the packets that may carry the clock.
        if header.pid == self.pcr_pid
            && let Some(clock) = ts::clock_only(packet)
            && let Some(current) = &mut self.current
        {
            current.content.push(Content::Clock(clock));
        }
        if let Some((pes, converter)) = &mut self.audio
            && header.pid == pes.pid
            && let Some(unit) = pes.push(header, packet)
        {
            let frames = converter.push(&unit.data, unit.pts);
            if let Some(current) = &mut self.current
                && !frames.is_empty()
            {
                current.content.push(Content::Audio(frames));
            }
        }
        Ok(())
    }

    fn picture(&mut self, unit: Unit, finished: &mut Vec<Segment>) {
        let Some(pts) = unit.pts else {
            // Field pictures and split frames can omit the time. They belong
            // to the picture before them.
            if let Some(current) = &mut self.current {
                current.content.push(Content::Picture(unit.packets));
            }
            return;
        };
        let decode = unit.dts.unwrap_or(pts);
        let starts_here = nal::h264_starts_here(&unit.data);

        let step = self
            .current
            .as_ref()
            .map(|current| signed_delta(decode, current.last_decode));
        if step.is_some_and(|step| step <= 0 || step > LARGEST_STEP_TICKS)
            && let Some(current) = self.current.take()
        {
            let ticks = signed_delta(current.last_decode, current.starts_at) + current.last_step;
            finished.push(self.finish(current, ticks));
            self.discontinuity = true;
        }
        if let Some(current) = &self.current {
            let elapsed = signed_delta(pts, current.starts_at);
            if ((starts_here && elapsed >= SHORTEST_TICKS) || elapsed >= LONGEST_TICKS)
                && let Some(current) = self.current.take()
            {
                finished.push(self.finish(current, elapsed));
                self.begin(pts, decode, step);
            }
        } else if starts_here {
            if self.codecs.is_none() {
                self.codecs = self.describe(&unit.data);
            }
            self.begin(pts, decode, step);
        }
        if let Some(current) = &mut self.current {
            if let Some(step) = step.filter(|step| *step > 0) {
                current.last_step = step;
            }
            current.last_decode = decode;
            current.content.push(Content::Picture(unit.packets));
        }
    }

    fn begin(&mut self, pts: u64, decode: u64, step: Option<i64>) {
        self.current = Some(Current {
            content: Vec::new(),
            bytes: 0,
            starts_at: pts,
            last_decode: decode,
            last_step: step.unwrap_or(3_600),
            discontinuity: std::mem::take(&mut self.discontinuity),
        });
    }

    fn finish(&mut self, current: Current, ticks: i64) -> Segment {
        Segment {
            data: self.writer.write(&current.content).into(),
            seconds: ticks.max(1) as f64 / 90_000.,
            discontinuity: current.discontinuity,
        }
    }

    fn describe(&self, picture: &[u8]) -> Option<String> {
        let parameters = nal::units(picture).find(|unit| unit[0] & 0x1f == 7)?;
        let [_, profile, limits, level, ..] = parameters else {
            return None;
        };
        let audio = if self.audio.is_some() {
            ",mp4a.40.2"
        } else {
            ""
        };
        Some(format!("avc1.{profile:02x}{limits:02x}{level:02x}{audio}"))
    }
}

impl Pes {
    fn new(pid: u16) -> Self {
        Self {
            pid,
            packets: Vec::new(),
            payload: Vec::new(),
        }
    }

    /// Returns the previous unit when this packet starts the next one.
    fn push(&mut self, header: PacketHeader<'_>, packet: &[u8; TS_PACKET_BYTES]) -> Option<Unit> {
        let finished = (header.payload_unit_start && !self.packets.is_empty())
            .then(|| self.take())
            .flatten();
        if header.payload_unit_start || !self.packets.is_empty() {
            self.packets.push(*packet);
            self.payload
                .extend_from_slice(header.payload.unwrap_or(&[]));
        }
        if self.packets.len() * TS_PACKET_BYTES > MAX_PICTURE_BYTES {
            self.take();
        }
        finished
    }

    fn take(&mut self) -> Option<Unit> {
        let packets = std::mem::take(&mut self.packets);
        let mut payload = std::mem::take(&mut self.payload);
        if payload.len() < 9 || !payload.starts_with(&[0, 0, 1]) {
            return None;
        }
        let header = 9 + usize::from(payload[8]);
        if payload.len() < header {
            return None;
        }
        let time = |present: bool, at: usize| {
            (present && header >= at + 5).then(|| read_pts_dts(&payload[at..at + 5]) & PTS_MASK)
        };
        let pts = time(payload[7] & 0x80 != 0, 9);
        let dts = time(payload[7] & 0xc0 == 0xc0, 14);
        payload.drain(..header);
        Some(Unit {
            packets,
            pts,
            dts,
            data: payload,
        })
    }
}

#[cfg(test)]
mod tests;
