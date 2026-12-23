//! MPEG transport stream packets, tables and timestamps.
//!
//! The installed players read these streams through the Audio Track selector.
//! The Cast relay reads the selector's output to cut it into segments.

use std::collections::HashSet;

use bytes::{Buf, BytesMut};

use crate::TransportStreamError;

pub const TS_PACKET_BYTES: usize = 188;
pub const SYNC_BYTE: u8 = 0x47;
const MAX_SECTION_BYTES: usize = 1024;
const MAX_LABEL_BYTES: usize = 96;
const MAX_AUDIO_TRACKS: usize = 32;
pub const PTS_MASK: u64 = (1 << 33) - 1;
const PTS_HALF: u64 = 1 << 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioCodec {
    Mpeg1Audio,
    Mpeg2Audio,
    AacAdts,
    AacLatm,
    Ac3,
    Eac3,
}

#[derive(Default)]
pub struct PacketFramer {
    bytes: BytesMut,
    synchronized: bool,
}

impl PacketFramer {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<[u8; TS_PACKET_BYTES]> {
        self.bytes.extend_from_slice(bytes);
        let mut packets = Vec::new();
        loop {
            if !self.synchronized {
                let Some(offset) = sync_offset(&self.bytes) else {
                    let retain = self.bytes.len().min(TS_PACKET_BYTES * 2);
                    let discard = self.bytes.len() - retain;
                    self.bytes.advance(discard);
                    break;
                };
                self.bytes.advance(offset);
                self.synchronized = true;
            }
            if self.bytes.len() < TS_PACKET_BYTES {
                break;
            }
            if self.bytes[0] != SYNC_BYTE
                || (self.bytes.len() > TS_PACKET_BYTES && self.bytes[TS_PACKET_BYTES] != SYNC_BYTE)
            {
                self.bytes.advance(1);
                self.synchronized = false;
                continue;
            }
            let bytes = self.bytes.split_to(TS_PACKET_BYTES);
            let mut packet = [0_u8; TS_PACKET_BYTES];
            packet.copy_from_slice(&bytes);
            packets.push(packet);
        }
        packets
    }
}

fn sync_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < TS_PACKET_BYTES * 2 + 1 {
        return None;
    }
    (0..=bytes.len() - (TS_PACKET_BYTES * 2 + 1)).find(|offset| {
        bytes[*offset] == SYNC_BYTE
            && bytes[*offset + TS_PACKET_BYTES] == SYNC_BYTE
            && bytes[*offset + TS_PACKET_BYTES * 2] == SYNC_BYTE
    })
}

#[derive(Clone, Copy)]
pub struct PacketHeader<'a> {
    pub pid: u16,
    pub payload_unit_start: bool,
    pub continuity: u8,
    pub payload: Option<&'a [u8]>,
}

impl<'a> PacketHeader<'a> {
    pub fn parse(packet: &'a [u8; TS_PACKET_BYTES]) -> Result<Self, TransportStreamError> {
        if packet[0] != SYNC_BYTE || packet[1] & 0x80 != 0 {
            return Err(TransportStreamError::InvalidProgramme);
        }
        let pid = (u16::from(packet[1] & 0x1f) << 8) | u16::from(packet[2]);
        let payload_unit_start = packet[1] & 0x40 != 0;
        let adaptation_control = (packet[3] >> 4) & 0x03;
        if adaptation_control == 0 {
            return Err(TransportStreamError::InvalidProgramme);
        }
        let has_payload = adaptation_control & 0x01 != 0;
        let has_adaptation = adaptation_control & 0x02 != 0;
        let mut offset = 4_usize;
        if has_adaptation {
            let adaptation_length = usize::from(packet[offset]);
            offset = offset
                .checked_add(1 + adaptation_length)
                .ok_or(TransportStreamError::InvalidProgramme)?;
            if offset > TS_PACKET_BYTES {
                return Err(TransportStreamError::InvalidProgramme);
            }
        }
        let payload = (has_payload && offset < TS_PACKET_BYTES).then_some(&packet[offset..]);
        Ok(Self {
            pid,
            payload_unit_start,
            continuity: packet[3] & 0x0f,
            payload,
        })
    }
}

#[derive(Default)]
pub struct SectionAssembler {
    bytes: Vec<u8>,
    expected: Option<usize>,
    continuity: Option<u8>,
}

impl SectionAssembler {
    pub fn ingest(
        &mut self,
        header: PacketHeader<'_>,
        _packet: &[u8; TS_PACKET_BYTES],
    ) -> Result<Vec<Vec<u8>>, TransportStreamError> {
        let Some(payload) = header.payload else {
            return Ok(Vec::new());
        };
        if self
            .continuity
            .is_some_and(|previous| header.continuity != (previous + 1) & 0x0f)
        {
            self.reset();
        }
        self.continuity = Some(header.continuity);

        let mut completed = Vec::new();
        if header.payload_unit_start {
            let Some((&pointer, remainder)) = payload.split_first() else {
                return Err(TransportStreamError::InvalidProgramme);
            };
            let pointer = usize::from(pointer);
            if pointer > remainder.len() {
                return Err(TransportStreamError::InvalidProgramme);
            }
            if !self.bytes.is_empty() && pointer > 0 {
                self.consume(&remainder[..pointer], &mut completed)?;
            }
            self.reset_section();
            self.consume(&remainder[pointer..], &mut completed)?;
        } else if !self.bytes.is_empty() {
            self.consume(payload, &mut completed)?;
        }
        Ok(completed)
    }

    fn consume(
        &mut self,
        mut bytes: &[u8],
        completed: &mut Vec<Vec<u8>>,
    ) -> Result<(), TransportStreamError> {
        while !bytes.is_empty() {
            if self.bytes.is_empty() && bytes[0] == 0xff {
                return Ok(());
            }
            let needed_for_header = 3_usize.saturating_sub(self.bytes.len());
            if needed_for_header > 0 {
                let take = needed_for_header.min(bytes.len());
                self.bytes.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if self.bytes.len() < 3 {
                    return Ok(());
                }
                let section_length =
                    (usize::from(self.bytes[1] & 0x0f) << 8) | usize::from(self.bytes[2]);
                let expected = 3 + section_length;
                if !(8..=MAX_SECTION_BYTES).contains(&expected) {
                    self.reset_section();
                    return Err(TransportStreamError::InvalidProgramme);
                }
                self.expected = Some(expected);
            }
            let expected = self.expected.expect("section header establishes its size");
            let take = (expected - self.bytes.len()).min(bytes.len());
            self.bytes.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.bytes.len() == expected {
                completed.push(std::mem::take(&mut self.bytes));
                self.expected = None;
            }
        }
        Ok(())
    }

    fn reset_section(&mut self) {
        self.bytes.clear();
        self.expected = None;
    }

    fn reset(&mut self) {
        self.reset_section();
        self.continuity = None;
    }
}

pub struct Pat {
    pub transport_stream_id: u16,
    pub version: u8,
    pub programmes: Vec<ProgramReference>,
}

#[derive(Clone, Copy)]
pub struct ProgramReference {
    pub program_number: u16,
    pub pmt_pid: u16,
}

pub fn parse_pat(section: &[u8]) -> Result<Pat, TransportStreamError> {
    validate_section(section, 0x00)?;
    if section.len() < 12 || section[5] & 0x01 == 0 {
        return Err(TransportStreamError::InvalidProgramme);
    }
    let entries = &section[8..section.len() - 4];
    let (entries, remainder) = entries.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(TransportStreamError::InvalidProgramme);
    }
    let transport_stream_id = u16::from_be_bytes([section[3], section[4]]);
    let version = (section[5] >> 1) & 0x1f;
    let mut programmes = Vec::new();
    let mut program_numbers = HashSet::new();
    let mut pmt_pids = HashSet::new();
    for entry in entries {
        let program_number = u16::from_be_bytes([entry[0], entry[1]]);
        if program_number == 0 {
            continue;
        }
        let pmt_pid = (u16::from(entry[2] & 0x1f) << 8) | u16::from(entry[3]);
        if pmt_pid == 0
            || pmt_pid == 0x1fff
            || !program_numbers.insert(program_number)
            || !pmt_pids.insert(pmt_pid)
        {
            return Err(TransportStreamError::InvalidProgramme);
        }
        programmes.push(ProgramReference {
            program_number,
            pmt_pid,
        });
    }
    if programmes.is_empty() {
        return Err(TransportStreamError::InvalidProgramme);
    }
    Ok(Pat {
        transport_stream_id,
        version,
        programmes,
    })
}

pub struct Programme {
    pub transport_stream_id: u16,
    pub pat_version: u8,
    pub program_number: u16,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub version: u8,
    pub program_descriptors: Vec<u8>,
    pub streams: Vec<ElementaryStream>,
}

pub struct ElementaryStream {
    pub stream_type: u8,
    pub pid: u16,
    pub descriptors: Vec<u8>,
    pub kind: StreamKind,
    pub language: Option<String>,
    pub label: Option<String>,
}

#[derive(Clone, Copy)]
pub enum StreamKind {
    Video,
    Audio(AudioCodec),
    Other,
}

pub fn parse_pmt(section: &[u8], pmt_pid: u16) -> Result<Programme, TransportStreamError> {
    validate_section(section, 0x02)?;
    if section.len() < 16 || section[5] & 0x01 == 0 {
        return Err(TransportStreamError::InvalidProgramme);
    }
    let program_number = u16::from_be_bytes([section[3], section[4]]);
    let version = (section[5] >> 1) & 0x1f;
    let pcr_pid = (u16::from(section[8] & 0x1f) << 8) | u16::from(section[9]);
    let program_info_length = (usize::from(section[10] & 0x0f) << 8) | usize::from(section[11]);
    let crc_start = section.len() - 4;
    let streams_start = 12_usize
        .checked_add(program_info_length)
        .ok_or(TransportStreamError::InvalidProgramme)?;
    if streams_start > crc_start {
        return Err(TransportStreamError::InvalidProgramme);
    }
    let program_descriptors = section[12..streams_start].to_vec();
    validate_descriptors(&program_descriptors)?;

    let mut streams = Vec::new();
    let mut stream_pids = HashSet::new();
    let mut offset = streams_start;
    while offset < crc_start {
        if crc_start - offset < 5 {
            return Err(TransportStreamError::InvalidProgramme);
        }
        let stream_type = section[offset];
        let pid = (u16::from(section[offset + 1] & 0x1f) << 8) | u16::from(section[offset + 2]);
        let info_length =
            (usize::from(section[offset + 3] & 0x0f) << 8) | usize::from(section[offset + 4]);
        let descriptor_start = offset + 5;
        let descriptor_end = descriptor_start
            .checked_add(info_length)
            .ok_or(TransportStreamError::InvalidProgramme)?;
        if descriptor_end > crc_start || pid == 0 || pid == 0x1fff || !stream_pids.insert(pid) {
            return Err(TransportStreamError::InvalidProgramme);
        }
        let descriptors = section[descriptor_start..descriptor_end].to_vec();
        validate_descriptors(&descriptors)?;
        let kind = classify_stream(stream_type, &descriptors);
        let (language, label) = audio_metadata(&descriptors);
        streams.push(ElementaryStream {
            stream_type,
            pid,
            descriptors,
            kind,
            language,
            label,
        });
        offset = descriptor_end;
    }
    if streams.is_empty() {
        return Err(TransportStreamError::InvalidProgramme);
    }
    if streams
        .iter()
        .filter(|stream| matches!(stream.kind, StreamKind::Audio(_)))
        .count()
        > MAX_AUDIO_TRACKS
    {
        return Err(TransportStreamError::UnsupportedProgramme);
    }
    Ok(Programme {
        transport_stream_id: 0,
        pat_version: 0,
        program_number,
        pmt_pid,
        pcr_pid,
        version,
        program_descriptors,
        streams,
    })
}

fn validate_section(section: &[u8], table_id: u8) -> Result<(), TransportStreamError> {
    if section.len() < 8
        || section[0] != table_id
        || section[1] & 0x80 == 0
        || 3 + ((usize::from(section[1] & 0x0f) << 8) | usize::from(section[2])) != section.len()
        || mpeg_crc32(section) != 0
    {
        return Err(TransportStreamError::InvalidProgramme);
    }
    Ok(())
}

fn validate_descriptors(mut descriptors: &[u8]) -> Result<(), TransportStreamError> {
    while !descriptors.is_empty() {
        if descriptors.len() < 2 {
            return Err(TransportStreamError::InvalidProgramme);
        }
        let length = usize::from(descriptors[1]);
        if descriptors.len() < 2 + length {
            return Err(TransportStreamError::InvalidProgramme);
        }
        descriptors = &descriptors[2 + length..];
    }
    Ok(())
}

pub(crate) fn classify_stream(stream_type: u8, descriptors: &[u8]) -> StreamKind {
    let codec = match stream_type {
        0x1b | 0x24 => return StreamKind::Video,
        0x03 => Some(AudioCodec::Mpeg1Audio),
        0x04 => Some(AudioCodec::Mpeg2Audio),
        0x0f => Some(AudioCodec::AacAdts),
        0x11 => Some(AudioCodec::AacLatm),
        0x81 => Some(AudioCodec::Ac3),
        0x87 => Some(AudioCodec::Eac3),
        0x06 => private_audio_codec(descriptors),
        _ => None,
    };
    codec.map_or(StreamKind::Other, StreamKind::Audio)
}

/// Names the Dolby codec that a private-data stream's descriptors declare. The
/// last declaration wins, as it does in Media3's reading of the same table.
fn private_audio_codec(mut descriptors: &[u8]) -> Option<AudioCodec> {
    let mut codec = None;
    while descriptors.len() >= 2 {
        let tag = descriptors[0];
        let length = usize::from(descriptors[1]);
        if descriptors.len() < 2 + length {
            break;
        }
        let payload = &descriptors[2..2 + length];
        match tag {
            0x6a => codec = Some(AudioCodec::Ac3),
            0x7a => codec = Some(AudioCodec::Eac3),
            0x05 if payload.starts_with(b"AC-3") => codec = Some(AudioCodec::Ac3),
            0x05 if payload.starts_with(b"EAC3") => codec = Some(AudioCodec::Eac3),
            _ => {}
        }
        descriptors = &descriptors[2 + length..];
    }
    codec
}

fn audio_metadata(mut descriptors: &[u8]) -> (Option<String>, Option<String>) {
    let mut language = None;
    let mut label = None;
    while descriptors.len() >= 2 {
        let tag = descriptors[0];
        let length = usize::from(descriptors[1]);
        if descriptors.len() < 2 + length {
            break;
        }
        let payload = &descriptors[2..2 + length];
        match tag {
            0x0a if language.is_none() && payload.len() >= 3 => {
                language = iso_language(&payload[..3]);
            }
            0x50 if payload.len() >= 6 => {
                if language.is_none() {
                    language = iso_language(&payload[3..6]);
                }
                if label.is_none() {
                    label = safe_label(&payload[6..]);
                }
            }
            _ => {}
        }
        descriptors = &descriptors[2 + length..];
    }
    (language, label)
}

fn iso_language(bytes: &[u8]) -> Option<String> {
    (bytes.len() == 3 && bytes.iter().all(u8::is_ascii_alphabetic)).then(|| {
        bytes
            .iter()
            .map(|byte| char::from(byte.to_ascii_lowercase()))
            .collect()
    })
}

fn safe_label(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() || text.bytes().any(|byte| byte.is_ascii_control()) {
        return None;
    }
    let mut label = String::new();
    for character in text.chars() {
        if label.len() + character.len_utf8() > MAX_LABEL_BYTES {
            break;
        }
        label.push(character);
    }
    (!label.is_empty()).then_some(label)
}

pub fn signed_delta(a: u64, b: u64) -> i64 {
    let diff = a.wrapping_sub(b) & PTS_MASK;
    if diff >= PTS_HALF {
        diff as i64 - (1_i64 << 33)
    } else {
        diff as i64
    }
}

pub fn read_pts_dts(bytes: &[u8]) -> u64 {
    (u64::from(bytes[0] & 0x0e) << 29)
        | (u64::from(bytes[1]) << 22)
        | (u64::from(bytes[2] & 0xfe) << 14)
        | (u64::from(bytes[3]) << 7)
        | u64::from(bytes[4] >> 1)
}

pub fn write_pts_dts(dst: &mut [u8; 5], ts: u64) {
    let ts = ts & PTS_MASK;
    dst[0] = (dst[0] & 0xf1) | (((ts >> 29) & 0x0e) as u8);
    dst[1] = ((ts >> 22) & 0xff) as u8;
    dst[2] = (dst[2] & 0x01) | (((ts >> 14) & 0xfe) as u8);
    dst[3] = ((ts >> 7) & 0xff) as u8;
    dst[4] = (dst[4] & 0x01) | (((ts << 1) & 0xfe) as u8);
}

pub fn rewritten_pat(programme: &Programme) -> Vec<u8> {
    let mut section = vec![
        0x00,
        0xb0,
        0x0d,
        (programme.transport_stream_id >> 8) as u8,
        programme.transport_stream_id as u8,
        0xc1 | (programme.pat_version << 1),
        0x00,
        0x00,
        (programme.program_number >> 8) as u8,
        programme.program_number as u8,
        0xe0 | ((programme.pmt_pid >> 8) as u8 & 0x1f),
        programme.pmt_pid as u8,
    ];
    append_crc(&mut section);
    section
}

pub fn rewritten_pmt(
    programme: &Programme,
    retained_streams: &[&ElementaryStream],
) -> Result<Vec<u8>, TransportStreamError> {
    let streams_length = retained_streams
        .iter()
        .try_fold(0_usize, |length, stream| {
            length.checked_add(5 + stream.descriptors.len())
        })
        .ok_or(TransportStreamError::UnsupportedProgramme)?;
    let section_length = 9_usize
        .checked_add(programme.program_descriptors.len())
        .and_then(|length| length.checked_add(streams_length))
        .and_then(|length| length.checked_add(4))
        .ok_or(TransportStreamError::UnsupportedProgramme)?;
    if section_length > 0x03ff {
        return Err(TransportStreamError::UnsupportedProgramme);
    }
    let mut section = Vec::with_capacity(3 + section_length);
    section.extend_from_slice(&[
        0x02,
        0xb0 | ((section_length >> 8) as u8 & 0x0f),
        section_length as u8,
        (programme.program_number >> 8) as u8,
        programme.program_number as u8,
        0xc1 | (programme.version << 1),
        0x00,
        0x00,
        0xe0 | ((programme.pcr_pid >> 8) as u8 & 0x1f),
        programme.pcr_pid as u8,
        0xf0 | ((programme.program_descriptors.len() >> 8) as u8 & 0x0f),
        programme.program_descriptors.len() as u8,
    ]);
    section.extend_from_slice(&programme.program_descriptors);
    for stream in retained_streams {
        section.extend_from_slice(&[
            stream.stream_type,
            0xe0 | ((stream.pid >> 8) as u8 & 0x1f),
            stream.pid as u8,
            0xf0 | ((stream.descriptors.len() >> 8) as u8 & 0x0f),
            stream.descriptors.len() as u8,
        ]);
        section.extend_from_slice(&stream.descriptors);
    }
    append_crc(&mut section);
    Ok(section)
}

pub fn packetize_section(pid: u16, section: &[u8], continuity: &mut u8, output: &mut Vec<u8>) {
    let mut remaining = section;
    let mut first = true;
    while !remaining.is_empty() {
        let mut packet = [0xff_u8; TS_PACKET_BYTES];
        packet[0] = SYNC_BYTE;
        packet[1] = ((pid >> 8) as u8 & 0x1f) | if first { 0x40 } else { 0x00 };
        packet[2] = pid as u8;
        packet[3] = 0x10 | *continuity;
        *continuity = (*continuity + 1) & 0x0f;
        let mut offset = 4;
        if first {
            packet[offset] = 0;
            offset += 1;
            first = false;
        }
        let take = remaining.len().min(TS_PACKET_BYTES - offset);
        packet[offset..offset + take].copy_from_slice(&remaining[..take]);
        remaining = &remaining[take..];
        output.extend_from_slice(&packet);
    }
}

pub(crate) fn append_crc(section: &mut Vec<u8>) {
    let checksum = mpeg_crc32(section);
    section.extend_from_slice(&checksum.to_be_bytes());
}

pub(crate) fn mpeg_crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}
