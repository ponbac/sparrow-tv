//! Turns broadcast audio into the one format every Cast receiver plays.
//!
//! Google's default receiver rejects MP2 and surround AAC, and Dolby audio
//! depends on the TV. Stereo ADTS AAC passes through. Everything else is
//! decoded and encoded again as stereo AAC-LC.

use std::collections::VecDeque;

use oxideav_core::{
    AudioFrame, CodecId, CodecParameters, Decoder, Encoder, Error as CodecError, Frame, Packet,
    SampleFormat, TimeBase,
};
use sparrow_installed_playback::mpegts::{AudioCodec, PTS_MASK, signed_delta};
use symphonia_core::{
    codecs::audio::{
        AudioCodecParameters, AudioDecoder as _, AudioDecoderOptions,
        well_known::{CODEC_ID_MP2, CODEC_ID_MP3},
    },
    packet::PacketRef,
    units::{Duration, Timestamp},
};

const BIT_RATE: u64 = 192_000;
/// Samples in one AAC-LC frame, and the delay its encoder adds.
const AAC_FRAME: u64 = 1024;
const TICKS_PER_SECOND: i64 = 90_000;
/// Broadcast timestamps jitter by a tick or two. A larger jump is a new clock.
const MAX_DRIFT_TICKS: i64 = 40 * 90;
/// Enough for the longest frame of every format, twice over.
const MAX_PENDING: usize = 64 * 1024;

/// One ADTS frame of AAC with its presentation time on the 90 kHz clock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AacFrame {
    pub pts: u64,
    pub adts: Vec<u8>,
}

/// Reads one elementary stream and returns AAC the receiver can play.
pub struct AudioConverter {
    codec: AudioCodec,
    pending: Vec<u8>,
    /// Timestamps waiting for the frame that starts at or after their offset.
    marks: VecDeque<(usize, u64)>,
    samples: u64,
    rate: u32,
    /// The timestamp of one known sample.
    anchor: Option<(u64, u64)>,
    transcoder: Option<Transcoder>,
}

impl AudioConverter {
    pub fn new(codec: AudioCodec) -> Self {
        Self {
            codec,
            pending: Vec::new(),
            marks: VecDeque::new(),
            samples: 0,
            rate: 0,
            anchor: None,
            transcoder: None,
        }
    }

    /// Accepts the payload of one PES packet. A frame may span two of them.
    pub fn push(&mut self, payload: &[u8], pts: Option<u64>) -> Vec<AacFrame> {
        if self.pending.len() + payload.len() > MAX_PENDING {
            self.pending.clear();
            self.marks.clear();
        }
        if let Some(pts) = pts {
            let offset = self.pending.len();
            // Only the newest mark for a byte counts, and without this an empty
            // or damaged stream would pile them up.
            self.marks.pop_back_if(|mark| mark.0 == offset);
            self.marks.push_back((offset, pts));
        }
        self.pending.extend_from_slice(payload);

        let mut output = Vec::new();
        let mut start = 0;
        while start < self.pending.len() {
            match SyncFrame::read(self.codec, &self.pending[start..]) {
                Sync::Frame(frame) => {
                    let end = start + frame.bytes;
                    let bytes = self.pending[start..end].to_vec();
                    self.accept(start, &frame, bytes, &mut output);
                    start = end;
                }
                Sync::Incomplete => break,
                Sync::Lost => start += 1,
            }
        }
        self.pending.drain(..start);
        for (offset, _) in &mut self.marks {
            *offset = offset.saturating_sub(start);
        }
        while self.marks.get(1).is_some_and(|(offset, _)| *offset == 0) {
            self.marks.pop_front();
        }
        output
    }

    fn accept(
        &mut self,
        start: usize,
        frame: &SyncFrame,
        bytes: Vec<u8>,
        output: &mut Vec<AacFrame>,
    ) {
        let mut stamp = None;
        while let Some(&(offset, pts)) = self.marks.front() {
            if offset > start {
                break;
            }
            stamp = Some(pts);
            self.marks.pop_front();
        }
        if let Some(pts) = stamp
            && self
                .time_of(self.samples)
                .is_none_or(|expected| signed_delta(pts, expected).abs() > MAX_DRIFT_TICKS)
        {
            self.anchor = Some((self.samples, pts));
        }

        if frame.passes_through && self.transcoder.is_none() {
            self.set_rate(frame.rate);
            if let Some(pts) = self.time_of(self.samples) {
                output.push(AacFrame { pts, adts: bytes });
            }
            self.samples += u64::from(frame.samples);
            return;
        }
        let transcoder = self.transcoder.get_or_insert_with(|| Transcoder {
            decoder: PcmDecoder::None,
            encoder: None,
        });
        for pcm in transcoder.decoder.decode(self.codec, bytes, frame.rate) {
            let pcm = pcm.into_stereo();
            let samples = (pcm.interleaved.len() / usize::from(pcm.channels)) as u64;
            let encoded = transcoder.encode(&pcm, samples, self.samples);
            // Only the decoder knows the rate of LATM and spectral band replication.
            if self.rate != pcm.rate {
                self.anchor =
                    time_of(self.anchor, self.rate, self.samples).map(|pts| (self.samples, pts));
                self.rate = pcm.rate;
            }
            self.samples += samples;
            for (sample, adts) in encoded {
                if let Some(pts) = time_of(self.anchor, self.rate, sample) {
                    output.push(AacFrame { pts, adts });
                }
            }
        }
    }

    fn set_rate(&mut self, rate: u32) {
        if self.rate != rate {
            self.anchor = self.time_of(self.samples).map(|pts| (self.samples, pts));
            self.rate = rate;
        }
    }

    fn time_of(&self, sample: u64) -> Option<u64> {
        time_of(self.anchor, self.rate, sample)
    }
}

fn time_of(anchor: Option<(u64, u64)>, rate: u32, sample: u64) -> Option<u64> {
    let (known, pts) = anchor?;
    let ticks = (sample as i64 - known as i64) * TICKS_PER_SECOND / i64::from(rate.max(1));
    Some(pts.wrapping_add_signed(ticks) & PTS_MASK)
}

enum Sync {
    Frame(SyncFrame),
    Incomplete,
    Lost,
}

struct SyncFrame {
    bytes: usize,
    samples: u32,
    rate: u32,
    passes_through: bool,
}

impl SyncFrame {
    fn read(codec: AudioCodec, data: &[u8]) -> Sync {
        let (header, frame) = match codec {
            AudioCodec::AacAdts => (7, adts_frame as fn(&[u8]) -> Option<Self>),
            AudioCodec::AacLatm => (3, loas_frame as _),
            AudioCodec::Mpeg1Audio | AudioCodec::Mpeg2Audio => (4, mpeg_frame as _),
            AudioCodec::Ac3 | AudioCodec::Eac3 => (8, dolby_frame as _),
        };
        if data.len() < header {
            return Sync::Incomplete;
        }
        match frame(data) {
            None => Sync::Lost,
            Some(frame) if frame.bytes > data.len() => Sync::Incomplete,
            Some(frame) => Sync::Frame(frame),
        }
    }
}

const AAC_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

fn adts_frame(data: &[u8]) -> Option<SyncFrame> {
    if data[0] != 0xff || data[1] & 0xf6 != 0xf0 {
        return None;
    }
    let rate = *AAC_RATES.get(usize::from(data[2] >> 2 & 0x0f))?;
    let channels = (data[2] & 1) << 2 | data[3] >> 6;
    let bytes =
        usize::from(data[3] & 3) << 11 | usize::from(data[4]) << 3 | usize::from(data[5] >> 5);
    let blocks = u32::from(data[6] & 3) + 1;
    (bytes >= 7).then_some(SyncFrame {
        bytes,
        samples: blocks * AAC_FRAME as u32,
        rate,
        // Zero leaves the layout to the payload, which can hide surround sound.
        passes_through: matches!(channels, 1 | 2),
    })
}

fn loas_frame(data: &[u8]) -> Option<SyncFrame> {
    if data[0] != 0x56 || data[1] & 0xe0 != 0xe0 {
        return None;
    }
    Some(SyncFrame {
        bytes: 3 + (usize::from(data[1] & 0x1f) << 8 | usize::from(data[2])),
        // The configuration sits inside the payload. The decoder reports it.
        samples: 0,
        rate: 0,
        passes_through: false,
    })
}

fn dolby_frame(data: &[u8]) -> Option<SyncFrame> {
    let frame = oxideav_ac3::container::parse_sync_frame(data)?;
    Some(SyncFrame {
        bytes: frame.len,
        samples: frame.samples,
        rate: frame.sample_rate,
        passes_through: false,
    })
}

fn mpeg_frame(data: &[u8]) -> Option<SyncFrame> {
    const V1_L2: [u32; 15] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
    ];
    const V1_L3: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    if data[0] != 0xff || data[1] & 0xe0 != 0xe0 {
        return None;
    }
    let (version_one, divisor) = match data[1] >> 3 & 3 {
        3 => (true, 1),
        2 => (false, 2),
        0 => (false, 4),
        _ => return None,
    };
    let layer_two = match data[1] >> 1 & 3 {
        2 => true,
        1 => false,
        _ => return None,
    };
    let table = match (version_one, layer_two) {
        (true, true) => V1_L2,
        (true, false) => V1_L3,
        (false, _) => V2,
    };
    let bit_rate = *table.get(usize::from(data[2] >> 4))? * 1_000;
    let rate = *[44_100, 48_000, 32_000].get(usize::from(data[2] >> 2 & 3))? / divisor;
    if bit_rate == 0 {
        return None;
    }
    let samples = if version_one || layer_two { 1152 } else { 576 };
    let padding = u32::from(data[2] >> 1 & 1);
    Some(SyncFrame {
        bytes: (samples / 8 * bit_rate / rate + padding) as usize,
        samples,
        rate,
        passes_through: false,
    })
}

struct Transcoder {
    decoder: PcmDecoder,
    encoder: Option<AacEncoder>,
}

struct AacEncoder {
    encoder: Box<dyn Encoder>,
    shape: (u32, u16),
    next: i64,
}

struct Pcm {
    interleaved: Vec<f32>,
    rate: u32,
    channels: u16,
}

impl Transcoder {
    /// Returns each AAC frame with the number of its first input sample.
    fn encode(&mut self, pcm: &Pcm, samples: u64, first_sample: u64) -> Vec<(u64, Vec<u8>)> {
        let shape = (pcm.rate, pcm.channels);
        if self
            .encoder
            .as_ref()
            .is_none_or(|encoder| encoder.shape != shape)
        {
            self.encoder = AacEncoder::new(shape, first_sample);
        }
        self.encoder
            .as_mut()
            .map_or_else(Vec::new, |encoder| encoder.encode(pcm, samples))
    }
}

impl AacEncoder {
    fn new(shape: (u32, u16), first_sample: u64) -> Option<Self> {
        let mut params = CodecParameters::audio(CodecId::new("aac"));
        params.sample_rate = Some(shape.0);
        params.channels = Some(shape.1);
        params.sample_format = Some(SampleFormat::F32);
        params.bit_rate = Some(BIT_RATE * u64::from(shape.1) / 2);
        Some(Self {
            encoder: oxideav_aac::codec_encoder::make_encoder(&params).ok()?,
            shape,
            next: first_sample as i64 - AAC_FRAME as i64,
        })
    }

    fn encode(&mut self, pcm: &Pcm, samples: u64) -> Vec<(u64, Vec<u8>)> {
        let frame = Frame::Audio(AudioFrame {
            samples: samples as u32,
            pts: None,
            data: vec![
                pcm.interleaved
                    .iter()
                    .flat_map(|sample| sample.to_le_bytes())
                    .collect(),
            ],
        });
        let mut output = Vec::new();
        if self.encoder.send_frame(&frame).is_err() {
            return output;
        }
        while let Ok(packet) = self.encoder.receive_packet() {
            // The first frame only primes the decoder and starts before the audio.
            if let Ok(sample) = u64::try_from(self.next) {
                output.push((sample, packet.data));
            }
            self.next += AAC_FRAME as i64;
        }
        output
    }
}

enum PcmDecoder {
    None,
    Mpeg(Box<symphonia_bundle_mp3::MpaDecoder>),
    Other(Box<dyn Decoder>),
}

impl PcmDecoder {
    fn open(codec: AudioCodec, bytes: &[u8]) -> Self {
        let open = |id: &str, channels: Option<u16>| {
            let mut params = CodecParameters::audio(CodecId::new(id));
            params.sample_format = Some(SampleFormat::F32);
            params.channels = channels;
            params
        };
        let opened = match codec {
            AudioCodec::Mpeg1Audio | AudioCodec::Mpeg2Audio => {
                let layer_two = bytes[1] >> 1 & 3 == 2;
                let mut params = AudioCodecParameters::new();
                params.for_codec(if layer_two {
                    CODEC_ID_MP2
                } else {
                    CODEC_ID_MP3
                });
                return symphonia_bundle_mp3::MpaDecoder::try_new(
                    &params,
                    &AudioDecoderOptions::default(),
                )
                .map_or(Self::None, |decoder| Self::Mpeg(Box::new(decoder)));
            }
            AudioCodec::Ac3 => oxideav_ac3::decoder::make_decoder(&open("ac3", Some(2))),
            AudioCodec::Eac3 => oxideav_ac3::decoder::make_eac3_decoder(&open("eac3", Some(2))),
            AudioCodec::AacAdts | AudioCodec::AacLatm => {
                let mut params = open("aac", None);
                // This decoder reads its output format from the options alone.
                params.options = params.options.set("sample_format", "f32");
                oxideav_aac::codec_decoder::make_decoder(&params)
            }
        };
        opened.map_or(Self::None, Self::Other)
    }

    fn decode(&mut self, codec: AudioCodec, bytes: Vec<u8>, rate: u32) -> Vec<Pcm> {
        if matches!(self, Self::None) {
            *self = Self::open(codec, &bytes);
        }
        match self {
            Self::None => Vec::new(),
            Self::Mpeg(decoder) => {
                let packet = PacketRef::new(0, Timestamp::new(0), Duration::new(0), &bytes);
                let Ok(decoded) = decoder.decode_ref(&packet) else {
                    // The decoder keeps the shape of its first frame.
                    *self = Self::None;
                    return Vec::new();
                };
                let mut interleaved = Vec::new();
                decoded.copy_to_vec_interleaved(&mut interleaved);
                vec![Pcm {
                    interleaved,
                    rate,
                    channels: decoded.spec().channels().count() as u16,
                }]
            }
            Self::Other(decoder) => {
                let time_base = TimeBase::new(1, i64::from(rate.max(1)));
                if decoder
                    .send_packet(&Packet::new(0, time_base, bytes))
                    .is_err()
                {
                    *self = Self::None;
                    return Vec::new();
                }
                let mut output = Vec::new();
                loop {
                    match decoder.receive_frame() {
                        Ok(Frame::Audio(frame)) => {
                            let shape = decoder.output_params();
                            let data = frame.data.first().map_or(&[][..], Vec::as_slice);
                            let interleaved: Vec<f32> = data
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|sample| f32::from_le_bytes(*sample))
                                .collect();
                            let samples = frame.samples.max(1) as usize;
                            output.push(Pcm {
                                channels: (interleaved.len() / samples) as u16,
                                interleaved,
                                rate: shape.and_then(|shape| shape.sample_rate).unwrap_or(rate),
                            });
                        }
                        Ok(_) => {}
                        Err(CodecError::NeedMore | CodecError::Eof) => return output,
                        Err(_) => {
                            *self = Self::None;
                            return output;
                        }
                    }
                }
            }
        }
    }
}

impl Pcm {
    /// Folds surround sound to two channels in front left, front right,
    /// centre, bass, surround left, surround right order.
    fn into_stereo(self) -> Self {
        let channels = usize::from(self.channels);
        if channels <= 2 {
            return Self {
                channels: self.channels.max(1),
                ..self
            };
        }
        const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
        let interleaved = self
            .interleaved
            .chunks_exact(channels)
            .flat_map(|frame| {
                let centre = frame[2] * SIDE;
                let (left, right) = if channels >= 6 {
                    (frame[4] * SIDE, frame[5] * SIDE)
                } else {
                    (0., 0.)
                };
                // The same scale for every frame keeps full-scale surround from clipping.
                let scale = 1. / (1. + 2. * SIDE);
                [
                    (frame[0] + centre + left) * scale,
                    (frame[1] + centre + right) * scale,
                ]
            })
            .collect();
        Self {
            interleaved,
            channels: 2,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_without_frames_is_not_remembered() {
        let mut converter = AudioConverter::new(AudioCodec::AacAdts);
        for pts in 0..1_000 {
            assert!(converter.push(&[0; 184], Some(pts)).is_empty());
            assert!(converter.push(&[], Some(pts)).is_empty());
        }
        assert!(converter.pending.len() < 184 && converter.marks.len() < 3);
    }
}
