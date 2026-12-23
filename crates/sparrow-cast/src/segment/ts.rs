//! Writes MPEG transport stream segments.

use sparrow_installed_playback::mpegts::{
    AudioCodec, ElementaryStream, PTS_MASK, Programme, SYNC_BYTE, StreamKind, TS_PACKET_BYTES,
    packetize_section, rewritten_pat, rewritten_pmt, write_pts_dts,
};

use super::Content;
use crate::audio::AacFrame;

const AAC_ADTS: u8 = 0x0f;
const LANGUAGE: u8 = 0x0a;

pub(super) struct Writer {
    pat: Vec<u8>,
    pmt: Vec<u8>,
    pmt_pid: u16,
    audio_pid: u16,
    pat_continuity: u8,
    pmt_continuity: u8,
    audio_continuity: u8,
}

impl Writer {
    pub(super) fn new(
        programme: &Programme,
        video: &ElementaryStream,
        audio: Option<&ElementaryStream>,
    ) -> Option<Self> {
        // The converted stream is AAC now, whatever its descriptors said.
        let audio = audio.map(|stream| ElementaryStream {
            stream_type: AAC_ADTS,
            pid: stream.pid,
            descriptors: language(&stream.descriptors),
            kind: StreamKind::Audio(AudioCodec::AacAdts),
            language: None,
            label: None,
        });
        let streams: Vec<_> = std::iter::once(video).chain(&audio).collect();
        Some(Self {
            pat: rewritten_pat(programme),
            pmt: rewritten_pmt(programme, &streams).ok()?,
            pmt_pid: programme.pmt_pid,
            audio_pid: audio.as_ref().map_or(0, |stream| stream.pid),
            pat_continuity: 0,
            pmt_continuity: 0,
            audio_continuity: 0,
        })
    }

    pub(super) fn write(&mut self, content: &[Content]) -> Vec<u8> {
        let mut output = Vec::new();
        packetize_section(0, &self.pat, &mut self.pat_continuity, &mut output);
        packetize_section(
            self.pmt_pid,
            &self.pmt,
            &mut self.pmt_continuity,
            &mut output,
        );
        for item in content {
            match item {
                Content::Picture(packets) => output.extend(packets.iter().flatten()),
                Content::Clock(packet) => output.extend_from_slice(packet),
                Content::Audio(frames) => self.audio(frames, &mut output),
            }
        }
        output
    }

    fn audio(&mut self, frames: &[AacFrame], output: &mut Vec<u8>) {
        let Some(first) = frames.first() else {
            return;
        };
        let mut time = [0x21, 0, 1, 0, 1];
        write_pts_dts(&mut time, first.pts & PTS_MASK);
        let size = 8 + frames.iter().map(|frame| frame.adts.len()).sum::<usize>();
        // Zero leaves the length open, which only a huge packet needs.
        let size = u16::try_from(size).unwrap_or(0).to_be_bytes();
        let mut pes = vec![0, 0, 1, 0xc0, size[0], size[1], 0x84, 0x80, 5];
        pes.extend_from_slice(&time);
        for frame in frames {
            pes.extend_from_slice(&frame.adts);
        }
        packetize_pes(self.audio_pid, &pes, &mut self.audio_continuity, output);
    }
}

fn packetize_pes(pid: u16, pes: &[u8], continuity: &mut u8, output: &mut Vec<u8>) {
    const ROOM: usize = TS_PACKET_BYTES - 4;
    for (index, chunk) in pes.chunks(ROOM).enumerate() {
        let start = if index == 0 { 0x40 } else { 0 };
        let stuffing = ROOM - chunk.len();
        let adaptation = if stuffing > 0 { 0x30 } else { 0x10 };
        output.extend_from_slice(&[
            SYNC_BYTE,
            start | (pid >> 8) as u8 & 0x1f,
            pid as u8,
            adaptation | *continuity,
        ]);
        *continuity = (*continuity + 1) & 0x0f;
        if stuffing > 0 {
            output.push(stuffing as u8 - 1);
            if stuffing > 1 {
                output.push(0);
                output.resize(output.len() + stuffing - 2, 0xff);
            }
        }
        output.extend_from_slice(chunk);
    }
}

/// Keeps the clock of a packet whose payload is replaced.
pub(super) fn clock_only(packet: &[u8; TS_PACKET_BYTES]) -> Option<[u8; TS_PACKET_BYTES]> {
    let has_clock = packet[3] & 0x20 != 0 && packet[4] >= 7 && packet[5] & 0x10 != 0;
    has_clock.then(|| {
        let mut clock = [0xff; TS_PACKET_BYTES];
        clock[..3].copy_from_slice(&packet[..3]);
        clock[1] &= 0x1f;
        clock[3] = 0x20 | packet[3] & 0x0f;
        clock[4] = (TS_PACKET_BYTES - 5) as u8;
        clock[5] = 0x10;
        clock[6..12].copy_from_slice(&packet[6..12]);
        clock
    })
}

fn language(mut descriptors: &[u8]) -> Vec<u8> {
    while let [tag, size, rest @ ..] = descriptors {
        let end = 2 + usize::from(*size);
        if *tag == LANGUAGE && descriptors.len() >= end {
            return descriptors[..end].to_vec();
        }
        descriptors = rest.get(usize::from(*size)..).unwrap_or(&[]);
    }
    Vec::new()
}
